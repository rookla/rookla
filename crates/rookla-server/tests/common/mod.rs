//! Test harness: runs a full server on a random port against a fresh
//! database provided by `#[sqlx::test]`.
//!
//! Requires `DATABASE_URL` pointing at a Postgres server where the user may
//! create databases (see `docker-compose.yml`).

#![allow(dead_code)]

use std::net::SocketAddr;

use ed25519_dalek::SigningKey;
use reqwest::{Method, StatusCode};
use rookla_proto::api::TokenResponse;
use rookla_server::config::Config;
use rookla_server::federation::FederationConfig;
use rookla_server::keys::ServerKey;
use rookla_server::ratelimit::{RateLimits, Rule};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool};

pub struct TestServer {
    pub addr: SocketAddr,
    pub server_name: String,
    /// The server's signing key, so tests can forge or sign S2S requests.
    pub signing_key: SigningKey,
    /// The server's state, e.g. to run background jobs on demand.
    pub state: std::sync::Arc<rookla_server::state::AppState>,
    pub http: reqwest::Client,
}

/// A PNG image of 1x1 pixels.
#[allow(dead_code)]
pub const PNG: &[u8] = b"\
    \x89\x50\x4e\x47\x0d\x0a\x1a\x0a\x00\x00\x00\x0d\x49\x48\x44\x52\x00\x00\x00\x01\
    \x00\x00\x00\x01\x08\x02\x00\x00\x00\x90\x77\x53\xde\x00\x00\x00\x0c\x49\x44\x41\
    \x54\x78\x9c\x63\x60\x60\x60\x00\x00\x00\x04\x00\x01\xf6\x17\x38\x55\x00\x00\x00\
    \x00\x49\x45\x4e\x44\xae\x42\x60\x82";

pub async fn spawn(db: PgPool) -> TestServer {
    spawn_with(db, |_| {}).await
}

/// Spawns a server after letting the test adjust its configuration.
///
/// Server names are `127.0.0.1:<port>` and federation runs over plain HTTP
/// to loopback (insecure dev mode), so two test servers can federate.
/// The user `admin` is a server operator; the auth rate limit is generous
/// so tests can register many users from 127.0.0.1.
pub async fn spawn_with(db: PgPool, configure: impl FnOnce(&mut Config)) -> TestServer {
    spawn_full(db, configure, |key| key).await
}

/// Spawns a server whose signing key the test can adjust (for example to
/// add retired keys).
pub async fn spawn_full(
    db: PgPool,
    configure: impl FnOnce(&mut Config),
    adjust_key: impl FnOnce(ServerKey) -> ServerKey,
) -> TestServer {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_name = format!("127.0.0.1:{}", addr.port());
    let limits = RateLimits {
        auth: Rule::new(1000, 60),
        login: Rule::new(1000, 60),
        ..RateLimits::default()
    };
    let mut config = Config {
        server_name: server_name.clone(),
        bind_addr: addr,
        public_url: format!("http://{addr}"),
        data_dir: std::env::temp_dir(),
        database_url: String::new(),
        worker_id: 1,
        registration: rookla_proto::moderation::RegistrationMode::Open,
        admins: vec!["admin".to_owned()],
        trusted_proxy: None,
        limits,
        federation: FederationConfig {
            insecure_http: true,
            ..FederationConfig::default()
        },
        voice: None,
        previews: rookla_server::previews::PreviewConfig {
            enabled: true,
            allow_private: true,
        },
        storage: rookla_server::storage::StorageConfig::Local {
            dir: std::env::temp_dir().join(format!("rookla-test-uploads-{}", addr.port())),
        },
        uploads: rookla_server::config::UploadConfig::default(),
        report_retention: Some(rookla_server::config::DEFAULT_REPORT_RETENTION),
        remote_user_retention: Some(rookla_server::config::DEFAULT_REMOTE_USER_RETENTION),
        push: rookla_server::push::PushConfig::default(),
    };
    configure(&mut config);
    let signing_key = ServerKey::generate().unwrap();
    let key = adjust_key(ServerKey::from_signing_key(signing_key.clone()));
    let state = rookla_server::build_state(config, key, db).unwrap();
    rookla_server::voice::spawn_background(state.clone());
    let app = rookla_server::routes::router(state.clone())
        .into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    TestServer {
        addr,
        server_name,
        signing_key,
        state,
        http: reqwest::Client::new(),
    }
}

/// Creates a second, migrated database next to the one `#[sqlx::test]`
/// provides, for a second server in federation tests.
pub async fn second_database(db: &PgPool, suffix: &str) -> PgPool {
    let name: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(db)
        .await
        .unwrap();
    // Test database names are near the 63-byte identifier limit, so derive
    // a short, deterministic name (reruns drop the stale copy first).
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    name.hash(&mut hasher);
    let other = format!("ocfed_{:016x}_{suffix}", hasher.finish());
    sqlx::query(AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS \"{other}\" WITH (FORCE)"
    )))
    .execute(db)
    .await
    .unwrap();
    sqlx::query(AssertSqlSafe(format!("CREATE DATABASE \"{other}\"")))
        .execute(db)
        .await
        .unwrap();
    let options = (*db.connect_options()).clone().database(&other);
    let pool = PgPool::connect_with(options).await.unwrap();
    rookla_server::MIGRATOR.run(&pool).await.unwrap();
    pool
}

/// A logged-in test user.
#[derive(Clone)]
pub struct Session {
    pub token: String,
    pub refresh: String,
    pub id: String,
    pub handle: String,
}

impl TestServer {
    pub fn url(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, path)
    }

    pub fn ws_url(&self) -> String {
        format!("ws://{}/api/v0/gateway", self.addr)
    }

    /// Sends a request and returns status plus JSON body (Null if empty).
    pub async fn call(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut req = self
            .http
            .request(method, self.url(&format!("/api/v0{path}")));
        if let Some(t) = token {
            req = req.bearer_auth(t);
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        let res = req.send().await.unwrap();
        let status = res.status();
        let text = res.text().await.unwrap();
        let value = if text.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap_or(Value::String(text))
        };
        (status, value)
    }

    /// Like [`call`] but asserts the status and decodes the body.
    pub async fn ok<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        token: &str,
        body: Option<Value>,
        expected: StatusCode,
    ) -> T {
        let (status, value) = self.call(method, path, Some(token), body).await;
        assert_eq!(status, expected, "{path}: {value}");
        serde_json::from_value(value).unwrap()
    }

    /// Registers a user who accepts DMs from everyone (the default only
    /// allows users sharing a guild).
    pub async fn register_open(&self, username: &str) -> Session {
        let user = self.register(username).await;
        self.set_dm_policy(&user, "everyone").await;
        user
    }

    pub async fn set_dm_policy(&self, user: &Session, policy: &str) {
        let (status, body) = self
            .call(
                Method::PATCH,
                "/users/@me/privacy",
                Some(&user.token),
                Some(json!({ "dm_policy": policy })),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    /// Creates a registration invite like `rookla-server invite` does.
    pub async fn server_invite(&self) -> String {
        let code = rookla_server::api::admin::new_registration_invite_code().unwrap();
        sqlx::query("INSERT INTO registration_invites (code, max_uses) VALUES ($1, 1)")
            .bind(&code)
            .execute(&self.state.db)
            .await
            .unwrap();
        code
    }

    pub async fn register(&self, username: &str) -> Session {
        let invite = match self.state.is_admin_username(username, None) {
            true => Some(self.server_invite().await),
            false => None,
        };
        let (status, body) = self
            .call(
                Method::POST,
                "/auth/register",
                None,
                Some(
                    json!({ "username": username, "password": "hunter2hunter2", "invite": invite }),
                ),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let tokens: TokenResponse = serde_json::from_value(body).unwrap();
        Session {
            token: tokens.access_token,
            refresh: tokens.refresh_token,
            id: tokens.user.id.to_string(),
            handle: tokens.user.handle.to_string(),
        }
    }
}
