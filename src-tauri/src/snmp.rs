use serde::Serialize;
use snmp2::{Oid, SyncSession, Value};
use std::time::Duration;

const DEFAULT_COMMUNITY: &str = "public";
const DEFAULT_PORT: u16 = 161;
const DEFAULT_TIMEOUT_MS: u64 = 1_000;
const DEFAULT_RETRIES: u32 = 1;

const PAGE_COUNTER_OIDS: [&str; 3] = [
    "1.3.6.1.2.1.43.10.2.1.4.1.1",
    "1.3.6.1.2.1.43.11.1.1.6.1",
    "1.3.6.1.4.1.1602.1.11.1.3.0",
];

const SERIAL_OIDS: [&str; 4] = [
    "1.3.6.1.4.1.1602.1.11.1.3.0",
    "1.3.6.1.2.1.43.5.1.1.17.1",
    "1.3.6.1.2.1.43.5.1.1.2.1",
    "1.3.6.1.4.1.253.8.53.13.2.1.3.1",
];

const TONER_OIDS: [(&str, &str, &str); 4] = [
    ("black", "1.3.6.1.2.1.43.11.1.1.9.1.1", "1.3.6.1.2.1.43.11.1.1.8.1.1"),
    ("cyan", "1.3.6.1.2.1.43.11.1.1.9.1.2", "1.3.6.1.2.1.43.11.1.1.8.1.2"),
    ("magenta", "1.3.6.1.2.1.43.11.1.1.9.1.3", "1.3.6.1.2.1.43.11.1.1.8.1.3"),
    ("yellow", "1.3.6.1.2.1.43.11.1.1.9.1.4", "1.3.6.1.2.1.43.11.1.1.8.1.4"),
];

const DEVICE_STATUS_OID: &str = "1.3.6.1.2.1.25.3.2.1.5.1";
const PRINTER_STATUS_OID: &str = "1.3.6.1.2.1.25.3.5.1.1.1";
const ERROR_STATE_OID: &str = "1.3.6.1.2.1.25.3.5.1.2.1";

#[derive(Debug, Clone, Serialize)]
pub struct TonerLevel {
    pub level: i32,
    pub status: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PaperTray {
    pub name: String,
    pub status: String,
    pub sheets: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct PrinterAlert {
    #[serde(rename = "type")]
    pub alert_type: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PrinterSnmpInfo {
    pub ip: String,
    pub snmp_reachable: bool,
    pub total_impressions: Option<u64>,
    pub serial_number: Option<String>,
    pub toner: std::collections::BTreeMap<String, TonerLevel>,
    pub trays: std::collections::BTreeMap<String, PaperTray>,
    pub alerts: Vec<PrinterAlert>,
    pub errors: Vec<String>,
}

fn parse_oid(oid: &str) -> Result<Oid<'static>, String> {
    let parts = oid
        .split('.')
        .filter(|part| !part.is_empty())
        .map(|part| {
            part.parse::<u64>()
                .map_err(|_| format!("Invalid OID component in {oid}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Oid::from(&parts).map_err(|error| format!("Invalid OID {oid}: {error:?}"))
}

fn value_to_string(value: &Value<'_>) -> Option<String> {
    match value {
        Value::Integer(value) => Some(value.to_string()),
        Value::Counter32(value) | Value::Unsigned32(value) | Value::Timeticks(value) => {
            Some(value.to_string())
        }
        Value::Counter64(value) => Some(value.to_string()),
        Value::OctetString(value) | Value::Opaque(value) => {
            Some(String::from_utf8_lossy(value).trim_matches(char::from(0)).to_string())
        }
        Value::IpAddress(value) => Some(value.iter().map(u8::to_string).collect::<Vec<_>>().join(".")),
        Value::Boolean(value) => Some(value.to_string()),
        Value::ObjectIdentifier(value) => Some(format!("{value:?}")),
        Value::Null | Value::NoSuchObject | Value::NoSuchInstance | Value::EndOfMibView => None,
        _ => None,
    }
}

/// Perform an SNMPv1 GET. The legacy Python implementation uses mpModel=0 (SNMPv1),
/// so this deliberately keeps the same protocol version, community, port and retry defaults.
pub fn snmp_get_one(
    ip: &str,
    oid: &str,
    community: &str,
    timeout_ms: u64,
    retries: u32,
) -> Option<String> {
    let address = if ip.contains(':') { format!("[{ip}]:{DEFAULT_PORT}") } else { format!("{ip}:{DEFAULT_PORT}") };
    let timeout = Duration::from_millis(timeout_ms.max(1));
    let parsed_oid = match parse_oid(oid) {
        Ok(oid) => oid,
        Err(error) => {
            tracing::debug!("{error}");
            return None;
        }
    };

    for attempt in 0..=retries {
        let mut session = match SyncSession::new_v1(
            address.as_str(),
            community.as_bytes(),
            Some(timeout),
            0,
        ) {
            Ok(session) => session,
            Err(error) => {
                tracing::debug!("SNMP session creation failed for {ip}: {error}");
                continue;
            }
        };

        match session.get(&parsed_oid) {
            Ok(mut response) if response.error_status == 0 => {
                if let Some((_returned_oid, value)) = response.varbinds.next() {
                    return value_to_string(&value);
                }
            }
            Ok(response) => {
                tracing::debug!(
                    "SNMP agent returned error status {} for {ip}:{oid}",
                    response.error_status
                );
            }
            Err(error) => {
                tracing::debug!(
                    "SNMP GET failed for {ip}:{oid} (attempt {}): {error}",
                    attempt + 1
                );
            }
        }
    }

    None
}

/// Read only the printer's live page counter using the legacy OID fallback order.
pub fn probe_and_read_counter(ip: &str) -> Option<u64> {
    read_counter(ip, DEFAULT_COMMUNITY)
}

fn read_counter(ip: &str, community: &str) -> Option<u64> {
    for oid in PAGE_COUNTER_OIDS {
        if let Some(value) = snmp_get_one(ip, oid, community, DEFAULT_TIMEOUT_MS, DEFAULT_RETRIES) {
            if let Ok(counter) = value.trim().parse::<u64>() {
                return Some(counter);
            }
        }
    }
    None
}

fn parse_canon_device_id(text: &str) -> Option<String> {
    for part in text.split(';') {
        let Some((key, value)) = part.trim().split_once('=') else { continue; };
        if key.trim().eq_ignore_ascii_case("SERIAL") && !value.trim().is_empty() {
            return Some(value.trim().to_string());
        }
    }
    None
}

fn read_serial(ip: &str, community: &str) -> Option<String> {
    for oid in SERIAL_OIDS {
        let Some(raw) = snmp_get_one(ip, oid, community, DEFAULT_TIMEOUT_MS, DEFAULT_RETRIES) else {
            continue;
        };
        let value = raw.trim();
        if value.is_empty() {
            continue;
        }

        if value.to_ascii_uppercase().contains("SERIAL")
            || value.to_ascii_uppercase().contains("DEVICEID")
            || value.to_ascii_uppercase().contains("CMD:")
        {
            if let Some(serial) = parse_canon_device_id(value) {
                return Some(serial);
            }
        }

        if value.len() >= 4 {
            return Some(value.to_string());
        }
    }
    None
}

fn read_toner(ip: &str, community: &str) -> std::collections::BTreeMap<String, TonerLevel> {
    let mut toner = std::collections::BTreeMap::new();

    for (color, current_oid, max_oid) in TONER_OIDS {
        let current = snmp_get_one(ip, current_oid, community, 500, 0)
            .and_then(|value| value.trim().parse::<i64>().ok());
        let maximum = snmp_get_one(ip, max_oid, community, 500, 0)
            .and_then(|value| value.trim().parse::<i64>().ok());

        if let (Some(current), Some(maximum)) = (current, maximum) {
            if maximum > 0 {
                let percentage = ((current as f64 / maximum as f64) * 100.0) as i32;
                let status = if percentage > 25 {
                    "ok"
                } else if percentage > 10 {
                    "low"
                } else {
                    "critical"
                };
                toner.insert(
                    color.to_string(),
                    TonerLevel {
                        level: percentage,
                        status: status.to_string(),
                    },
                );
            }
        }
    }

    toner
}

fn read_trays(ip: &str, community: &str) -> std::collections::BTreeMap<String, PaperTray> {
    let mut trays = std::collections::BTreeMap::new();

    for index in 1..=4 {
        let status_oid = format!("1.3.6.1.2.1.43.8.2.1.10.1.{index}");
        let name_oid = format!("1.3.6.1.2.1.43.8.2.1.13.1.{index}");
        let Some(sheets) = snmp_get_one(ip, &status_oid, community, 500, 0)
            .and_then(|value| value.trim().parse::<i64>().ok())
        else {
            continue;
        };

        let status = if sheets == 0 {
            "empty"
        } else if sheets > 0 && sheets < 10 {
            "low"
        } else {
            "ok"
        };

        let name = snmp_get_one(ip, &name_oid, community, 500, 0)
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| format!("Tray {index}"));

        trays.insert(
            format!("tray{index}"),
            PaperTray {
                name,
                status: status.to_string(),
                sheets: sheets.max(0),
            },
        );
    }

    trays
}

fn decode_error_bits(value: &str) -> Vec<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed == "0" || trimmed.eq_ignore_ascii_case("0x0") {
        return Vec::new();
    }

    let bytes = if let Some(hex) = trimmed.strip_prefix("0x").or_else(|| trimmed.strip_prefix("0X")) {
        let mut hex = hex.to_string();
        if hex.len() % 2 != 0 {
            hex.insert(0, '0');
        }
        match (0..hex.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&hex[index..index + 2], 16))
            .collect::<Result<Vec<_>, _>>()
        {
            Ok(bytes) => bytes,
            Err(_) => return Vec::new(),
        }
    } else {
        match trimmed.parse::<u16>() {
            Ok(number) if number > 0 => number.to_be_bytes().to_vec(),
            _ => return Vec::new(),
        }
    };

    let mut errors = Vec::new();
    if let Some(byte) = bytes.first() {
        for (mask, message) in [
            (0x80, "Low Paper"),
            (0x40, "No Paper"),
            (0x20, "Low Toner"),
            (0x10, "No Toner"),
            (0x08, "Door Open"),
            (0x04, "Paper Jam"),
            (0x02, "Offline"),
            (0x01, "Service Needed"),
        ] {
            if *byte & mask != 0 {
                errors.push(message.to_string());
            }
        }
    }
    if let Some(byte) = bytes.get(1) {
        for (mask, message) in [
            (0x80, "Media Jam"),
            (0x40, "Paused"),
            (0x20, "Shutdown"),
            (0x10, "Memory Error"),
            (0x08, "Output Full"),
            (0x04, "Output Missing"),
        ] {
            if byte & mask != 0 {
                errors.push(message.to_string());
            }
        }
    }
    errors
}

fn read_alerts(ip: &str, community: &str) -> (Vec<PrinterAlert>, Vec<String>) {
    let mut alerts = Vec::new();
    let mut decoded_errors = Vec::new();

    if let Some(value) = snmp_get_one(ip, DEVICE_STATUS_OID, community, 500, 0)
        .and_then(|value| value.trim().parse::<i32>().ok())
    {
        let status = match value {
            1 => "Unknown",
            2 => "Running",
            3 => "Warning",
            4 => "Testing",
            5 => "Down",
            _ => "Unrecognized",
        };
        if matches!(value, 1 | 3 | 5) {
            alerts.push(PrinterAlert {
                alert_type: "status".to_string(),
                message: format!("Device: {status}"),
            });
        }
    }

    if let Some(value) = snmp_get_one(ip, PRINTER_STATUS_OID, community, 500, 0)
        .and_then(|value| value.trim().parse::<i32>().ok())
    {
        let status = match value {
            1 => "Other",
            2 => "Unknown",
            3 => "Idle",
            4 => "Printing",
            5 => "Warmup",
            _ => "Unrecognized",
        };
        if !matches!(value, 3 | 4) {
            alerts.push(PrinterAlert {
                alert_type: "printer_status".to_string(),
                message: format!("Status: {status}"),
            });
        }
    }

    if let Some(value) = snmp_get_one(ip, ERROR_STATE_OID, community, 500, 0) {
        decoded_errors = decode_error_bits(&value);
        for message in &decoded_errors {
            alerts.push(PrinterAlert {
                alert_type: "error".to_string(),
                message: message.clone(),
            });
        }
    }

    (alerts, decoded_errors)
}

/// Reads the same printer information exposed by the legacy Python SNMP module.
/// This is read-only: no SNMP SET requests are issued.
pub fn probe_printer(ip: &str) -> Result<PrinterSnmpInfo, String> {
    ip.parse::<std::net::IpAddr>()
        .map_err(|_| format!("Invalid printer IP address: {ip}"))?;
    let total_impressions = read_counter(ip, DEFAULT_COMMUNITY);
    probe_printer_with_counter(ip, total_impressions)
}

/// Read the printer serial number independently from its counter and detail probes.
pub fn probe_serial_number(ip: &str) -> Result<Option<String>, String> {
    ip.parse::<std::net::IpAddr>()
        .map_err(|_| format!("Invalid printer IP address: {ip}"))?;
    Ok(read_serial(ip, DEFAULT_COMMUNITY))
}

/// Check SNMP reachability using the same system-description OID as the original full probe.
pub fn probe_snmp_reachable(ip: &str) -> Result<bool, String> {
    ip.parse::<std::net::IpAddr>().map_err(|_| format!("Invalid printer IP address: {ip}"))?;
    Ok(snmp_get_one(ip, "1.3.6.1.2.1.1.1.0", DEFAULT_COMMUNITY, 500, 0).is_some())
}

/// Read toner levels independently for scheduled refreshes.
pub fn probe_toner(ip: &str) -> Result<std::collections::BTreeMap<String, TonerLevel>, String> {
    ip.parse::<std::net::IpAddr>().map_err(|_| format!("Invalid printer IP address: {ip}"))?;
    Ok(read_toner(ip, DEFAULT_COMMUNITY))
}

/// Read paper tray status independently for scheduled refreshes.
pub fn probe_trays(ip: &str) -> Result<std::collections::BTreeMap<String, PaperTray>, String> {
    ip.parse::<std::net::IpAddr>().map_err(|_| format!("Invalid printer IP address: {ip}"))?;
    Ok(read_trays(ip, DEFAULT_COMMUNITY))
}

/// Read printer alerts and error-state bits independently for scheduled refreshes.
pub fn probe_errors(ip: &str) -> Result<(Vec<PrinterAlert>, Vec<String>), String> {
    ip.parse::<std::net::IpAddr>().map_err(|_| format!("Invalid printer IP address: {ip}"))?;
    let result = read_alerts(ip, DEFAULT_COMMUNITY);
    let _ = snmp_get_one(ip, "1.3.6.1.2.1.1.1.0", DEFAULT_COMMUNITY, 500, 0);
    Ok(result)
}

/// Complete the detailed probe using counter and serial values already read by
/// the monitoring worker, avoiding duplicate SNMP requests.
pub fn probe_printer_details_with_serial(
    ip: &str,
    total_impressions: Option<u64>,
    serial_number: Option<String>,
) -> Result<PrinterSnmpInfo, String> {
    ip.parse::<std::net::IpAddr>()
        .map_err(|_| format!("Invalid printer IP address: {ip}"))?;

    let community = DEFAULT_COMMUNITY;
    let toner = read_toner(ip, community);
    let trays = read_trays(ip, community);
    let (alerts, errors) = read_alerts(ip, community);

    let snmp_reachable = snmp_get_one(ip, "1.3.6.1.2.1.1.1.0", community, 500, 0).is_some()
        || total_impressions.is_some()
        || serial_number.is_some()
        || !toner.is_empty()
        || !trays.is_empty()
        || !alerts.is_empty()
        || !errors.is_empty();

    Ok(PrinterSnmpInfo {
        ip: ip.to_string(),
        snmp_reachable,
        total_impressions,
        serial_number,
        toner,
        trays,
        alerts,
        errors,
    })
}

/// Preserve the existing combined-probe API for callers outside the monitor.
pub fn probe_printer_with_counter(
    ip: &str,
    total_impressions: Option<u64>,
) -> Result<PrinterSnmpInfo, String> {
    let serial_number = probe_serial_number(ip)?;
    probe_printer_details_with_serial(ip, total_impressions, serial_number)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_canon_device_id_serial() {
        assert_eq!(
            parse_canon_device_id("DEVICEID:MFG:Canon;MDL:iR3045;CMD:PJL,HTTP;SERIAL=JXY01234;"),
            Some("JXY01234".to_string())
        );
    }

    #[test]
    fn decodes_printer_error_bits() {
        assert_eq!(decode_error_bits("0x04"), vec!["Paper Jam"]);
        assert_eq!(decode_error_bits("0"), Vec::<String>::new());
    }

    #[test]
    fn parses_numeric_error_bits() {
        assert_eq!(decode_error_bits("1024"), vec!["Paper Jam"]);
    }
}
