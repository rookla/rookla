//! "Is my server reachable from outside?" — checks that need no service
//! run by the project: DNS against the router's public address, the port
//! forwarding, and the certificate (Let's Encrypt only issues one after
//! reaching this server from the internet on port 443).

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::time::Duration;

use serde::Serialize;

use crate::edge::TlsStatus;
use crate::settings::Settings;
use crate::upnp::{self, UpnpStatus};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Ok,
    Warn,
    Fail,
}

/// One result. `code` is a translation key of the app
/// (`selftest.<code>`), `params` its placeholders.
#[derive(Debug, Clone, Serialize)]
pub struct Check {
    pub id: &'static str,
    pub level: Level,
    pub code: &'static str,
    pub params: BTreeMap<&'static str, String>,
}

pub(crate) fn check(
    id: &'static str,
    level: Level,
    code: &'static str,
    params: &[(&'static str, String)],
) -> Check {
    Check {
        id,
        level,
        code,
        params: params.iter().cloned().collect(),
    }
}

/// Carrier-grade NAT (100.64.0.0/10) or a private address: the router
/// itself is not reachable from the internet over IPv4.
pub fn is_shared_or_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_private() || (o[0] == 100 && (64..128).contains(&o[1])) || v4.is_loopback()
        }
        IpAddr::V6(_) => false,
    }
}

fn list(ips: &[IpAddr]) -> String {
    ips.iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

pub async fn run(settings: &Settings, upnp: &UpnpStatus, tls: &TlsStatus) -> Vec<Check> {
    let mut out = Vec::new();
    let port = settings.ports.https;
    let host = settings.host().to_owned();

    // Windows on a "public" network: the firewall blocks other devices and
    // the router's answers to the UPnP search.
    if upnp::is_public(&upnp::route_info().await) {
        out.push(check("network", Level::Warn, "network_public", &[]));
    }

    if settings.is_lan() {
        let local: Vec<IpAddr> = upnp::lan_ipv4();
        match host.parse::<IpAddr>() {
            Ok(ip) if ip.is_loopback() => out.push(check(
                "address",
                Level::Warn,
                "lan_loopback",
                &[("host", host.clone())],
            )),
            Ok(ip) if local.contains(&ip) => out.push(check(
                "address",
                Level::Ok,
                "lan_address_ok",
                &[("host", host.clone())],
            )),
            Ok(_) => out.push(check(
                "address",
                Level::Fail,
                "lan_address_changed",
                &[("host", host.clone()), ("local", list(&local))],
            )),
            Err(_) => out.push(check(
                "address",
                Level::Ok,
                "lan_hostname",
                &[("host", host.clone())],
            )),
        }
    } else {
        // DNS: does the domain point here?
        let resolved: Vec<IpAddr> = match tokio::time::timeout(
            Duration::from_secs(5),
            tokio::net::lookup_host((host.as_str(), port)),
        )
        .await
        {
            Ok(Ok(addrs)) => {
                let mut v: Vec<IpAddr> = addrs.map(|a| a.ip()).collect();
                v.sort();
                v.dedup();
                v
            }
            _ => Vec::new(),
        };
        let local_v6 = upnp::global_ipv6();
        let v4_ok = upnp.external_ip.is_some_and(|ext| resolved.contains(&ext));
        let v6_ok = resolved.iter().any(|ip| match ip {
            IpAddr::V6(v6) => local_v6.contains(v6),
            IpAddr::V4(_) => false,
        });
        if resolved.is_empty() {
            out.push(check(
                "dns",
                Level::Fail,
                "dns_missing",
                &[("domain", host.clone())],
            ));
        } else if v4_ok || v6_ok {
            out.push(check(
                "dns",
                Level::Ok,
                "dns_ok",
                &[("domain", host.clone()), ("addresses", list(&resolved))],
            ));
        } else if let Some(ext) = upnp.external_ip {
            out.push(check(
                "dns",
                Level::Fail,
                "dns_mismatch",
                &[
                    ("domain", host.clone()),
                    ("addresses", list(&resolved)),
                    ("public", ext.to_string()),
                ],
            ));
        } else {
            out.push(check(
                "dns",
                Level::Warn,
                "dns_unverified",
                &[("domain", host.clone()), ("addresses", list(&resolved))],
            ));
        }

        // Public IPv4 at all?
        if let Some(ext) = upnp.external_ip {
            if is_shared_or_private(ext) && !v6_ok {
                out.push(check(
                    "ipv4",
                    Level::Fail,
                    "cgnat",
                    &[("public", ext.to_string())],
                ));
            }
        }

        // Port forwarding.
        let ports = forwarded_ports(settings);
        match upnp.state {
            "ok" => out.push(check(
                "ports",
                Level::Ok,
                "ports_ok",
                &[("ports", upnp.mapped.join(", "))],
            )),
            "off" => out.push(check(
                "ports",
                Level::Warn,
                "ports_manual",
                &[("ports", ports), ("local", local_hint(upnp))],
            )),
            "searching" => out.push(check("ports", Level::Warn, "ports_searching", &[])),
            _ => out.push(check(
                "ports",
                Level::Warn,
                "ports_failed",
                &[
                    ("ports", ports),
                    ("local", local_hint(upnp)),
                    ("error", upnp.error.clone().unwrap_or_default()),
                ],
            )),
        }

        // Certificate = reachability proof from the internet.
        if port != 443 {
            out.push(check(
                "certificate",
                Level::Warn,
                "acme_port",
                &[("port", port.to_string())],
            ));
        }
        match tls {
            TlsStatus::Ready => out.push(check("certificate", Level::Ok, "cert_ok", &[])),
            TlsStatus::Pending => out.push(check("certificate", Level::Warn, "cert_pending", &[])),
            TlsStatus::Error(e) => out.push(check(
                "certificate",
                Level::Fail,
                "cert_error",
                &[("error", e.clone())],
            )),
            TlsStatus::SelfSigned => {}
        }
    }

    // From this computer to the public address (fails on routers without
    // NAT loopback, so only a warning).
    out.push(reach_self(settings).await);
    out
}

fn local_hint(upnp: &UpnpStatus) -> String {
    upnp.local_ip
        .map(|ip| ip.to_string())
        .or_else(|| upnp::lan_ipv4().first().map(ToString::to_string))
        .unwrap_or_default()
}

/// Ports to forward, like `443/tcp, 7881/tcp, 7882/udp`.
pub fn forwarded_ports(settings: &Settings) -> String {
    let p = &settings.ports;
    let mut v = vec![format!("{}/tcp", p.https)];
    if settings.voice {
        v.push(format!("{}/tcp", p.voice_tcp));
        v.push(format!("{}/udp", p.voice_udp));
    }
    v.join(", ")
}

async fn reach_self(settings: &Settings) -> Check {
    let url = format!("{}/health", settings.public_url());
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(6))
        // LAN mode: our own self-signed certificate.
        .danger_accept_invalid_certs(settings.is_lan())
        .build();
    let ok = match client {
        Ok(c) => c
            .get(&url)
            .send()
            .await
            .is_ok_and(|r| r.status().is_success()),
        Err(_) => false,
    };
    if ok {
        check(
            "self",
            Level::Ok,
            "self_ok",
            &[("url", settings.public_url())],
        )
    } else if settings.is_lan() {
        check(
            "self",
            Level::Fail,
            "self_failed_lan",
            &[("url", settings.public_url())],
        )
    } else {
        check(
            "self",
            Level::Warn,
            "self_failed",
            &[("url", settings.public_url())],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cgnat_detection() {
        assert!(is_shared_or_private("100.72.1.1".parse().unwrap()));
        assert!(is_shared_or_private("192.168.0.1".parse().unwrap()));
        assert!(!is_shared_or_private("100.128.0.1".parse().unwrap()));
        assert!(!is_shared_or_private("93.184.216.34".parse().unwrap()));
    }
}
