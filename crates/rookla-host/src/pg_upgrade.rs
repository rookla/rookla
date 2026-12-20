//! Major version upgrades of the bundled PostgreSQL.
//!
//! A new major version can't open a cluster of an older one. When the app
//! starts with a newer bundled major than the cluster's, it downloads the
//! previous major's binaries (pinned with a SHA-256 sum in
//! `postgres/upgrade.json`, written by `fetch-sidecars.mjs`) and migrates
//! the cluster with `pg_upgrade` in copy mode:
//!
//! 1. a new cluster is created in `postgres-upgrading/`,
//! 2. `pg_upgrade` copies the data into it (the old cluster stays as is),
//! 3. `postgres/` is renamed to `postgres-<old major>/` and
//!    `postgres-upgrading/` to `postgres/`.
//!
//! Every step can be interrupted: an unfinished `postgres-upgrading/` is
//! thrown away and the upgrade starts again, a missing `postgres/` is
//! completed from the renamed directories. The old cluster and the
//! downloaded binaries are removed only once the new cluster has started
//! ([`remove_leftovers`]).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use anyhow::{Context, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::logs::Logs;
use crate::postgres::{Postgres, USER};
use crate::process::run;

/// The previous major version's binaries (`postgres/upgrade.json`).
#[derive(Debug, Clone, Deserialize)]
pub struct UpgradeSource {
    /// Full version, e.g. `17.12.0`.
    pub version: String,
    /// A `.tar.gz` with a top-level folder containing `bin/`.
    pub url: String,
    pub sha256: String,
}

impl UpgradeSource {
    pub fn major(&self) -> Option<u32> {
        parse_major(&self.version)
    }
}

/// The directory the cluster lives in while it's created.
fn upgrading_dir(data: &Path) -> PathBuf {
    sibling(data, "upgrading")
}

/// Where the old cluster is kept until the new one has started.
fn old_dir(data: &Path, major: u32) -> PathBuf {
    sibling(data, &major.to_string())
}

/// Downloads and extracted binaries.
fn work_dir(data: &Path) -> PathBuf {
    data.with_file_name("pg-upgrade")
}

fn sibling(data: &Path, suffix: &str) -> PathBuf {
    let name = data
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "postgres".into());
    data.with_file_name(format!("{name}-{suffix}"))
}

/// The major version in a version string: `18` for `18.7`, `18.7.0` or
/// `pg_ctl (PostgreSQL) 18.7`.
pub fn parse_major(text: &str) -> Option<u32> {
    let version = text.split_whitespace().last()?;
    let digits: String = version.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// The major version of the cluster in `data` (its `PG_VERSION` file).
pub fn cluster_major(data: &Path) -> Option<u32> {
    let text = std::fs::read_to_string(data.join("PG_VERSION")).ok()?;
    text.trim().parse().ok()
}

/// The major version of the bundled binaries.
pub async fn bundled_major(pg: &Postgres) -> Result<u32> {
    let out = pg
        .pg_from(&pg.bins.pg("pg_ctl"))
        .arg("--version")
        .output()
        .await
        .context("running pg_ctl --version")?;
    let text = String::from_utf8_lossy(&out.stdout);
    parse_major(text.trim()).with_context(|| format!("unexpected pg_ctl version {text:?}"))
}

/// The other `postgres-<major>` directories next to `data`.
fn old_dirs(data: &Path) -> Vec<(u32, PathBuf)> {
    let Some(parent) = data.parent() else {
        return Vec::new();
    };
    let prefix = format!(
        "{}-",
        data.file_name().unwrap_or_default().to_string_lossy()
    );
    let Ok(entries) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let major = name.strip_prefix(&prefix)?.parse().ok()?;
            Some((major, e.path()))
        })
        .collect()
}

/// Finishes or rolls back an upgrade that was interrupted between the two
/// renames (step 3), so that `data` holds a cluster again.
fn repair_renames(data: &Path, logs: &Logs) -> Result<()> {
    if data.exists() {
        return Ok(());
    }
    let upgrading = upgrading_dir(data);
    let olds = old_dirs(data);
    if olds.is_empty() {
        return Ok(());
    }
    if upgrading.join("PG_VERSION").exists() {
        logs.push("host", "finishing an interrupted database upgrade");
        crate::fsutil::rename(&upgrading, data).context("finishing the database upgrade")?;
    } else if let Some((_, newest)) = olds.iter().max_by_key(|(m, _)| *m) {
        logs.push("host", "rolling back an interrupted database upgrade");
        crate::fsutil::rename(newest, data).context("rolling back the database upgrade")?;
    }
    Ok(())
}

/// Upgrades the cluster if it was created by an older major version. Does
/// nothing for a new or current cluster.
pub async fn upgrade_if_needed(pg: &Postgres, logs: &Logs) -> Result<()> {
    repair_renames(&pg.data, logs)?;
    let Some(old) = cluster_major(&pg.data) else {
        return Ok(());
    };
    let new = bundled_major(pg).await?;
    if old == new {
        return Ok(());
    }
    anyhow::ensure!(
        old < new,
        "the database was created by PostgreSQL {old}, but this version of the app bundles \
         PostgreSQL {new}: install the newer version of the app again"
    );
    let source = read_source(pg)?;
    anyhow::ensure!(
        source.major() == Some(old),
        "the database was created by PostgreSQL {old}, but this version of the app can only \
         upgrade from PostgreSQL {}: install an app version in between first, or set up anew \
         and restore a backup",
        source.version
    );
    logs.push(
        "host",
        format!("upgrading the database from PostgreSQL {old} to {new}"),
    );
    let old_bin = fetch_binaries(&pg.data, &source, logs).await?;
    let result = upgrade(pg, &old_bin, old, logs).await;
    if result.is_err() {
        let _ = std::fs::remove_dir_all(upgrading_dir(&pg.data));
    }
    result?;
    logs.push(
        "host",
        format!("database upgraded to PostgreSQL {new}; the old copy is removed after the start"),
    );
    Ok(())
}

fn read_source(pg: &Postgres) -> Result<UpgradeSource> {
    let path = pg
        .bins
        .postgres_bin
        .parent()
        .context("postgres bin has no parent")?
        .join("upgrade.json");
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

/// Downloads, checks and extracts the previous binaries; returns their
/// `bin` directory. Reuses an earlier download.
async fn fetch_binaries(data: &Path, source: &UpgradeSource, logs: &Logs) -> Result<PathBuf> {
    let work = work_dir(data);
    let dest = work.join(&source.version);
    if let Some(bin) = find_bin(&dest) {
        return Ok(bin);
    }
    std::fs::create_dir_all(&work)?;
    logs.push(
        "host",
        format!("downloading PostgreSQL {} for the upgrade", source.version),
    );
    let bytes = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(600))
        .build()?
        .get(&source.url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .with_context(|| format!("downloading {}", source.url))?
        .bytes()
        .await
        .with_context(|| format!("downloading {}", source.url))?;
    let sum = hex(&Sha256::digest(&bytes));
    anyhow::ensure!(
        sum.eq_ignore_ascii_case(&source.sha256),
        "checksum mismatch for {}",
        source.url
    );
    let partial = work.join(format!("{}.partial", source.version));
    let _ = std::fs::remove_dir_all(&partial);
    std::fs::create_dir_all(&partial)?;
    extract(&bytes, &partial).context("extracting the PostgreSQL archive")?;
    let _ = std::fs::remove_dir_all(&dest);
    crate::fsutil::rename(&partial, &dest)?;
    find_bin(&dest).context("unexpected PostgreSQL archive layout")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn extract(gz: &[u8], dest: &Path) -> Result<()> {
    let mut tar_bytes = Vec::new();
    flate2::read::GzDecoder::new(gz).read_to_end(&mut tar_bytes)?;
    let mut archive = tar::Archive::new(tar_bytes.as_slice());
    archive.set_preserve_permissions(true);
    // `unpack` refuses paths outside `dest`.
    archive.unpack(dest)?;
    Ok(())
}

/// The `bin` directory with `pg_ctl` in an extracted archive (one
/// top-level folder).
fn find_bin(dir: &Path) -> Option<PathBuf> {
    let pg_ctl = |bin: &Path| {
        bin.join("pg_ctl")
            .with_extension(std::env::consts::EXE_EXTENSION)
            .exists()
    };
    if pg_ctl(&dir.join("bin")) {
        return Some(dir.join("bin"));
    }
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path().join("bin"))
        .find(|bin| pg_ctl(bin))
}

fn program(bin: &Path, name: &str) -> PathBuf {
    bin.join(name)
        .with_extension(std::env::consts::EXE_EXTENSION)
}

async fn upgrade(pg: &Postgres, old_bin: &Path, old: u32, logs: &Logs) -> Result<()> {
    let port = pg.port.to_string();
    // pg_upgrade needs a cleanly shut down cluster: one a crash left
    // running is started and stopped again with its own version.
    if pg.data.join("postmaster.pid").exists() {
        logs.push("host", "shutting the old database down cleanly first");
        let mut start = pg.pg_from(&program(old_bin, "pg_ctl"));
        start
            .args(["start", "-w", "-t", "120", "-D"])
            .arg(&pg.data)
            .arg("-o")
            .arg(format!("-p {port} -c listen_addresses=127.0.0.1"))
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let _ = start.status().await;
        let mut stop = pg.pg_from(&program(old_bin, "pg_ctl"));
        stop.args(["stop", "-m", "fast", "-w", "-D"])
            .arg(&pg.data)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let _ = stop.status().await;
    }

    // The new cluster must match the old one's data checksum setting
    // (PostgreSQL 18 enables checksums by default).
    let mut controldata = pg.pg_from(&program(old_bin, "pg_controldata"));
    controldata.arg("-D").arg(&pg.data);
    let out = controldata
        .output()
        .await
        .context("running pg_controldata")?;
    anyhow::ensure!(
        out.status.success(),
        "pg_controldata failed: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    let checksums = String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|l| l.strip_prefix("Data page checksum version:"))
        .map(|v| v.trim() != "0")
        .unwrap_or(false);

    let upgrading = upgrading_dir(&pg.data);
    let _ = std::fs::remove_dir_all(&upgrading);
    let extra: &[&str] = if checksums {
        &["--data-checksums"]
    } else {
        &["--no-data-checksums"]
    };
    pg.initdb_with(&upgrading, extra, logs).await?;

    // pg_upgrade writes its logs into the new cluster and needs a
    // writable working directory; with that, every path must be absolute.
    let work = work_dir(&pg.data);
    std::fs::create_dir_all(&work)?;
    let abs = |p: &Path| std::path::absolute(p).map(|p| crate::paths::simplify(&p));
    let mut cmd = pg.pg_from(&abs(&pg.bins.pg("pg_upgrade"))?);
    cmd.current_dir(&work)
        .arg("--old-bindir")
        .arg(abs(old_bin)?)
        .arg("--new-bindir")
        .arg(abs(&pg.bins.postgres_bin)?)
        .arg("--old-datadir")
        .arg(abs(&pg.data)?)
        .arg("--new-datadir")
        .arg(abs(&upgrading)?)
        .args(["--username", USER, "--old-port", &port, "--new-port", &port]);
    run("pg_upgrade", cmd, logs).await?;

    crate::fsutil::rename(&pg.data, old_dir(&pg.data, old))
        .context("moving the old database aside")?;
    crate::fsutil::rename(&upgrading, &pg.data).context("moving the upgraded database in place")?;
    Ok(())
}

/// Removes what an upgrade left behind (old cluster, downloaded binaries,
/// an unfinished new cluster). Call once the current cluster has started.
pub fn remove_leftovers(pg: &Postgres, logs: &Logs) {
    let Some(current) = cluster_major(&pg.data) else {
        return;
    };
    let mut removed = false;
    for (major, dir) in old_dirs(&pg.data) {
        if major < current && std::fs::remove_dir_all(&dir).is_ok() {
            removed = true;
        }
    }
    for dir in [upgrading_dir(&pg.data), work_dir(&pg.data)] {
        if dir.exists() && std::fs::remove_dir_all(&dir).is_ok() {
            removed = true;
        }
    }
    if removed {
        logs.push(
            "host",
            "removed the data of the previous PostgreSQL version",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_major_versions() {
        assert_eq!(parse_major("pg_ctl (PostgreSQL) 18.7"), Some(18));
        assert_eq!(parse_major("17.12.0"), Some(17));
        assert_eq!(parse_major("18"), Some(18));
        assert_eq!(parse_major("pg_ctl (PostgreSQL) 19beta1"), Some(19));
        assert_eq!(parse_major(""), None);
    }

    #[test]
    fn sibling_directories() {
        let data = Path::new("/srv/rookla/postgres");
        assert_eq!(
            upgrading_dir(data),
            PathBuf::from("/srv/rookla/postgres-upgrading")
        );
        assert_eq!(old_dir(data, 17), PathBuf::from("/srv/rookla/postgres-17"));
        assert_eq!(work_dir(data), PathBuf::from("/srv/rookla/pg-upgrade"));
    }

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rookla-pgup-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn cluster(dir: &Path, major: u32) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("PG_VERSION"), format!("{major}\n")).unwrap();
    }

    #[test]
    fn completes_interrupted_renames() {
        let root = temp_root("complete");
        let data = root.join("postgres");
        cluster(&root.join("postgres-17"), 17);
        cluster(&root.join("postgres-upgrading"), 18);
        repair_renames(&data, &Logs::default()).unwrap();
        assert_eq!(cluster_major(&data), Some(18));
        assert!(!root.join("postgres-upgrading").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn rolls_back_without_a_new_cluster() {
        let root = temp_root("rollback");
        let data = root.join("postgres");
        cluster(&root.join("postgres-17"), 17);
        repair_renames(&data, &Logs::default()).unwrap();
        assert_eq!(cluster_major(&data), Some(17));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn leaves_current_cluster_alone() {
        let root = temp_root("noop");
        let data = root.join("postgres");
        cluster(&data, 18);
        cluster(&root.join("postgres-upgrading"), 18);
        repair_renames(&data, &Logs::default()).unwrap();
        assert_eq!(cluster_major(&data), Some(18));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
