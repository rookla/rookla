//! The public HTTPS front: terminates TLS (Let's Encrypt via TLS-ALPN-01
//! on the same port, or a self-signed certificate), serves the web client
//! and forwards the API, the gateway and LiveKit signalling to the local
//! processes. It mirrors the Caddy configuration of `deploy/install.sh`.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use axum::body::Body;
use axum::http::{header, HeaderValue, Request, Response, StatusCode, Uri, Version};
use futures_util::StreamExt;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::client::legacy::Client;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::ServerConfig;
use serde::Serialize;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tower::ServiceExt;
use tower_http::services::{ServeDir, ServeFile};

use crate::logs::Logs;

/// The web client's Content-Security-Policy (same as in install.sh's
/// Caddyfile and the `<meta>` of the production build).
const WEB_CSP: &str = "default-src 'self'; connect-src 'self' https: wss:; img-src 'self' data: blob: https:; media-src 'self' blob: mediastream: https:; style-src 'self'; script-src 'self' 'wasm-unsafe-eval'; object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

/// Where the certificate comes from.
#[derive(Debug, Clone)]
pub enum TlsSource {
    /// Let's Encrypt (TLS-ALPN-01: needs the HTTPS port reachable as 443
    /// from the internet).
    Acme {
        domain: String,
        email: Option<String>,
        staging: bool,
        cache_dir: PathBuf,
    },
    /// A self-signed certificate for `host`, kept in `dir`.
    SelfSigned { host: String, dir: PathBuf },
}

/// State of the certificate, for the status page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", content = "detail", rename_all = "snake_case")]
pub enum TlsStatus {
    /// Waiting for Let's Encrypt.
    Pending,
    /// A certificate from Let's Encrypt is in use.
    Ready,
    /// Obtaining a certificate failed (retried automatically).
    Error(String),
    /// LAN mode: self-signed.
    SelfSigned,
}

#[derive(Debug, Clone)]
pub struct EdgeConfig {
    pub https_port: u16,
    /// `rookla-server` on loopback.
    pub server: SocketAddr,
    /// LiveKit on loopback (`None`: voice off).
    pub livekit: Option<SocketAddr>,
    /// The built web client.
    pub web_dir: PathBuf,
    /// Send HSTS (only with a real certificate).
    pub hsts: bool,
}

/// The running edge. Dropping it stops listening.
pub struct Edge {
    tasks: Vec<JoinHandle<()>>,
    pub tls: watch::Receiver<TlsStatus>,
}

impl Drop for Edge {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

struct Shared {
    config: EdgeConfig,
    client: Client<HttpConnector, Body>,
    web: ServeDir<ServeFile>,
}

/// The client address of a connection, for `X-Forwarded-For`.
#[derive(Clone, Copy)]
struct Peer(IpAddr);

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

fn server_config(
    build: impl FnOnce(
        rustls::ConfigBuilder<ServerConfig, rustls::WantsVerifier>,
    ) -> Result<ServerConfig>,
) -> Result<Arc<ServerConfig>> {
    let builder = ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .context("TLS versions")?;
    let mut config = build(builder)?;
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

/// Loads or creates the self-signed certificate of LAN mode. A new one is
/// made when the host name changed.
pub fn self_signed(
    host: &str,
    dir: &Path,
) -> Result<(CertificateDer<'static>, PrivateKeyDer<'static>)> {
    let cert_path = dir.join("cert.der");
    let key_path = dir.join("key.der");
    let host_path = dir.join("host.txt");
    if std::fs::read_to_string(&host_path).is_ok_and(|h| h == host) {
        if let (Ok(cert), Ok(key)) = (std::fs::read(&cert_path), std::fs::read(&key_path)) {
            return Ok((
                CertificateDer::from(cert),
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key)),
            ));
        }
    }
    let mut names = vec![host.to_owned()];
    if host != "localhost" {
        names.push("localhost".to_owned());
    }
    let mut params = rcgen::CertificateParams::new(names).context("certificate names")?;
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, format!("Rookla ({host})"));
    let now = time::OffsetDateTime::now_utc();
    params.not_before = now - time::Duration::days(1);
    params.not_after = now + time::Duration::days(3650);
    let key = rcgen::KeyPair::generate().context("generating key")?;
    let cert = params.self_signed(&key).context("signing certificate")?;
    crate::fsutil::private_dir(dir)?;
    std::fs::write(&cert_path, cert.der().as_ref())?;
    crate::fsutil::write_private(&key_path, &key.serialize_der())?;
    std::fs::write(&host_path, host)?;
    Ok((
        cert.der().clone(),
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
    ))
}

/// The SHA-256 fingerprint of the LAN certificate, to compare when the
/// browser warns.
pub fn fingerprint(dir: &Path) -> Option<String> {
    use sha2::{Digest, Sha256};
    let der = std::fs::read(dir.join("cert.der")).ok()?;
    let hex: Vec<String> = Sha256::digest(der)
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect();
    Some(hex.join(":"))
}

/// Pause after the `failures`-th failed certificate order in a row: at
/// most four failed validations in the first hour, then one per hour (Let's
/// Encrypt allows five per hour and domain).
pub fn acme_retry_delay(failures: usize) -> Duration {
    const MINUTES: [u64; 5] = [2, 10, 20, 30, 60];
    Duration::from_secs(60 * MINUTES[failures.min(MINUTES.len() - 1)])
}

/// The readable part of an ACME error: Let's Encrypt's `detail` text if
/// the error contains its problem document, else the error shortened.
pub fn acme_detail(error: &str) -> String {
    // The problem document is quoted (escaped) inside the error text.
    let mut unescaped = error.replace("\\n", " ");
    while unescaped.contains("\\\"") {
        unescaped = unescaped.replace("\\\\\"", "\"").replace("\\\"", "\"");
    }
    let detail = unescaped
        .split("\"detail\":")
        .nth(1)
        .and_then(|rest| rest.trim_start().strip_prefix('"'))
        // The value ends before the next field or the end of the object.
        .map(|rest| rest.split("\",").next().unwrap_or(rest))
        .map(|d| d.trim_end_matches(['"', '}', ' ']).trim().to_owned())
        .filter(|d| !d.is_empty());
    let text = detail.unwrap_or_else(|| error.to_owned());
    match text.char_indices().nth(300) {
        Some((i, _)) => format!("{}…", &text[..i]),
        None => text,
    }
}

/// Binds the HTTPS port (IPv4 and, if available, IPv6) and starts serving.
pub async fn start(config: EdgeConfig, tls: TlsSource, logs: Logs) -> Result<Edge> {
    let port = config.https_port;
    let listeners = bind(port, &logs).await?;

    let (tls_tx, tls_rx) = watch::channel(TlsStatus::Pending);
    let mut tasks = Vec::new();

    let (default_config, challenge_config) = match tls {
        TlsSource::SelfSigned { host, dir } => {
            let (cert, key) = self_signed(&host, &dir)?;
            let cfg = server_config(|b| {
                Ok(b.with_no_client_auth().with_single_cert(vec![cert], key)?)
            })?;
            let _ = tls_tx.send(TlsStatus::SelfSigned);
            (cfg, None)
        }
        TlsSource::Acme {
            domain,
            email,
            staging,
            cache_dir,
        } => {
            crate::fsutil::private_dir(&cache_dir)?;
            let mut state = rustls_acme::AcmeConfig::new([domain.clone()])
                .contact(email.iter().map(|e| format!("mailto:{e}")))
                .cache(rustls_acme::caches::DirCache::new(cache_dir))
                .directory_lets_encrypt(!staging)
                .state();
            let resolver = state.resolver();
            let cfg = server_config(|b| Ok(b.with_no_client_auth().with_cert_resolver(resolver)))?;
            let challenge = state.challenge_rustls_config_with_provider(provider());
            let logs = logs.clone();
            tasks.push(tokio::spawn(async move {
                let mut failures = 0usize;
                while let Some(event) = state.next().await {
                    match event {
                        Ok(ok) => {
                            failures = 0;
                            logs.push("host", format!("certificate: {ok:?}"));
                            if matches!(
                                ok,
                                rustls_acme::EventOk::DeployedCachedCert
                                    | rustls_acme::EventOk::DeployedNewCert
                            ) {
                                let _ = tls_tx.send(TlsStatus::Ready);
                            }
                        }
                        Err(err) => {
                            let text = err.to_string();
                            logs.push("host", format!("certificate error: {text}"));
                            let ready = *tls_tx.borrow() == TlsStatus::Ready;
                            if !ready {
                                let _ = tls_tx.send(TlsStatus::Error(acme_detail(&text)));
                            }
                            // rustls-acme retries after 1, 2, 4, 8 … seconds,
                            // which uses up Let's Encrypt's limit of five failed
                            // validations per hour within half a minute when the
                            // router or firewall isn't ready yet. Wait longer.
                            let wait = acme_retry_delay(failures);
                            failures += 1;
                            logs.push(
                                "host",
                                format!(
                                    "certificate: next attempt in {} minutes",
                                    wait.as_secs() / 60
                                ),
                            );
                            tokio::time::sleep(wait).await;
                        }
                    }
                }
            }));
            (cfg, Some(challenge))
        }
    };

    let mut http = HttpConnector::new();
    http.set_nodelay(true);
    let shared = Arc::new(Shared {
        web: ServeDir::new(&config.web_dir)
            .fallback(ServeFile::new(config.web_dir.join("index.html"))),
        client: Client::builder(TokioExecutor::new()).build(http),
        config,
    });

    let connections = Connections::default();
    for listener in listeners {
        let shared = shared.clone();
        let connections = connections.clone();
        let default_config = default_config.clone();
        let challenge_config = challenge_config.clone();
        tasks.push(tokio::spawn(async move {
            loop {
                let Ok((tcp, peer)) = listener.accept().await else {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                };
                let Some(slot) = connections.open(canonical(peer.ip())) else {
                    continue;
                };
                let _ = tcp.set_nodelay(true);
                let shared = shared.clone();
                let default_config = default_config.clone();
                let challenge_config = challenge_config.clone();
                tokio::spawn(async move {
                    let _slot = slot;
                    let _ =
                        serve_connection(tcp, peer, shared, default_config, challenge_config).await;
                });
            }
        }));
    }
    Ok(Edge { tasks, tls: tls_rx })
}

/// Windows: separate IPv4 and IPv6 sockets (IPv6 sockets are IPv6-only
/// there). Elsewhere one dual-stack `[::]` socket, else IPv4 only.
async fn bind(port: u16, logs: &Logs) -> Result<Vec<TcpListener>> {
    let v4 = SocketAddr::from((Ipv4Addr::UNSPECIFIED, port));
    let v6 = SocketAddr::from((Ipv6Addr::UNSPECIFIED, port));
    let in_use = || format!("port {port} is in use or not allowed");
    if cfg!(windows) {
        let mut listeners = vec![TcpListener::bind(v4).await.with_context(in_use)?];
        match TcpListener::bind(v6).await {
            Ok(l) => listeners.push(l),
            Err(e) => logs.push("host", format!("no IPv6 on port {port}: {e}")),
        }
        Ok(listeners)
    } else {
        match TcpListener::bind(v6).await {
            Ok(l) => Ok(vec![l]),
            Err(_) => Ok(vec![TcpListener::bind(v4).await.with_context(in_use)?]),
        }
    }
}

/// Most open connections, in all and from one address (IPv6: one /64).
/// Every open app keeps one for the gateway, and people behind the same
/// router share an address.
const MAX_CONNECTIONS: usize = 4096;
const MAX_CONNECTIONS_PER_PEER: usize = 512;
/// For the TLS handshake and for the headers of each request.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const HEADER_TIMEOUT: Duration = Duration::from_secs(60);

/// Counts open connections.
#[derive(Clone, Default)]
struct Connections(Arc<Mutex<HashMap<IpAddr, usize>>>);

impl Connections {
    /// A slot, freed when dropped; `None` when there are too many.
    fn open(&self, ip: IpAddr) -> Option<Slot> {
        let peer = match ip {
            IpAddr::V6(v6) => Ipv6Addr::from_bits(v6.to_bits() & !u128::from(u64::MAX)).into(),
            v4 => v4,
        };
        let mut open = self.0.lock().expect("connections lock");
        let total: usize = open.values().sum();
        let own = open.get(&peer).copied().unwrap_or(0);
        if total >= MAX_CONNECTIONS || own >= MAX_CONNECTIONS_PER_PEER {
            return None;
        }
        open.insert(peer, own + 1);
        Some(Slot(self.clone(), peer))
    }
}

struct Slot(Connections, IpAddr);

impl Drop for Slot {
    fn drop(&mut self) {
        let mut open = self.0 .0.lock().expect("connections lock");
        if let Some(n) = open.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                open.remove(&self.1);
            }
        }
    }
}

async fn serve_connection(
    tcp: tokio::net::TcpStream,
    peer: SocketAddr,
    shared: Arc<Shared>,
    default_config: Arc<ServerConfig>,
    challenge_config: Option<Arc<ServerConfig>>,
) -> Result<()> {
    let start = tokio::time::timeout(
        HANDSHAKE_TIMEOUT,
        tokio_rustls::LazyConfigAcceptor::new(rustls::server::Acceptor::default(), tcp),
    )
    .await??;
    if let Some(challenge) = challenge_config {
        if rustls_acme::is_tls_alpn_challenge(&start.client_hello()) {
            tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
                let mut tls = start.into_stream(challenge).await?;
                tokio::io::AsyncWriteExt::shutdown(&mut tls).await
            })
            .await??;
            return Ok(());
        }
    }
    let tls = tokio::time::timeout(HANDSHAKE_TIMEOUT, start.into_stream(default_config)).await??;
    // What TLS negotiated, so that nothing is spent waiting for the first
    // bytes to tell the versions apart.
    let http2 = tls.get_ref().1.alpn_protocol() == Some(b"h2");
    let ip = canonical(peer.ip());
    let service = hyper::service::service_fn(move |mut req: Request<hyper::body::Incoming>| {
        let shared = shared.clone();
        req.extensions_mut().insert(Peer(ip));
        async move { Ok::<_, std::convert::Infallible>(handle(shared, req.map(Body::new)).await) }
    });
    let mut builder = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new());
    builder
        .http1()
        .timer(TokioTimer::new())
        .header_read_timeout(HEADER_TIMEOUT);
    // Closes connections whose other side is gone.
    builder
        .http2()
        .timer(TokioTimer::new())
        .keep_alive_interval(HEADER_TIMEOUT)
        .keep_alive_timeout(HANDSHAKE_TIMEOUT);
    let builder = if http2 {
        builder.http2_only()
    } else {
        builder.http1_only()
    };
    builder
        .serve_connection_with_upgrades(TokioIo::new(tls), service)
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(())
}

/// IPv4-mapped IPv6 addresses as plain IPv4.
fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        v4 => v4,
    }
}

/// Which local process a path belongs to.
fn route(path: &str, voice: bool) -> Route {
    let under = |prefix: &str| path == prefix || path.starts_with(&format!("{prefix}/"));
    if under("/api") || path == "/.well-known/rookla" || path == "/health" {
        Route::Server
    } else if voice && under("/rtc") {
        Route::Livekit
    } else {
        Route::Web
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Route {
    Server,
    Livekit,
    Web,
}

async fn handle(shared: Arc<Shared>, req: Request<Body>) -> Response<Body> {
    let path = req.uri().path().to_owned();
    let mut response = match route(&path, shared.config.livekit.is_some()) {
        Route::Server => proxy(&shared, shared.config.server, req).await,
        Route::Livekit => match shared.config.livekit {
            Some(addr) => proxy(&shared, addr, req).await,
            None => plain(StatusCode::NOT_FOUND, "not found"),
        },
        Route::Web => serve_web(&shared, req, &path).await,
    };
    let headers = response.headers_mut();
    headers
        .entry(header::X_CONTENT_TYPE_OPTIONS)
        .or_insert(HeaderValue::from_static("nosniff"));
    headers
        .entry(header::REFERRER_POLICY)
        .or_insert(HeaderValue::from_static("no-referrer"));
    if shared.config.hsts {
        headers.insert(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=31536000"),
        );
    }
    response
}

async fn serve_web(shared: &Shared, req: Request<Body>, path: &str) -> Response<Body> {
    let assets = path.starts_with("/assets/");
    match shared.web.clone().oneshot(req).await {
        Ok(res) => {
            let mut res = res.map(Body::new);
            let headers = res.headers_mut();
            headers.insert(
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static(WEB_CSP),
            );
            headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
            let cache = if assets {
                "public, max-age=31536000, immutable"
            } else {
                "no-cache"
            };
            headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
            res
        }
        // ServeDir never fails: I/O errors become error responses.
        Err(infallible) => match infallible {},
    }
}

fn plain(status: StatusCode, text: &str) -> Response<Body> {
    let mut res = Response::new(Body::from(text.to_owned()));
    *res.status_mut() = status;
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    res
}

/// Forwards a request to a local process, including WebSocket upgrades.
async fn proxy(shared: &Shared, upstream: SocketAddr, mut req: Request<Body>) -> Response<Body> {
    let peer = req.extensions().get::<Peer>().map(|p| p.0);
    let client_upgrade = req
        .headers()
        .contains_key(header::UPGRADE)
        .then(|| hyper::upgrade::on(&mut req));
    let path_and_query = req
        .uri()
        .path_and_query()
        .map_or("/", |p| p.as_str())
        .to_owned();
    let Ok(uri) = format!("http://{upstream}{path_and_query}").parse::<Uri>() else {
        return plain(StatusCode::BAD_REQUEST, "bad request");
    };
    // HTTP/2 requests carry the host only in the URI.
    if !req.headers().contains_key(header::HOST) {
        if let Some(authority) = req.uri().authority().cloned() {
            if let Ok(v) = HeaderValue::from_str(authority.as_str()) {
                req.headers_mut().insert(header::HOST, v);
            }
        }
    }
    *req.uri_mut() = uri;
    *req.version_mut() = Version::HTTP_11;
    let headers = req.headers_mut();
    // Only the address we saw counts (the server trusts 127.0.0.1).
    headers.remove("x-forwarded-for");
    if let Some(ip) = peer {
        if let Ok(v) = HeaderValue::from_str(&ip.to_string()) {
            headers.insert("x-forwarded-for", v);
        }
    }
    headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));

    match shared.client.request(req).await {
        Ok(mut res) => {
            if res.status() == StatusCode::SWITCHING_PROTOCOLS {
                if let Some(client_upgrade) = client_upgrade {
                    let upstream_upgrade = hyper::upgrade::on(&mut res);
                    tokio::spawn(async move {
                        if let (Ok(a), Ok(b)) = tokio::join!(client_upgrade, upstream_upgrade) {
                            let _ = tokio::io::copy_bidirectional(
                                &mut TokioIo::new(a),
                                &mut TokioIo::new(b),
                            )
                            .await;
                        }
                    });
                }
            }
            res.map(Body::new)
        }
        Err(_) => plain(StatusCode::BAD_GATEWAY, "the server is starting or stopped"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes() {
        assert_eq!(route("/api/v0/users/@me", true), Route::Server);
        assert_eq!(route("/api", true), Route::Server);
        assert_eq!(route("/apix", true), Route::Web);
        assert_eq!(route("/.well-known/rookla", true), Route::Server);
        assert_eq!(route("/health", true), Route::Server);
        assert_eq!(route("/rtc", true), Route::Livekit);
        assert_eq!(route("/rtc/validate", true), Route::Livekit);
        // LiveKit's admin API is only for the server, on loopback.
        assert_eq!(route("/twirp/x", true), Route::Web);
        assert_eq!(route("/rtc", false), Route::Web);
        assert_eq!(route("/", true), Route::Web);
        assert_eq!(route("/assets/a.js", true), Route::Web);
    }

    #[test]
    fn limits_connections_per_peer() {
        let connections = Connections::default();
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let mut slots: Vec<Slot> = (0..MAX_CONNECTIONS_PER_PEER)
            .map(|i| connections.open(ip(&format!("2001:db8::{i:x}"))).unwrap())
            .collect();
        // The same /64, however many addresses it uses.
        assert!(connections.open(ip("2001:db8::ffff:1")).is_none());
        assert!(connections.open(ip("2001:db8:0:1::1")).is_some());
        assert!(connections.open(ip("192.0.2.1")).is_some());
        slots.pop();
        assert!(connections.open(ip("2001:db8::ffff:1")).is_some());
        slots.clear();
        assert!(connections.0.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn serves_both_http_versions_and_drops_silent_clients() {
        let dir = std::env::temp_dir().join(format!("rookla-host-edge-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("web")).unwrap();
        std::fs::write(dir.join("web").join("index.html"), "hello").unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let config = EdgeConfig {
            https_port: port,
            server: SocketAddr::from(([127, 0, 0, 1], 9)),
            livekit: None,
            web_dir: dir.join("web"),
            hsts: false,
        };
        let tls = TlsSource::SelfSigned {
            host: "localhost".into(),
            dir: dir.join("tls"),
        };
        let _edge = start(config, tls, Logs::default()).await.unwrap();
        let url = format!("https://127.0.0.1:{port}/");
        let builder = || reqwest::Client::builder().danger_accept_invalid_certs(true);
        for (client, version) in [
            (builder().http1_only(), Version::HTTP_11),
            (builder(), Version::HTTP_2),
        ] {
            let res = client.build().unwrap().get(&url).send().await.unwrap();
            assert_eq!(res.version(), version);
            assert_eq!(res.text().await.unwrap(), "hello");
        }
        // One that connects and says nothing is closed.
        let mut silent = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        let closed = tokio::time::timeout(
            HANDSHAKE_TIMEOUT * 2,
            tokio::io::AsyncReadExt::read(&mut silent, &mut [0; 8]),
        )
        .await
        .expect("still open");
        assert!(matches!(closed, Ok(0) | Err(_)));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn acme_retries_stay_under_the_limit() {
        // Failed attempts at t = 0 and after each pause, within one hour.
        let mut t = 0;
        let mut in_first_hour = 1;
        for i in 0.. {
            t += acme_retry_delay(i).as_secs();
            if t >= 3600 {
                break;
            }
            in_first_hour += 1;
        }
        assert!(in_first_hour < 5, "{in_first_hour} attempts");
        assert_eq!(acme_retry_delay(99).as_secs(), 3600);
    }

    #[test]
    fn acme_errors() {
        let raw = r#"order: acme error: http request error: non 2xx http status: 400 "{
  \"type\": \"urn:ietf:params:acme:error:rejectedIdentifier\",
  \"detail\": \"Invalid identifiers requested :: Cannot issue for \\\"x.invalid\\\": Domain name does not end with a valid public suffix (TLD)\",
  \"status\": 400
}""#;
        let d = acme_detail(raw);
        assert_eq!(
            d,
            "Invalid identifiers requested :: Cannot issue for \"x.invalid\": Domain name does not end with a valid public suffix (TLD)"
        );
        assert_eq!(acme_detail("timeout"), "timeout");
    }

    #[test]
    fn mapped_addresses() {
        let mapped: IpAddr = "::ffff:192.168.1.5".parse().unwrap();
        assert_eq!(canonical(mapped), "192.168.1.5".parse::<IpAddr>().unwrap());
    }

    #[test]
    fn self_signed_is_kept() {
        let dir = std::env::temp_dir().join(format!("rookla-host-tls-{}", std::process::id()));
        let (a, _) = self_signed("192.168.1.9", &dir).unwrap();
        let (b, _) = self_signed("192.168.1.9", &dir).unwrap();
        assert_eq!(a, b);
        let (c, _) = self_signed("pc.local", &dir).unwrap();
        assert_ne!(a, c);
        assert!(fingerprint(&dir).unwrap().len() == 95);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Runs a TLS handshake in memory and returns the key exchange group the
    /// edge negotiated with a client offering `groups`.
    fn negotiated_group(
        groups: Vec<&'static dyn rustls::crypto::SupportedKxGroup>,
    ) -> rustls::NamedGroup {
        let dir = std::env::temp_dir().join(format!(
            "rookla-host-kx-{}-{}",
            std::process::id(),
            groups.len()
        ));
        let (cert, key) = self_signed("localhost", &dir).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let server = server_config(|b| {
            Ok(b.with_no_client_auth()
                .with_single_cert(vec![cert.clone()], key)?)
        })
        .unwrap();
        let mut roots = rustls::RootCertStore::empty();
        roots.add(cert).unwrap();
        let client_provider = rustls::crypto::CryptoProvider {
            kx_groups: groups,
            ..rustls::crypto::aws_lc_rs::default_provider()
        };
        let client = rustls::ClientConfig::builder_with_provider(Arc::new(client_provider))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let mut client =
            rustls::ClientConnection::new(Arc::new(client), "localhost".try_into().unwrap())
                .unwrap();
        let mut server = rustls::ServerConnection::new(server).unwrap();
        while client.is_handshaking() || server.is_handshaking() {
            let mut buf = Vec::new();
            while client.wants_write() {
                client.write_tls(&mut buf).unwrap();
            }
            server.read_tls(&mut buf.as_slice()).unwrap();
            server.process_new_packets().unwrap();
            buf.clear();
            while server.wants_write() {
                server.write_tls(&mut buf).unwrap();
            }
            client.read_tls(&mut buf.as_slice()).unwrap();
            client.process_new_packets().unwrap();
        }
        server.negotiated_key_exchange_group().unwrap().name()
    }

    #[test]
    fn tls_prefers_post_quantum_key_exchange() {
        use rustls::crypto::aws_lc_rs::kx_group;
        assert_eq!(
            negotiated_group(vec![kx_group::X25519MLKEM768, kx_group::X25519]),
            rustls::NamedGroup::X25519MLKEM768
        );
        // Clients without ML-KEM still connect.
        assert_eq!(
            negotiated_group(vec![kx_group::X25519]),
            rustls::NamedGroup::X25519
        );
    }
}
