//! Outbound HTTP for federation, hardened against SSRF.
//!
//! - Only `https` (plain `http` only with the insecure dev flag).
//! - The host is resolved here and every address is checked; private,
//!   loopback, link-local and similar targets are refused (unless the dev
//!   flag is set). The connection is then pinned to the checked addresses,
//!   so a second DNS answer cannot redirect it (DNS rebinding).
//! - No redirects, short timeouts and a response size limit.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use axum::http::{HeaderMap, StatusCode};
use reqwest::{Method, Url};

use crate::error::ApiError;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Largest response body accepted from another server.
pub const MAX_RESPONSE_BYTES: usize = 256 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum OutboundError {
    #[error("invalid URL")]
    InvalidUrl,
    #[error("scheme not allowed")]
    SchemeNotAllowed,
    #[error("target address not allowed")]
    ForbiddenAddress,
    #[error("could not resolve host")]
    Resolve,
    #[error("request failed: {0}")]
    Request(String),
    #[error("response too large")]
    TooLarge,
}

impl From<OutboundError> for ApiError {
    fn from(err: OutboundError) -> Self {
        tracing::debug!(error = %err, "outbound federation request failed");
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "federation_unreachable",
            "the other server could not be reached",
        )
    }
}

/// Whether an address may be contacted when insecure mode is off.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public_v4(v4);
            }
            let seg0 = v6.segments()[0];
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (seg0 & 0xfe00) == 0xfc00 // unique local fc00::/7
                || (seg0 & 0xffc0) == 0xfe80 // link local fe80::/10
                || (seg0 == 0x2001 && v6.segments()[1] == 0x0db8) // documentation
                || v6 == Ipv6Addr::new(0x64, 0xff9b, 0, 0, 0, 0, 0, 0)) // NAT64 prefix root
        }
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        || o[0] == 0
        || (o[0] == 100 && (o[1] & 0xc0) == 64) // shared address space 100.64/10
        || (o[0] == 192 && o[1] == 0 && o[2] == 0) // IETF protocol assignments
        || (o[0] == 198 && (o[1] & 0xfe) == 18) // benchmarking 198.18/15
        || o[0] >= 240) // reserved
}

/// Performs one outbound request and returns status and body.
pub async fn send(
    insecure: bool,
    method: Method,
    url: &str,
    headers: HeaderMap,
    body: Option<Vec<u8>>,
) -> Result<(StatusCode, Vec<u8>), OutboundError> {
    send_limited(insecure, method, url, headers, body, MAX_RESPONSE_BYTES).await
}

/// Like [`send`] with a custom response size limit.
pub async fn send_limited(
    insecure: bool,
    method: Method,
    url: &str,
    headers: HeaderMap,
    body: Option<Vec<u8>>,
    max_response: usize,
) -> Result<(StatusCode, Vec<u8>), OutboundError> {
    let url = Url::parse(url).map_err(|_| OutboundError::InvalidUrl)?;
    match url.scheme() {
        "https" => {}
        "http" if insecure => {}
        _ => return Err(OutboundError::SchemeNotAllowed),
    }
    let host = url.host_str().ok_or(OutboundError::InvalidUrl)?.to_owned();
    let port = url
        .port_or_known_default()
        .ok_or(OutboundError::InvalidUrl)?;

    let addrs: Vec<SocketAddr> = match host.trim_matches(['[', ']']).parse::<IpAddr>() {
        Ok(ip) => vec![SocketAddr::new(ip, port)],
        Err(_) => tokio::net::lookup_host((host.as_str(), port))
            .await
            .map_err(|_| OutboundError::Resolve)?
            .collect(),
    };
    if addrs.is_empty() {
        return Err(OutboundError::Resolve);
    }
    if !insecure && addrs.iter().any(|a| !is_public(a.ip())) {
        return Err(OutboundError::ForbiddenAddress);
    }

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .no_proxy()
        .resolve_to_addrs(&host, &addrs)
        .user_agent(concat!("Rookla/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| OutboundError::Request(e.to_string()))?;

    let mut request = client.request(method, url).headers(headers);
    if let Some(body) = body {
        request = request
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body);
    }
    let mut response = request
        .send()
        .await
        .map_err(|e| OutboundError::Request(e.to_string()))?;
    let status = StatusCode::from_u16(response.status().as_u16())
        .map_err(|e| OutboundError::Request(e.to_string()))?;
    if response
        .content_length()
        .is_some_and(|len| len > max_response as u64)
    {
        return Err(OutboundError::TooLarge);
    }
    let mut buf = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| OutboundError::Request(e.to_string()))?
    {
        if buf.len() + chunk.len() > max_response {
            return Err(OutboundError::TooLarge);
        }
        buf.extend_from_slice(&chunk);
    }
    Ok((status, buf))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_addresses() {
        for bad in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "::1",
            "fe80::1",
            "fd00::1",
            "::ffff:127.0.0.1",
        ] {
            assert!(!is_public(bad.parse().unwrap()), "{bad} must be refused");
        }
        for good in ["1.1.1.1", "93.184.216.34", "2606:4700::1111"] {
            assert!(is_public(good.parse().unwrap()), "{good} must be allowed");
        }
    }

    #[tokio::test]
    async fn refuses_private_targets_and_plain_http() {
        let err = send(
            false,
            Method::GET,
            "https://127.0.0.1/x",
            HeaderMap::new(),
            None,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, OutboundError::ForbiddenAddress));
        let err = send(
            false,
            Method::GET,
            "http://example.org/x",
            HeaderMap::new(),
            None,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, OutboundError::SchemeNotAllowed));
    }
}
