//! The bundled PostgreSQL: one cluster in the data directory, listening on
//! 127.0.0.1 only, password authentication with a generated password.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use anyhow::{Context, Result};
use sqlx::{AssertSqlSafe, Connection, PgConnection};

use crate::logs::Logs;
use crate::paths::Binaries;
use crate::process::{command, run};

pub const USER: &str = "rookla";
pub const DATABASE: &str = "rookla";

#[derive(Debug, Clone)]
pub struct Postgres {
    pub bins: Binaries,
    pub data: PathBuf,
    pub log_file: PathBuf,
    pub port: u16,
    pub password: String,
}

impl Postgres {
    pub fn url(&self, database: &str) -> String {
        format!(
            "postgres://{USER}:{}@127.0.0.1:{}/{database}",
            self.password, self.port
        )
    }

    fn pg(&self, name: &str) -> tokio::process::Command {
        let mut cmd = command(&self.bins.pg(name));
        cmd.env("PGPASSWORD", &self.password)
            .env_remove("PGDATA")
            .env_remove("PGHOST")
            .env_remove("PGPORT")
            .env_remove("PGUSER")
            .env_remove("PGDATABASE");
        cmd
    }

    pub fn is_initialized(&self) -> bool {
        self.data.join("PG_VERSION").exists()
    }

    /// Creates the cluster on first start.
    pub async fn init_if_needed(&self, logs: &Logs) -> Result<()> {
        if self.is_initialized() {
            return Ok(());
        }
        let parent = self.data.parent().context("data dir has no parent")?;
        std::fs::create_dir_all(parent)?;
        let pwfile = parent.join("pg-password.tmp");
        std::fs::write(&pwfile, &self.password)?;
        logs.push("host", "creating the database (first start)");
        let mut cmd = self.pg("initdb");
        cmd.arg("-D")
            .arg(&self.data)
            .args([
                "-U",
                USER,
                "-E",
                "UTF8",
                "--no-locale",
                "--auth=scram-sha-256",
            ])
            .arg(format!("--pwfile={}", pwfile.display()));
        let result = run("postgres", cmd, logs).await;
        let _ = std::fs::remove_file(&pwfile);
        result
    }

    /// Starts the server and creates the database if needed.
    pub async fn start(&self, logs: &Logs) -> Result<()> {
        // A cluster left running by a crashed host: stop it first, it may
        // use another port.
        if self.data.join("postmaster.pid").exists() {
            let _ = self.stop(logs).await;
        }
        if let Some(dir) = self.log_file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut cmd = self.pg("pg_ctl");
        cmd.arg("start")
            .args(["-w", "-t", "120", "-D"])
            .arg(&self.data)
            .arg("-l")
            .arg(&self.log_file)
            .arg("-o")
            .arg(format!(
                "-p {} -c listen_addresses=127.0.0.1 -c max_connections=60",
                self.port
            ));
        // postgres inherits pg_ctl's handles: with pipes, waiting for the
        // output would wait for the database to exit.
        cmd.stdout(Stdio::null()).stderr(Stdio::null());
        let status = cmd.status().await.context("starting pg_ctl")?;
        if !status.success() {
            let tail = tail_file(&self.log_file, 8);
            anyhow::bail!(
                "the database did not start ({status}): {}",
                tail.join(" / ")
            );
        }
        logs.push(
            "postgres",
            format!("database running on 127.0.0.1:{}", self.port),
        );
        self.ensure_database().await
    }

    async fn ensure_database(&self) -> Result<()> {
        let mut conn = PgConnection::connect(&self.url("postgres"))
            .await
            .context("connecting to the database")?;
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_database WHERE datname = $1)")
                .bind(DATABASE)
                .fetch_one(&mut conn)
                .await?;
        if !exists {
            sqlx::query(AssertSqlSafe(format!("CREATE DATABASE {DATABASE}")))
                .execute(&mut conn)
                .await?;
        }
        Ok(())
    }

    pub async fn stop(&self, logs: &Logs) -> Result<()> {
        let mut cmd = self.pg("pg_ctl");
        cmd.arg("stop")
            .args(["-m", "fast", "-w", "-D"])
            .arg(&self.data);
        cmd.stdout(Stdio::null()).stderr(Stdio::null());
        let status = cmd.status().await.context("starting pg_ctl")?;
        anyhow::ensure!(status.success(), "pg_ctl stop failed ({status})");
        logs.push("postgres", "database stopped");
        Ok(())
    }

    /// Writes a dump of the Rookla database (custom format).
    pub async fn dump(&self, file: &Path, logs: &Logs) -> Result<()> {
        let mut cmd = self.pg("pg_dump");
        cmd.args(["-h", "127.0.0.1", "-p", &self.port.to_string(), "-U", USER])
            .args(["-Fc", "-f"])
            .arg(file)
            .arg(DATABASE);
        run("postgres", cmd, logs).await
    }

    /// Replaces the Rookla database with a dump. The server must be stopped.
    pub async fn restore(&self, file: &Path, logs: &Logs) -> Result<()> {
        {
            let mut conn = PgConnection::connect(&self.url("postgres")).await?;
            sqlx::query(AssertSqlSafe(format!(
                "DROP DATABASE IF EXISTS {DATABASE} WITH (FORCE)"
            )))
            .execute(&mut conn)
            .await?;
            sqlx::query(AssertSqlSafe(format!("CREATE DATABASE {DATABASE}")))
                .execute(&mut conn)
                .await?;
        }
        let mut cmd = self.pg("pg_restore");
        cmd.args(["-h", "127.0.0.1", "-p", &self.port.to_string(), "-U", USER])
            .args(["--no-owner", "--exit-on-error", "-d", DATABASE])
            .arg(file);
        run("postgres", cmd, logs).await
    }
}

/// The last `n` lines of a text file.
pub fn tail_file(path: &Path, n: usize) -> Vec<String> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<String> = text.lines().rev().take(n).map(str::to_owned).collect();
    lines.into_iter().rev().collect()
}
