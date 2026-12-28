use serde::Serialize;
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::process::Command;
use std::time::Duration;

const PRINTER_PORT: u16 = 9100;
const CONNECT_TIMEOUT: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, Serialize)]
pub struct PingResult {
    pub ip: String,
    pub online: bool,
    pub method: String,
}

/// Check TCP/9100 first. Only run the operating system ping when TCP is unavailable.
pub fn check_printer(ip: &str) -> Result<PingResult, String> {
    let address: IpAddr = ip
        .parse()
        .map_err(|_| format!("Invalid printer IP address: {ip}"))?;

    let socket = SocketAddr::new(address, PRINTER_PORT);
    if TcpStream::connect_timeout(&socket, CONNECT_TIMEOUT).is_ok() {
        return Ok(PingResult {
            ip: ip.to_string(),
            online: true,
            method: "tcp_9100".to_string(),
        });
    }

    let ping_address = address.to_string();
    let ping_output = if cfg!(windows) {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x08000000;
            Command::new("ping")
                .args(["-n", "1", "-w", "500", &ping_address])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
        }
        #[cfg(not(windows))]
        unreachable!()
    } else {
        Command::new("ping")
            .args(["-c", "1", "-W", "1", &ping_address])
            .output()
    };

    match ping_output {
        Ok(output) => Ok(PingResult {
            ip: ip.to_string(),
            online: output.status.success(),
            method: "system_ping".to_string(),
        }),
        Err(error) => Err(format!("Could not run system ping for {ip}: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_ip_addresses() {
        let result = check_printer("not-an-ip");
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("Invalid printer IP address"));
    }

    #[test]
    fn accepts_ipv4_syntax_before_network_probe() {
        // This test only verifies input parsing; it does not require a printer
        // to be reachable on the test machine.
        let address: IpAddr = "192.0.2.10".parse().expect("valid IPv4 address");
        assert_eq!(address.to_string(), "192.0.2.10");
    }

    #[test]
    fn accepts_ipv6_syntax_before_network_probe() {
        let address: IpAddr = "2001:db8::10".parse().expect("valid IPv6 address");
        assert_eq!(address.to_string(), "2001:db8::10");
    }
}
