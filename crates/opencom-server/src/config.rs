//! Server configuration, read from environment variables.

use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{Context, Result};
use opencom_proto::user_id::validate_server_name;

/// Runtime configuration of an OpenCom server.
#[derive(Debug, Clone)]
pub struct Config {
    /// Public server name used in user ids, e.g. `chat.example.org`.
    pub server_name: String,
    /// Address the HTTP listener binds to.
    pub bind_addr: SocketAddr,
    /// Public base URL of the API as seen by clients and other servers.
    pub public_url: String,
    /// Directory for persistent data such as the signing key.
    pub data_dir: PathBuf,
}

impl Config {
    /// Loads the configuration from `OPENCOM_*` environment variables.
    ///
    /// | Variable              | Default                  |
    /// |-----------------------|--------------------------|
    /// | `OPENCOM_SERVER_NAME` | `localhost:8080`         |
    /// | `OPENCOM_BIND`        | `127.0.0.1:8080`         |
    /// | `OPENCOM_PUBLIC_URL`  | `http://<server_name>`   |
    /// | `OPENCOM_DATA_DIR`    | `./data`                 |
    pub fn from_env() -> Result<Self> {
        let server_name = env_or("OPENCOM_SERVER_NAME", "localhost:8080");
        validate_server_name(&server_name)
            .with_context(|| format!("invalid OPENCOM_SERVER_NAME {server_name:?}"))?;

        let bind_addr = env_or("OPENCOM_BIND", "127.0.0.1:8080")
            .parse()
            .context("invalid OPENCOM_BIND")?;

        let public_url = std::env::var("OPENCOM_PUBLIC_URL")
            .unwrap_or_else(|_| format!("http://{server_name}"))
            .trim_end_matches('/')
            .to_owned();

        let data_dir = PathBuf::from(env_or("OPENCOM_DATA_DIR", "./data"));

        Ok(Self {
            server_name,
            bind_addr,
            public_url,
            data_dir,
        })
    }
}

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_owned())
}
