//! Test harness: runs a full server on a random port against a fresh
//! database provided by `#[sqlx::test]`.
//!
//! Requires `DATABASE_URL` pointing at a Postgres server where the user may
//! create databases (see `docker-compose.yml`).

#![allow(dead_code)]

use std::net::SocketAddr;

use opencom_proto::api::TokenResponse;
use opencom_server::config::Config;
use opencom_server::keys::ServerKey;
use opencom_server::ratelimit::{RateLimits, Rule};
use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use sqlx::PgPool;

pub struct TestServer {
    pub addr: SocketAddr,
    pub server_name: String,
    http: reqwest::Client,
}

pub async fn spawn(db: PgPool) -> TestServer {
    spawn_with(db, |_| {}).await
}

/// Spawns a server after adjusting the test configuration. Defaults: the
/// user `admin` is a server operator; the auth rate limit is generous so
/// tests can register many users from 127.0.0.1.
pub async fn spawn_with(db: PgPool, adjust: impl FnOnce(&mut Config)) -> TestServer {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_name = format!("localhost:{}", addr.port());
    let limits = RateLimits {
        auth: Rule::new(1000, 60),
        ..RateLimits::default()
    };
    let mut config = Config {
        server_name: server_name.clone(),
        bind_addr: addr,
        public_url: format!("http://{addr}"),
        data_dir: std::env::temp_dir(),
        database_url: String::new(),
        worker_id: 1,
        registration_open: true,
        admins: vec!["admin".to_owned()],
        trusted_proxy: None,
        limits,
    };
    adjust(&mut config);
    let key = ServerKey::from_signing_key(ServerKey::generate().unwrap());
    let state = opencom_server::build_state(config, key, db).unwrap();
    let app =
        opencom_server::routes::router(state).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    TestServer {
        addr,
        server_name,
        http: reqwest::Client::new(),
    }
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

    pub async fn register(&self, username: &str) -> Session {
        let (status, body) = self
            .call(
                Method::POST,
                "/auth/register",
                None,
                Some(json!({ "username": username, "password": "hunter2hunter2" })),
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
