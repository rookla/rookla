//! Port forwarding on the home router with UPnP IGD: IPv4 port mappings
//! and, where the router offers it, IPv6 firewall pinholes. Leases are
//! short and renewed, so a crashed host leaves nothing open for long.
//!
//! The router is found with an SSDP search. That needs the router's answer
//! to come back through this computer's firewall, which Windows blocks on
//! networks marked "public". So when the search fails, the router's device
//! description is also fetched directly from the default gateway (or from
//! the address the operator configured) at the usual locations.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr, SocketAddr, SocketAddrV6};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use igd_next::aio::tokio::{search_gateway, Tokio};
use igd_next::aio::Gateway;
use igd_next::{PortMappingProtocol, SearchOptions};
use serde::Serialize;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::logs::Logs;
use crate::selftest::{check, Check, Level};

const LEASE_SECS: u32 = 3600;
const RENEW: Duration = Duration::from_secs(25 * 60);
const RETRY: Duration = Duration::from_secs(5 * 60);

/// Where routers publish their device description: AVM FRITZ!Box, then
/// miniupnpd (OpenWrt, many others) and common defaults of other vendors.
const DESCRIPTIONS: &[(u16, &str)] = &[
    (49000, "/igddesc.xml"),
    (49000, "/igd2desc.xml"),
    (5000, "/rootDesc.xml"),
    (1900, "/rootDesc.xml"),
    (1900, "/igd.xml"),
    (1780, "/InternetGatewayDevice.xml"),
    (49152, "/rootDesc.xml"),
    (49152, "/IGDdevicedesc_brlan0.xml"),
    (5431, "/igdevicedesc.xml"),
    (52869, "/picsdesc.xml"),
    (80, "/rootDesc.xml"),
];

const WAN_SERVICES: &[&str] = &[
    "urn:schemas-upnp-org:service:WANIPConnection:2",
    "urn:schemas-upnp-org:service:WANIPConnection:1",
    "urn:schemas-upnp-org:service:WANPPPConnection:1",
];
const IPV6_FIREWALL: &str = "urn:schemas-upnp-org:service:WANIPv6FirewallControl:1";
/// Device descriptions and service schemas are small; anything bigger is
/// not a router talking.
const MAX_XML: usize = 512 * 1024;
/// Port of the throw-away mapping the diagnosis creates and removes.
const TEST_PORT: u16 = 47_811;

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
/// [`remove`] with the ports in `mapped`. `gateway` is the router address
/// the operator configured.
pub fn spawn(
    ports: Vec<Port>,
    gateway: Option<IpAddr>,
    mut ipv6_targets: watch::Receiver<Vec<Ipv6Addr>>,
    mapped: Arc<Mutex<Vec<Port>>>,
    logs: Logs,
) -> (JoinHandle<()>, watch::Receiver<UpnpStatus>) {
    let (tx, rx) = watch::channel(UpnpStatus {
        state: "searching",
        ..UpnpStatus::default()
    });
    let task = tokio::spawn(async move {
        loop {
            let targets = ipv6_targets.borrow_and_update().clone();
            let status = forward_once(&ports, gateway, &targets, &mapped, &logs).await;
            let wait = if status.state == "failed" {
                RETRY
            } else {
                RENEW
            };
            let _ = tx.send(status);
            // Earlier when this computer got another address.
            let changed = async {
                if ipv6_targets.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            };
            let _ = tokio::time::timeout(wait, changed).await;
        }
    });
    (task, rx)
}

/// SSDP search from the address of the default route: with several network
/// adapters (VPN, Hyper-V), 0.0.0.0 may send the multicast elsewhere.
async fn ssdp_search(timeout: Duration) -> Result<Gateway<Tokio>, String> {
    let mut options = SearchOptions::default();
    options.timeout = Some(timeout);
    if let Some(ip @ IpAddr::V4(_)) = local_ip_towards(SocketAddr::from(([192, 0, 2, 1], 9))) {
        options.bind_addr = SocketAddr::new(ip, 0);
    }
    search_gateway(options).await.map_err(|e| e.to_string())
}

/// Finds the router: at the configured address, else by SSDP search, else
/// at the default gateway.
async fn find_gateway(configured: Option<IpAddr>) -> Result<Gateway<Tokio>, String> {
    if let Some(ip) = configured {
        return describe(ip)
            .await
            .map(|d| d.gateway)
            .map_err(|e| format!("no UPnP router at {ip} ({e}); forward the ports manually"));
    }
    let search = match ssdp_search(Duration::from_secs(5)).await {
        Ok(g) => return Ok(g),
        Err(e) => e,
    };
    match default_gateway().await {
        Some(ip) => describe(ip).await.map(|d| d.gateway).map_err(|e| {
            format!(
                "no UPnP router found (search: {search}; {ip}: {e}); forward the ports manually"
            )
        }),
        None => Err(format!(
            "no UPnP router found ({search}); forward the ports manually"
        )),
    }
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

async fn forward_once(
    ports: &[Port],
    configured: Option<IpAddr>,
    ipv6_targets: &[Ipv6Addr],
    mapped: &Mutex<Vec<Port>>,
    logs: &Logs,
) -> UpnpStatus {
    let gateway = match find_gateway(configured).await {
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
        {
            // Refused: it may be somebody else's (ours would expire).
            let mut mapped = mapped.lock().unwrap_or_else(|e| e.into_inner());
            mapped.retain(|m| m != p);
            if result.is_ok() {
                mapped.push(*p);
            }
        }
        match result {
            Ok(()) => status.mapped.push(name),
            Err(e) => errors.push(format!("{name}: {e}")),
        }
    }
    let gateway6 = if ipv6_targets.is_empty() {
        None
    } else {
        route_info().await.gateway6
    };
    for addr in ipv6_targets {
        let mut ok = true;
        for p in ports {
            if let Err(e) = add_pinhole(&gateway, gateway6, *addr, *p, LEASE_SECS).await {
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

/// Removes the port mappings (best effort; pinholes expire by themselves).
pub async fn remove(ports: &[Port], configured: Option<IpAddr>) {
    if ports.is_empty() {
        return;
    }
    let Ok(Ok(gateway)) =
        tokio::time::timeout(Duration::from_secs(12), find_gateway(configured)).await
    else {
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

// --- Direct access to the router's description -----------------------------

/// A router found at a known description URL.
struct Described {
    gateway: Gateway<Tokio>,
    url: String,
}

#[derive(Debug)]
enum DescribeError {
    /// Nothing answered on any of the usual ports.
    Unreachable,
    /// Something answered, but no device description was found.
    NoDescription,
    /// A description without a usable WAN connection service.
    NoWanService(String),
}

impl std::fmt::Display for DescribeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreachable => f.write_str("not reachable"),
            Self::NoDescription => f.write_str("no UPnP device description"),
            Self::NoWanService(url) => write!(f, "{url} has no WAN connection service"),
        }
    }
}

fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
        .expect("static client configuration")
}

/// `Ok(None)` for an HTTP error status; `Err` when nothing answered.
async fn fetch_xml(client: &reqwest::Client, url: &str) -> Result<Option<String>, ()> {
    let resp = client.get(url).send().await.map_err(|_| ())?;
    if !resp.status().is_success() || resp.content_length().unwrap_or(0) > MAX_XML as u64 {
        return Ok(None);
    }
    match resp.bytes().await {
        Ok(b) if b.len() <= MAX_XML => Ok(String::from_utf8(b.to_vec()).ok()),
        _ => Ok(None),
    }
}

/// Reads the router's device description at `ip` and builds the gateway.
async fn describe(ip: IpAddr) -> Result<Described, DescribeError> {
    let client = http_client();
    let mut answered = false;
    let mut no_wan = None;
    for &(port, path) in DESCRIPTIONS {
        let addr = SocketAddr::new(ip, port);
        let url = format!("http://{addr}{path}");
        let xml = match fetch_xml(&client, &url).await {
            Ok(Some(xml)) => xml,
            Ok(None) => {
                answered = true;
                continue;
            }
            Err(()) => continue,
        };
        answered = true;
        let Some(urls) = parse_description(&xml, &url, ip) else {
            no_wan.get_or_insert(url);
            continue;
        };
        let Ok(Some(scpd)) = fetch_xml(&client, &urls.scpd_url).await else {
            no_wan.get_or_insert(url);
            continue;
        };
        let Some(control_schema) = parse_schema(&scpd) else {
            no_wan.get_or_insert(url);
            continue;
        };
        return Ok(Described {
            gateway: Gateway {
                addr,
                root_url: path.to_owned(),
                control_url: urls.control_url,
                control_schema_url: urls.scpd_url,
                control_schema,
                service_type: urls.service_type,
                ipv6_firewall_control_url: urls.ipv6_firewall_control_url,
                provider: Tokio,
            },
            url,
        });
    }
    Err(match (no_wan, answered) {
        (Some(url), _) => DescribeError::NoWanService(url),
        (None, true) => DescribeError::NoDescription,
        (None, false) => DescribeError::Unreachable,
    })
}

#[derive(Debug, PartialEq, Eq)]
struct ServiceUrls {
    service_type: String,
    /// Absolute URLs, all on the router itself.
    control_url: String,
    scpd_url: String,
    ipv6_firewall_control_url: Option<String>,
}

fn text(el: &xmltree::Element, child: &str) -> Option<String> {
    let t = el.get_child(child)?.get_text()?;
    let t = t.trim();
    (!t.is_empty()).then(|| t.to_owned())
}

/// All `<service>` elements of the device tree, depth first.
fn services(root: &xmltree::Element) -> Vec<&xmltree::Element> {
    let mut out = Vec::new();
    let mut pending: Vec<&xmltree::Element> = root
        .children
        .iter()
        .filter_map(|c| c.as_element())
        .filter(|e| e.name == "device")
        .collect();
    while let Some(device) = pending.pop() {
        if let Some(list) = device.get_child("serviceList") {
            out.extend(
                list.children
                    .iter()
                    .filter_map(|c| c.as_element())
                    .filter(|e| e.name == "service"),
            );
        }
        if let Some(list) = device.get_child("deviceList") {
            pending.extend(
                list.children
                    .iter()
                    .rev()
                    .filter_map(|c| c.as_element())
                    .filter(|e| e.name == "device"),
            );
        }
    }
    out
}

/// Resolves a URL from the description; only URLs on the router itself
/// are accepted, so a description can't point requests elsewhere.
fn resolve(base: &reqwest::Url, reference: &str, ip: IpAddr) -> Option<String> {
    let url = base.join(reference).ok()?;
    let host_ok = match url.host()? {
        url::Host::Ipv4(v4) => IpAddr::V4(v4) == ip,
        url::Host::Ipv6(v6) => IpAddr::V6(v6) == ip,
        url::Host::Domain(_) => false,
    };
    (url.scheme() == "http" && host_ok).then(|| url.to_string())
}

fn parse_description(xml: &str, location: &str, ip: IpAddr) -> Option<ServiceUrls> {
    let root = xmltree::Element::parse(xml.as_bytes()).ok()?;
    let location = reqwest::Url::parse(location).ok()?;
    let base = match text(&root, "URLBase") {
        Some(b) => location.join(&b).ok()?,
        None => location,
    };
    let all = services(&root);
    let wan = WAN_SERVICES.iter().find_map(|wanted| {
        all.iter().find_map(|s| {
            (text(s, "serviceType")?.as_str() == *wanted).then_some(())?;
            Some((
                (*wanted).to_owned(),
                text(s, "controlURL")?,
                text(s, "SCPDURL")?,
            ))
        })
    })?;
    let ipv6 = all
        .iter()
        .find(|s| text(s, "serviceType").as_deref() == Some(IPV6_FIREWALL))
        .and_then(|s| text(s, "controlURL"))
        .and_then(|u| resolve(&base, &u, ip));
    Some(ServiceUrls {
        service_type: wan.0,
        control_url: resolve(&base, &wan.1, ip)?,
        scpd_url: resolve(&base, &wan.2, ip)?,
        ipv6_firewall_control_url: ipv6,
    })
}

/// Action name → names of its input arguments, as `igd-next` expects.
fn parse_schema(xml: &str) -> Option<HashMap<String, Vec<String>>> {
    let root = xmltree::Element::parse(xml.as_bytes()).ok()?;
    let list = root.get_child("actionList")?;
    let schema: HashMap<String, Vec<String>> = list
        .children
        .iter()
        .filter_map(|c| c.as_element())
        .filter(|e| e.name == "action")
        .filter_map(|action| {
            let name = text(action, "name")?;
            let args = action
                .get_child("argumentList")
                .map(|l| {
                    l.children
                        .iter()
                        .filter_map(|c| c.as_element())
                        .filter(|e| e.name == "argument")
                        .filter(|a| text(a, "direction").as_deref() == Some("in"))
                        .filter_map(|a| text(a, "name"))
                        .collect()
                })
                .unwrap_or_default();
            Some((name, args))
        })
        .collect();
    (!schema.is_empty()).then_some(schema)
}

// --- Default gateway and network profile ------------------------------------

/// What this computer knows about its way to the router.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RouteInfo {
    /// The IPv4 default gateway.
    pub gateway: Option<IpAddr>,
    /// On Windows, the network profile of its interface (`Public`,
    /// `Private` or `DomainAuthenticated`).
    pub profile: Option<String>,
    /// The IPv6 default gateway (usually link-local) and the index of the
    /// interface it is reached on.
    pub gateway6: Option<(Ipv6Addr, u32)>,
    /// Global IPv6 addresses that are not temporary (privacy) addresses:
    /// the ones to open for incoming connections.
    pub stable_ipv6: Vec<Ipv6Addr>,
}

pub async fn route_info() -> RouteInfo {
    tokio::time::timeout(Duration::from_secs(10), route_info_inner())
        .await
        .unwrap_or_default()
}

async fn default_gateway() -> Option<IpAddr> {
    route_info().await.gateway
}

fn is_global_v6(ip: &Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xe000) == 0x2000
}

#[cfg(windows)]
async fn route_info_inner() -> RouteInfo {
    const SCRIPT: &str = "$ErrorActionPreference = 'SilentlyContinue'; \
        $r = Get-NetRoute -AddressFamily IPv4 -DestinationPrefix '0.0.0.0/0' | \
        Where-Object { $_.NextHop -ne '0.0.0.0' } | \
        Sort-Object { $_.RouteMetric + $_.InterfaceMetric } | Select-Object -First 1; \
        if ($r) { $p = Get-NetConnectionProfile -InterfaceIndex $r.ifIndex; \
        \"v4|$($r.NextHop)|$($p.NetworkCategory)\" }; \
        $r6 = Get-NetRoute -AddressFamily IPv6 -DestinationPrefix '::/0' | \
        Where-Object { $_.NextHop -ne '::' } | \
        Sort-Object { $_.RouteMetric + $_.InterfaceMetric } | Select-Object -First 1; \
        if ($r6) { \"v6|$($r6.NextHop)|$($r6.ifIndex)\"; \
        Get-NetIPAddress -AddressFamily IPv6 -InterfaceIndex $r6.ifIndex | \
        Where-Object { $_.SuffixOrigin -ne 'Random' -and $_.AddressState -eq 'Preferred' } | \
        ForEach-Object { \"addr|$($_.IPAddress)\" } }";
    let mut cmd = crate::process::command(std::path::Path::new("powershell"));
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-Command",
        SCRIPT,
    ]);
    let Ok(out) = cmd.output().await else {
        return RouteInfo::default();
    };
    parse_windows_route(&String::from_utf8_lossy(&out.stdout))
}

/// Lines `v4|<gateway>|<profile>`, `v6|<gateway>|<ifindex>`, `addr|<ip>`.
#[cfg(any(windows, test))]
fn parse_windows_route(out: &str) -> RouteInfo {
    let mut info = RouteInfo::default();
    for line in out.lines().map(str::trim) {
        let f: Vec<&str> = line.split('|').map(str::trim).collect();
        match f.as_slice() {
            ["v4", gw, profile] => {
                info.gateway = gw.parse().ok();
                info.profile = Some((*profile).to_owned()).filter(|p| !p.is_empty());
            }
            ["v6", gw, index] => {
                if let (Ok(gw), Ok(index)) = (gw.parse(), index.parse()) {
                    info.gateway6 = Some((gw, index));
                }
            }
            ["addr", ip] => {
                if let Ok(ip) = ip.parse::<Ipv6Addr>() {
                    if is_global_v6(&ip) {
                        info.stable_ipv6.push(ip);
                    }
                }
            }
            _ => {}
        }
    }
    info
}

#[cfg(target_os = "linux")]
async fn route_info_inner() -> RouteInfo {
    let read =
        |p: &'static str| async move { tokio::fs::read_to_string(p).await.unwrap_or_default() };
    let (v4, v6, addrs) = tokio::join!(
        read("/proc/net/route"),
        read("/proc/net/ipv6_route"),
        read("/proc/net/if_inet6")
    );
    let gateway6 = parse_proc_ipv6_route(&v6).and_then(|(gw, name)| {
        let index = if_addrs::get_if_addrs()
            .ok()?
            .into_iter()
            .find(|i| i.name == name)?
            .index?;
        Some((gw, index))
    });
    RouteInfo {
        gateway: parse_proc_route(&v4),
        profile: None,
        gateway6,
        stable_ipv6: parse_if_inet6(&addrs),
    }
}

/// Default route of `/proc/net/route` (hex, little-endian addresses).
#[cfg(any(target_os = "linux", test))]
fn parse_proc_route(table: &str) -> Option<IpAddr> {
    table
        .lines()
        .skip(1)
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            let metric: u32 = f.get(6)?.parse().ok()?;
            (*f.get(1)? == "00000000").then_some(())?;
            let gw = u32::from_str_radix(f.get(2)?, 16).ok()?;
            (gw != 0).then_some((metric, std::net::Ipv4Addr::from(gw.swap_bytes())))
        })
        .min_by_key(|(metric, _)| *metric)
        .map(|(_, ip)| IpAddr::V4(ip))
}

#[cfg(any(target_os = "linux", test))]
fn hex_v6(s: &str) -> Option<Ipv6Addr> {
    u128::from_str_radix(s, 16).ok().map(Ipv6Addr::from)
}

/// Default route of `/proc/net/ipv6_route`: gateway and interface name.
#[cfg(any(target_os = "linux", test))]
fn parse_proc_ipv6_route(table: &str) -> Option<(Ipv6Addr, String)> {
    table
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            (hex_v6(f.first()?)?.is_unspecified() && *f.get(1)? == "00").then_some(())?;
            let gw = hex_v6(f.get(4)?)?;
            let metric = u32::from_str_radix(f.get(5)?, 16).ok()?;
            let name = (*f.get(9)?).to_owned();
            (!gw.is_unspecified()).then_some((metric, gw, name))
        })
        .min_by_key(|(metric, _, _)| *metric)
        .map(|(_, gw, name)| (gw, name))
}

/// Global, non-temporary addresses of `/proc/net/if_inet6`.
#[cfg(any(target_os = "linux", test))]
fn parse_if_inet6(table: &str) -> Vec<Ipv6Addr> {
    const TEMPORARY: u32 = 0x01;
    const DEPRECATED: u32 = 0x20;
    table
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            let ip = hex_v6(f.first()?)?;
            let flags = u32::from_str_radix(f.get(4)?, 16).ok()?;
            (is_global_v6(&ip) && flags & (TEMPORARY | DEPRECATED) == 0).then_some(ip)
        })
        .collect()
}

#[cfg(not(any(windows, target_os = "linux")))]
async fn route_info_inner() -> RouteInfo {
    async fn route(args: &[&str]) -> String {
        tokio::process::Command::new("route")
            .args(args)
            .output()
            .await
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default()
    }
    let field = |out: &str, name: &str| {
        out.lines()
            .find_map(|l| l.trim().strip_prefix(name).map(|v| v.trim().to_owned()))
    };
    let v4 = route(&["-n", "get", "default"]).await;
    let v6 = route(&["-n", "get", "-inet6", "default"]).await;
    let gateway6 = field(&v6, "gateway:").and_then(|g| {
        let addr: Ipv6Addr = g.split('%').next()?.parse().ok()?;
        let name = field(&v6, "interface:")?;
        let index = if_addrs::get_if_addrs()
            .ok()?
            .into_iter()
            .find(|i| i.name == name)?
            .index?;
        Some((addr, index))
    });
    RouteInfo {
        gateway: field(&v4, "gateway:").and_then(|g| g.parse().ok()),
        profile: None,
        gateway6,
        // Temporary addresses can't be told apart here.
        stable_ipv6: global_ipv6(),
    }
}

/// Windows marks the network "public": its firewall then drops the
/// router's answers to the UPnP search and connections from other devices.
pub fn is_public(info: &RouteInfo) -> bool {
    info.profile.as_deref() == Some("Public")
}

/// The interface identifier (last 64 bits) of an address, like
/// `::1234:5678:9abc:def0`: what routers such as the FRITZ!Box ask for when
/// opening IPv6 ports by hand.
pub fn interface_id(ip: Ipv6Addr) -> String {
    let s = ip.segments();
    Ipv6Addr::new(0, 0, 0, 0, s[4], s[5], s[6], s[7]).to_string()
}

// --- IPv6 pinholes ----------------------------------------------------------

/// Opens a pinhole for `target` through the router's
/// `WANIPv6FirewallControl` service. IGD2 routers only accept a pinhole for
/// the address the request comes from, so it is sent over IPv6 from
/// `target` itself to the router's IPv6 address; only if that can't connect
/// is the IPv4 path of `igd-next` tried. Returns the pinhole's id.
async fn add_pinhole(
    gateway: &Gateway<Tokio>,
    gateway6: Option<(Ipv6Addr, u32)>,
    target: Ipv6Addr,
    port: Port,
    lease: u32,
) -> Result<u16, String> {
    let Some(control) = gateway.ipv6_firewall_control_url.as_deref() else {
        return Err("the router has no IPv6 firewall service".into());
    };
    let protocol = match port.protocol {
        Protocol::Tcp => 6,
        Protocol::Udp => 17,
    };
    let body = format!(
        "<RemoteHost></RemoteHost><RemotePort>0</RemotePort>\
         <InternalClient>{target}</InternalClient><InternalPort>{}</InternalPort>\
         <Protocol>{protocol}</Protocol><LeaseTime>{lease}</LeaseTime>",
        port.port
    );
    if let Some(router) = gateway6 {
        match soap6(gateway, control, router, target, "AddPinhole", &body).await {
            Ok(resp) => {
                return tag(&resp, "UniqueID")
                    .and_then(|id| id.parse().ok())
                    .ok_or_else(|| soap_error(&resp));
            }
            Err(Soap6Error::Rejected(e)) => return Err(e),
            Err(Soap6Error::Connect(e)) => {
                return ipv4_pinhole(gateway, target, port, lease)
                    .await
                    .map_err(|e4| format!("{e4} (over IPv6: {e})"));
            }
        }
    }
    ipv4_pinhole(gateway, target, port, lease).await
}

async fn ipv4_pinhole(
    gateway: &Gateway<Tokio>,
    target: Ipv6Addr,
    port: Port,
    lease: u32,
) -> Result<u16, String> {
    gateway
        .add_pinhole(
            port.protocol.igd(),
            SocketAddrV6::new(target, port.port, 0, 0),
            lease,
        )
        .await
        .map_err(|e| e.to_string())
}

async fn delete_pinhole(
    gateway: &Gateway<Tokio>,
    gateway6: Option<(Ipv6Addr, u32)>,
    target: Ipv6Addr,
    id: u16,
) {
    if let (Some(control), Some(router)) = (gateway.ipv6_firewall_control_url.as_deref(), gateway6)
    {
        let body = format!("<UniqueID>{id}</UniqueID>");
        let _ = soap6(gateway, control, router, target, "DeletePinhole", &body).await;
    }
}

enum Soap6Error {
    /// The router couldn't be reached over IPv6.
    Connect(String),
    /// The router answered with an error.
    Rejected(String),
}

fn tag<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let start = xml.find(&format!("<{name}>"))? + name.len() + 2;
    let len = xml[start..].find('<')?;
    Some(xml[start..start + len].trim())
}

fn soap_error(resp: &str) -> String {
    match (tag(resp, "errorCode"), tag(resp, "errorDescription")) {
        (Some(code), Some(desc)) => format!("UPnP error {code}: {desc}"),
        (Some(code), None) => format!("UPnP error {code}"),
        _ => "unexpected answer from the router".into(),
    }
}

/// One SOAP request to the IPv6 firewall service over IPv6, from `source`.
async fn soap6(
    gateway: &Gateway<Tokio>,
    control: &str,
    (router, scope): (Ipv6Addr, u32),
    source: Ipv6Addr,
    action: &str,
    args: &str,
) -> Result<String, Soap6Error> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // The control URL is either a path on the gateway or an absolute URL.
    let (port, path) = match reqwest::Url::parse(control) {
        Ok(url) => (
            url.port_or_known_default().unwrap_or(80),
            match url.query() {
                Some(q) => format!("{}?{q}", url.path()),
                None => url.path().to_owned(),
            },
        ),
        Err(_) => (gateway.addr.port(), control.to_owned()),
    };
    let scope = if (router.segments()[0] & 0xffc0) == 0xfe80 {
        scope
    } else {
        0
    };
    let service = "urn:schemas-upnp-org:service:WANIPv6FirewallControl:1";
    let body = format!(
        "<?xml version=\"1.0\"?>\
         <s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
         s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\">\
         <s:Body><u:{action} xmlns:u=\"{service}\">{args}</u:{action}></s:Body></s:Envelope>"
    );
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: [{router}]:{port}\r\n\
         Content-Type: text/xml; charset=\"utf-8\"\r\n\
         SOAPAction: \"{service}#{action}\"\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let exchange = async {
        let socket =
            tokio::net::TcpSocket::new_v6().map_err(|e| Soap6Error::Connect(e.to_string()))?;
        socket
            .bind(SocketAddr::V6(SocketAddrV6::new(source, 0, 0, 0)))
            .map_err(|e| Soap6Error::Connect(e.to_string()))?;
        let mut stream = socket
            .connect(SocketAddr::V6(SocketAddrV6::new(router, port, 0, scope)))
            .await
            .map_err(|e| Soap6Error::Connect(e.to_string()))?;
        let io = |e: std::io::Error| Soap6Error::Rejected(e.to_string());
        stream.write_all(request.as_bytes()).await.map_err(io)?;
        let mut resp = Vec::new();
        (&mut stream)
            .take(MAX_XML as u64)
            .read_to_end(&mut resp)
            .await
            .map_err(io)?;
        let resp = String::from_utf8_lossy(&resp).into_owned();
        if resp.starts_with("HTTP/1.1 200") || resp.starts_with("HTTP/1.0 200") {
            Ok(resp)
        } else {
            Err(Soap6Error::Rejected(soap_error(&resp)))
        }
    };
    tokio::time::timeout(Duration::from_secs(5), exchange)
        .await
        .unwrap_or_else(|_| Err(Soap6Error::Connect("timed out".into())))
}

// --- Diagnosis ----------------------------------------------------------------

/// Checks the way to the router step by step, for the given address or the
/// default gateway. Creates a short-lived test mapping and removes it again.
/// Codes are translated by the app as `selftest.<code>`.
pub async fn diagnose(configured: Option<IpAddr>) -> Vec<Check> {
    let mut out = Vec::new();
    let (route, search) = tokio::join!(route_info(), ssdp_search(Duration::from_secs(4)));

    if is_public(&route) {
        out.push(check("network", Level::Warn, "network_public", &[]));
    }

    let gateway_ip = match (configured, route.gateway) {
        (Some(ip), Some(detected)) if ip != detected => {
            out.push(check(
                "gateway",
                Level::Warn,
                "upnp_gateway_differs",
                &[
                    ("gateway", ip.to_string()),
                    ("detected", detected.to_string()),
                ],
            ));
            Some(ip)
        }
        (Some(ip), _) => {
            out.push(check(
                "gateway",
                Level::Ok,
                "upnp_gateway_configured",
                &[("gateway", ip.to_string())],
            ));
            Some(ip)
        }
        (None, Some(ip)) => {
            out.push(check(
                "gateway",
                Level::Ok,
                "upnp_gateway_detected",
                &[("gateway", ip.to_string())],
            ));
            Some(ip)
        }
        (None, None) => {
            out.push(check("gateway", Level::Warn, "upnp_gateway_unknown", &[]));
            None
        }
    };

    let searched = match search {
        Ok(g) => {
            out.push(check(
                "search",
                Level::Ok,
                "upnp_search_ok",
                &[("gateway", g.addr.ip().to_string())],
            ));
            Some(g)
        }
        Err(e) => {
            out.push(check(
                "search",
                Level::Warn,
                "upnp_search_failed",
                &[("error", e)],
            ));
            None
        }
    };

    let direct = match gateway_ip {
        Some(ip) => match describe(ip).await {
            Ok(d) => {
                out.push(check(
                    "description",
                    Level::Ok,
                    "upnp_description_ok",
                    &[("url", d.url)],
                ));
                Some(d.gateway)
            }
            Err(e) => {
                let (code, params) = match e {
                    DescribeError::Unreachable => {
                        ("upnp_unreachable", vec![("gateway", ip.to_string())])
                    }
                    DescribeError::NoDescription => {
                        ("upnp_no_description", vec![("gateway", ip.to_string())])
                    }
                    DescribeError::NoWanService(url) => ("upnp_no_wan_service", vec![("url", url)]),
                };
                out.push(check("description", Level::Fail, code, &params));
                None
            }
        },
        None => None,
    };

    let Some(gateway) = direct.or(searched) else {
        return out;
    };

    match gateway.get_external_ip().await {
        Ok(ip) if crate::selftest::is_shared_or_private(ip) => out.push(check(
            "external",
            Level::Warn,
            "upnp_external_private",
            &[("public", ip.to_string())],
        )),
        Ok(ip) => out.push(check(
            "external",
            Level::Ok,
            "upnp_external_ok",
            &[("public", ip.to_string())],
        )),
        Err(e) => out.push(check(
            "external",
            Level::Warn,
            "upnp_external_failed",
            &[("error", e.to_string())],
        )),
    }

    let Some(local) = local_ip_towards(gateway.addr) else {
        return out;
    };
    let test = gateway
        .add_port(
            PortMappingProtocol::TCP,
            TEST_PORT,
            SocketAddr::new(local, TEST_PORT),
            120,
            "Rookla test",
        )
        .await;
    match test {
        Ok(()) => {
            let _ = gateway
                .remove_port(PortMappingProtocol::TCP, TEST_PORT)
                .await;
            out.push(check(
                "mapping",
                Level::Ok,
                "upnp_mapping_ok",
                &[("local", local.to_string())],
            ));
        }
        Err(e) => out.push(check(
            "mapping",
            Level::Fail,
            "upnp_mapping_denied",
            &[("local", local.to_string()), ("error", e.to_string())],
        )),
    }

    // IPv6: a test pinhole for this computer's stable address.
    if let Some(&addr) = route.stable_ipv6.first() {
        let params = |extra: Option<String>| {
            let mut p = vec![("address", addr.to_string()), ("iid", interface_id(addr))];
            if let Some(e) = extra {
                p.push(("error", e));
            }
            p
        };
        if gateway.ipv6_firewall_control_url.is_none() {
            out.push(check(
                "ipv6",
                Level::Warn,
                "upnp_pinhole_unsupported",
                &params(None),
            ));
        } else {
            let port = Port {
                protocol: Protocol::Tcp,
                port: TEST_PORT,
            };
            match add_pinhole(&gateway, route.gateway6, addr, port, 120).await {
                Ok(id) => {
                    delete_pinhole(&gateway, route.gateway6, addr, id).await;
                    out.push(check("ipv6", Level::Ok, "upnp_pinhole_ok", &params(None)));
                }
                Err(e) => out.push(check(
                    "ipv6",
                    Level::Warn,
                    "upnp_pinhole_failed",
                    &params(Some(e)),
                )),
            }
        }
    }
    out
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

#[cfg(test)]
mod tests {
    use super::*;

    const FRITZ: &str = r#"<?xml version="1.0"?>
<root xmlns="urn:schemas-upnp-org:device-1-0">
<device><deviceType>urn:schemas-upnp-org:device:InternetGatewayDevice:1</deviceType>
<serviceList><service><serviceType>urn:schemas-any-com:service:Any:1</serviceType>
<controlURL>/igdupnp/control/any</controlURL><SCPDURL>/any.xml</SCPDURL></service></serviceList>
<deviceList><device><deviceType>urn:schemas-upnp-org:device:WANDevice:1</deviceType>
<deviceList><device><deviceType>urn:schemas-upnp-org:device:WANConnectionDevice:1</deviceType>
<serviceList>
<service><serviceType>urn:schemas-upnp-org:service:WANDSLLinkConfig:1</serviceType>
<controlURL>/igdupnp/control/WANDSLLinkC1</controlURL><SCPDURL>/igddslSCPD.xml</SCPDURL></service>
<service><serviceType>urn:schemas-upnp-org:service:WANIPConnection:1</serviceType>
<controlURL>/igdupnp/control/WANIPConn1</controlURL><SCPDURL>/igdconnSCPD.xml</SCPDURL></service>
<service><serviceType>urn:schemas-upnp-org:service:WANIPv6FirewallControl:1</serviceType>
<controlURL>/igd2upnp/control/WANIPv6Firewall1</controlURL><SCPDURL>/igd2ipv6fwcSCPD.xml</SCPDURL></service>
</serviceList></device></deviceList></device></deviceList></device></root>"#;

    #[test]
    fn parses_a_fritzbox_description() {
        let ip: IpAddr = "192.168.178.1".parse().unwrap();
        let urls = parse_description(FRITZ, "http://192.168.178.1:49000/igddesc.xml", ip).unwrap();
        assert_eq!(
            urls,
            ServiceUrls {
                service_type: "urn:schemas-upnp-org:service:WANIPConnection:1".into(),
                control_url: "http://192.168.178.1:49000/igdupnp/control/WANIPConn1".into(),
                scpd_url: "http://192.168.178.1:49000/igdconnSCPD.xml".into(),
                ipv6_firewall_control_url: Some(
                    "http://192.168.178.1:49000/igd2upnp/control/WANIPv6Firewall1".into()
                ),
            }
        );
    }

    #[test]
    fn rejects_urls_off_the_router() {
        let xml = FRITZ.replace("/igdupnp/control/WANIPConn1", "http://203.0.113.9/control");
        let ip: IpAddr = "192.168.178.1".parse().unwrap();
        assert!(parse_description(&xml, "http://192.168.178.1:49000/igddesc.xml", ip).is_none());
    }

    #[test]
    fn parses_input_arguments() {
        let xml = r#"<scpd><actionList>
<action><name>AddPortMapping</name><argumentList>
<argument><name>NewRemoteHost</name><direction>in</direction></argument>
<argument><name>NewExternalPort</name><direction>in</direction></argument>
</argumentList></action>
<action><name>GetExternalIPAddress</name><argumentList>
<argument><name>NewExternalIPAddress</name><direction>out</direction></argument>
</argumentList></action>
</actionList></scpd>"#;
        let schema = parse_schema(xml).unwrap();
        assert_eq!(
            schema["AddPortMapping"],
            vec!["NewRemoteHost", "NewExternalPort"]
        );
        assert!(schema["GetExternalIPAddress"].is_empty());
    }

    #[test]
    fn parses_routes() {
        let info = parse_windows_route(
            "v4|192.168.178.1|Public\r\nv6|fe80::1|15\r\n\
             addr|2001:db8:0:1:1234:5678:9abc:def0\r\naddr|fd00::1\r\n",
        );
        assert_eq!(info.gateway, Some("192.168.178.1".parse().unwrap()));
        assert!(is_public(&info));
        assert_eq!(info.gateway6, Some(("fe80::1".parse().unwrap(), 15)));
        let stable: Ipv6Addr = "2001:db8:0:1:1234:5678:9abc:def0".parse().unwrap();
        assert_eq!(info.stable_ipv6, vec![stable]);
        assert_eq!(parse_windows_route(""), RouteInfo::default());
        assert_eq!(interface_id(stable), "::1234:5678:9abc:def0");

        let v6 = "00000000000000000000000000000000 00 00000000000000000000000000000000 00 \
                  fe800000000000000000000000000001 00000400 00000001 00000000 00450003 eth0\n";
        assert_eq!(
            parse_proc_ipv6_route(v6),
            Some(("fe80::1".parse().unwrap(), "eth0".to_owned()))
        );
        let inet6 = "20010db800000001123456789abcdef0 02 40 00 00 eth0\n\
                     20010db800000001a1b2c3d4e5f60718 02 40 00 01 eth0\n\
                     fe80000000000000123456789abcdef0 02 40 20 80 eth0\n";
        assert_eq!(parse_if_inet6(inet6), vec![stable]);

        let table = "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\n\
                     eth0\t00000000\t01B2A8C0\t0003\t0\t0\t100\t00000000\n\
                     eth0\t00B2A8C0\t00000000\t0001\t0\t0\t100\t00FFFFFF\n";
        assert_eq!(
            parse_proc_route(table),
            Some("192.168.178.1".parse().unwrap())
        );
    }
}
