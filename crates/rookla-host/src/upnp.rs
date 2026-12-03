//! Port forwarding on the home router with UPnP IGD: IPv4 port mappings
//! and, where the router offers it, IPv6 firewall pinholes. Leases are
//! short and renewed, so a crashed host leaves nothing open for long.

use std::net::{IpAddr, Ipv6Addr, SocketAddr, SocketAddrV6};
use std::time::Duration;

use igd_next::aio::tokio::{search_gateway, Tokio};
use igd_next::aio::Gateway;
use igd_next::{PortMappingProtocol, SearchOptions};
use serde::Serialize;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::logs::Logs;

const LEASE_SECS: u32 = 3600;
const RENEW: Duration = Duration::from_secs(25 * 60);
const RETRY: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    Tcp,
    Udp,
}

impl Protocol {
    fn igd(self) -> PortMappingProtocol {
        match self {
            Self::Tcp => PortMappingProtocol::TCP,
            Self::Udp => PortMappingProtocol::UDP,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Port {
    pub protocol: Protocol,
    pub port: u16,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct UpnpStatus {
    /// `off`, `searching`, `ok`, `partial` or `failed`.
    pub state: &'static str,
    /// The router's address.
    pub gateway: Option<String>,
    /// The public IPv4 address the router reports.
    pub external_ip: Option<IpAddr>,
    /// This computer's address in the local network.
    pub local_ip: Option<IpAddr>,
    /// Forwarded ports, like `443/tcp`.
    pub mapped: Vec<String>,
    /// IPv6 addresses with open pinholes.
    pub ipv6_open: Vec<Ipv6Addr>,
    pub error: Option<String>,
}

impl UpnpStatus {
    pub fn off() -> Self {
        Self {
            state: "off",
            ..Self::default()
        }
    }
}

/// Keeps the ports forwarded until the task is aborted; then call
/// [`remove`].
pub fn spawn(
    ports: Vec<Port>,
    ipv6_targets: watch::Receiver<Vec<Ipv6Addr>>,
    logs: Logs,
) -> (JoinHandle<()>, watch::Receiver<UpnpStatus>) {
    let (tx, rx) = watch::channel(UpnpStatus {
        state: "searching",
        ..UpnpStatus::default()
    });
    let task = tokio::spawn(async move {
        loop {
            let targets = ipv6_targets.borrow().clone();
            let status = forward_once(&ports, &targets, &logs).await;
            let wait = if status.state == "failed" {
                RETRY
            } else {
                RENEW
            };
            let _ = tx.send(status);
            tokio::time::sleep(wait).await;
        }
    });
    (task, rx)
}

async fn find_gateway() -> Result<Gateway<Tokio>, String> {
    let mut options = SearchOptions::default();
    options.timeout = Some(Duration::from_secs(5));
    // Search from the address of the default route: with several network
    // adapters (VPN, Hyper-V), 0.0.0.0 may send the multicast elsewhere.
    if let Some(ip @ IpAddr::V4(_)) = local_ip_towards(SocketAddr::from(([192, 0, 2, 1], 9))) {
        options.bind_addr = SocketAddr::new(ip, 0);
    }
    search_gateway(options)
        .await
        .map_err(|e| format!("no UPnP router found ({e}); forward the ports manually"))
}

/// The local address used to reach `peer` (no packet is sent).
pub fn local_ip_towards(peer: SocketAddr) -> Option<IpAddr> {
    let bind: SocketAddr = if peer.is_ipv4() {
        "0.0.0.0:0".parse().ok()?
    } else {
        "[::]:0".parse().ok()?
    };
    let socket = std::net::UdpSocket::bind(bind).ok()?;
    socket.connect(peer).ok()?;
    Some(socket.local_addr().ok()?.ip())
}

async fn forward_once(ports: &[Port], ipv6_targets: &[Ipv6Addr], logs: &Logs) -> UpnpStatus {
    let gateway = match find_gateway().await {
        Ok(g) => g,
        Err(e) => {
            logs.push("host", format!("UPnP: {e}"));
            return UpnpStatus {
                state: "failed",
                error: Some(e),
                ..UpnpStatus::default()
            };
        }
    };
    let mut status = UpnpStatus {
        state: "ok",
        gateway: Some(gateway.addr.ip().to_string()),
        ..UpnpStatus::default()
    };
    status.external_ip = gateway.get_external_ip().await.ok();
    let Some(local) = local_ip_towards(gateway.addr) else {
        status.state = "failed";
        status.error = Some("could not determine the local address".into());
        return status;
    };
    status.local_ip = Some(local);
    let mut errors = Vec::new();
    for p in ports {
        let result = gateway
            .add_port(
                p.protocol.igd(),
                p.port,
                SocketAddr::new(local, p.port),
                LEASE_SECS,
                "Rookla",
            )
            .await;
        let name = format!(
            "{}/{}",
            p.port,
            if p.protocol == Protocol::Tcp {
                "tcp"
            } else {
                "udp"
            }
        );
        match result {
            Ok(()) => status.mapped.push(name),
            Err(e) => errors.push(format!("{name}: {e}")),
        }
    }
    for addr in ipv6_targets {
        let mut ok = true;
        for p in ports {
            let target = SocketAddrV6::new(*addr, p.port, 0, 0);
            if let Err(e) = gateway
                .add_pinhole(p.protocol.igd(), target, LEASE_SECS)
                .await
            {
                ok = false;
                logs.push("host", format!("UPnP IPv6 pinhole for {addr}: {e}"));
                break;
            }
        }
        if ok {
            status.ipv6_open.push(*addr);
        }
    }
    if !errors.is_empty() {
        status.state = if status.mapped.is_empty() {
            "failed"
        } else {
            "partial"
        };
        status.error = Some(errors.join("; "));
        logs.push("host", format!("UPnP: {}", errors.join("; ")));
    } else {
        logs.push(
            "host",
            format!(
                "UPnP: forwarded {} on {} to {local}",
                status.mapped.join(", "),
                gateway.addr.ip()
            ),
        );
    }
    status
}

/// Finds the router and reads its public address without changing
/// anything (diagnostics).
pub async fn probe() -> UpnpStatus {
    match find_gateway().await {
        Ok(gateway) => UpnpStatus {
            state: "ok",
            gateway: Some(gateway.addr.ip().to_string()),
            external_ip: gateway.get_external_ip().await.ok(),
            local_ip: local_ip_towards(gateway.addr),
            ..UpnpStatus::default()
        },
        Err(e) => UpnpStatus {
            state: "failed",
            error: Some(e),
            ..UpnpStatus::default()
        },
    }
}

/// Removes the port mappings (best effort; pinholes expire by themselves).
pub async fn remove(ports: &[Port]) {
    let Ok(Ok(gateway)) = tokio::time::timeout(Duration::from_secs(8), find_gateway()).await else {
        return;
    };
    for p in ports {
        let _ = tokio::time::timeout(
            Duration::from_secs(3),
            gateway.remove_port(p.protocol.igd(), p.port),
        )
        .await;
    }
}

/// Global unicast IPv6 addresses of this computer (2000::/3).
pub fn global_ipv6() -> Vec<Ipv6Addr> {
    let Ok(ifaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let mut out: Vec<Ipv6Addr> = ifaces
        .into_iter()
        .filter(|i| !i.is_loopback())
        .filter_map(|i| match i.ip() {
            IpAddr::V6(v6) if (v6.segments()[0] & 0xe000) == 0x2000 => Some(v6),
            _ => None,
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Private IPv4 addresses of this computer, for the LAN-mode suggestion.
pub fn lan_ipv4() -> Vec<IpAddr> {
    let Ok(ifaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let mut out: Vec<IpAddr> = ifaces
        .into_iter()
        .filter(|i| !i.is_loopback())
        .filter_map(|i| match i.ip() {
            IpAddr::V4(v4) if v4.is_private() => Some(IpAddr::V4(v4)),
            _ => None,
        })
        .collect();
    out.sort();
    out.dedup();
    // The address towards the default route first.
    if let Some(primary) = local_ip_towards("192.0.2.1:9".parse().expect("valid")) {
        if let Some(i) = out.iter().position(|a| *a == primary) {
            out.swap(0, i);
        }
    }
    out
}
