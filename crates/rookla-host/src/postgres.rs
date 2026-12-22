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
        self.pg_from(&self.bins.pg(name))
    }

    /// A PostgreSQL program (also one of another version) with a clean
    /// environment and the password set.
    pub(crate) fn pg_from(&self, program: &Path) -> tokio::process::Command {
        let mut cmd = command(program);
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
        logs.push("host", "creating the database (first start)");
        // Built next to its place and moved there when complete: initdb
        // writes PG_VERSION early, so an interrupted one would count as
        // initialized and never start.
        let building = self.data.with_file_name("postgres-initdb");
        if building.exists() {
            std::fs::remove_dir_all(&building).context("removing an unfinished database")?;
        }
        self.initdb_with(&building, &[], logs).await?;
        // Only removes an empty folder.
        let _ = std::fs::remove_dir(&self.data);
        crate::fsutil::rename(&building, &self.data).context("moving the new database into place")
    }

    /// Whether the database server runs.
    pub async fn is_running(&self) -> bool {
        let mut cmd = self.pg("pg_ctl");
        cmd.arg("status").arg("-D").arg(&self.data);
        cmd.stdout(Stdio::null()).stderr(Stdio::null());
        // 3: not running. Anything else (can't tell) counts as running.
        cmd.status().await.map_or(true, |s| s.code() != Some(3))
    }

    /// Creates a cluster in `dir` with the bundled version, the user and
    /// the password, plus `extra` initdb options.
    pub(crate) async fn initdb_with(&self, dir: &Path, extra: &[&str], logs: &Logs) -> Result<()> {
        let parent = dir.parent().context("data dir has no parent")?;
        std::fs::create_dir_all(parent)?;
        let pwfile = parent.join("pg-password.tmp");
        crate::fsutil::write_private(&pwfile, self.password.as_bytes())?;
        let mut cmd = self.pg("initdb");
        cmd.arg("-D")
            .arg(dir)
            .args([
                "-U",
                USER,
                "-E",
                "UTF8",
                "--no-locale",
                "--auth=scram-sha-256",
            ])
            .args(extra)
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
        crate::logs::rotate_if_large(&self.log_file);
        let mut cmd = self.pg("pg_ctl");
        cmd.arg("start")
            .args(["-w", "-t", "120", "-D"])
            .arg(&self.data)
            .arg("-l")
            .arg(&self.log_file)
            .arg("-o")
            .arg(format!(
                "-p {} -c listen_addresses=127.0.0.1 -c max_connections=60 \
                 -c log_checkpoints=off",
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
            // Never start on an empty database while the real one waits
            // under another name (an interrupted restore).
            if database_exists(&mut conn, PREVIOUS_DATABASE).await? {
                rename_database(&mut conn, PREVIOUS_DATABASE, DATABASE).await?;
            } else {
                sqlx::query(AssertSqlSafe(format!("CREATE DATABASE {DATABASE}")))
                    .execute(&mut conn)
                    .await?;
            }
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

    /// Imports a dump into a side database ([`RESTORE_DATABASE`]); the
    /// live database stays untouched. Swap it in with [`Self::swap_in`].
    pub async fn restore_side(&self, file: &Path, logs: &Logs) -> Result<()> {
        {
            let mut conn = PgConnection::connect(&self.url("postgres")).await?;
            drop_database(&mut conn, RESTORE_DATABASE).await?;
            sqlx::query(AssertSqlSafe(format!("CREATE DATABASE {RESTORE_DATABASE}")))
                .execute(&mut conn)
                .await?;
        }
        let mut cmd = self.pg("pg_restore");
        cmd.args(["-h", "127.0.0.1", "-p", &self.port.to_string(), "-U", USER])
            .args(["--no-owner", "--exit-on-error", "-d", RESTORE_DATABASE])
            .arg(file);
        let result = run("postgres", cmd, logs).await;
        if result.is_err() {
            if let Ok(mut conn) = PgConnection::connect(&self.url("postgres")).await {
                let _ = drop_database(&mut conn, RESTORE_DATABASE).await;
            }
        }
        result
    }

    /// Makes the restored side database the live one; the previous live
    /// database is kept as [`PREVIOUS_DATABASE`] until
    /// [`Self::drop_previous`] (or [`Self::swap_back`] on failure). The
    /// server must be stopped.
    pub async fn swap_in(&self) -> Result<()> {
        let mut conn = PgConnection::connect(&self.url("postgres")).await?;
        drop_database(&mut conn, PREVIOUS_DATABASE).await?;
        if database_exists(&mut conn, DATABASE).await? {
            rename_database(&mut conn, DATABASE, PREVIOUS_DATABASE).await?;
        }
        if let Err(e) = rename_database(&mut conn, RESTORE_DATABASE, DATABASE).await {
            if database_exists(&mut conn, PREVIOUS_DATABASE).await? {
                rename_database(&mut conn, PREVIOUS_DATABASE, DATABASE).await?;
            }
            return Err(e);
        }
        Ok(())
    }

    /// Undoes [`Self::swap_in`] however far it got: the previous database
    /// becomes the live one again and the restored one is dropped.
    pub async fn undo_swap(&self) -> Result<()> {
        let mut conn = PgConnection::connect(&self.url("postgres")).await?;
        if database_exists(&mut conn, PREVIOUS_DATABASE).await? {
            drop_database(&mut conn, DATABASE).await?;
            rename_database(&mut conn, PREVIOUS_DATABASE, DATABASE).await?;
        }
        drop_database(&mut conn, RESTORE_DATABASE).await
    }

    /// Drops the database [`Self::swap_in`] kept, once the restore is
    /// committed, and an unfinished import.
    pub async fn drop_previous(&self) -> Result<()> {
        let mut conn = PgConnection::connect(&self.url("postgres")).await?;
        anyhow::ensure!(
            database_exists(&mut conn, DATABASE).await?,
            "the live database is missing"
        );
        drop_database(&mut conn, PREVIOUS_DATABASE).await?;
        drop_database(&mut conn, RESTORE_DATABASE).await
    }
}

/// Where a backup is imported before it replaces the live database.
pub const RESTORE_DATABASE: &str = "rookla_restore";
/// The live database while a restore finishes.
pub const PREVIOUS_DATABASE: &str = "rookla_before_restore";

async fn database_exists(conn: &mut PgConnection, name: &str) -> Result<bool> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_database WHERE datname = $1)")
            .bind(name)
            .fetch_one(conn)
            .await?,
    )
}

// The names are the constants above, never user input.
async fn drop_database(conn: &mut PgConnection, name: &str) -> Result<()> {
    sqlx::query(AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS {name} WITH (FORCE)"
    )))
    .execute(conn)
    .await?;
    Ok(())
}

async fn rename_database(conn: &mut PgConnection, from: &str, to: &str) -> Result<()> {
    sqlx::query(AssertSqlSafe(format!(
        "ALTER DATABASE {from} RENAME TO {to}"
    )))
    .execute(conn)
    .await
    .with_context(|| format!("renaming database {from} to {to}"))?;
    Ok(())
}

/// The last `n` lines of a text file.
pub fn tail_file(path: &Path, n: usize) -> Vec<String> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<String> = text.lines().rev().take(n).map(str::to_owned).collect();
    lines.into_iter().rev().collect()
}
