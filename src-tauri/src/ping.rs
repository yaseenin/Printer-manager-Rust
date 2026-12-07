use serde::Serialize;
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::process::Command;
use std::time::Duration;

const PRINTER_PORT: u16 = 9100;
const CONNECT_TIMEOUT: Duration = Duration::from_millis(1_000);

#[derive(Debug, Serialize)]
pub struct PingResult {
    pub ip: String,
    pub online: bool,
    pub method: String,
}

/// Matches the legacy monitor's reachability order: test the printer's TCP/9100
/// port first, then fall back to the operating system ping command.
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

    let output = if cfg!(windows) {
        Command::new("ping")
            .args(["-n", "1", "-w", "1000", &address.to_string()])
            .output()
    } else {
        Command::new("ping")
            .args(["-c", "1", "-W", "1", &address.to_string()])
            .output()
    };

    match output {
        Ok(output) => Ok(PingResult {
            ip: ip.to_string(),
            online: output.status.success(),
            method: "system_ping".to_string(),
        }),
        Err(error) => Err(format!("Could not run system ping for {ip}: {error}")),
    }
}
