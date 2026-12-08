//! One-file backups: a tar archive with the database dump, the server's
//! data directory (signing keys, uploads) and the settings.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::logs::Logs;
use crate::paths::Layout;
use crate::postgres::Postgres;
use crate::settings::Settings;

const PREFIX: &str = "rookla-backup-";
const AUTO_SUFFIX: &str = "-auto";
/// The server's signing key inside its data directory (`keys.rs`).
const KEY_FILE: &str = "signing.key";
/// Format 2 adds the signing key fingerprint.
const FORMAT: u32 = 2;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u32,
    pub server_name: String,
    /// RFC 3339.
    pub created_at: String,
    pub app_version: String,
    /// SHA-256 of the server's signing key file (hex): restore checks that
    /// the archive brings back the same server identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signing_key: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BackupInfo {
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
    /// Unix seconds.
    pub created: i64,
    pub automatic: bool,
}

/// Makes a backup while the database runs. Returns the archive's path.
pub async fn create(
    layout: &Layout,
    pg: &Postgres,
    settings: &Settings,
    automatic: bool,
    logs: &Logs,
) -> Result<PathBuf> {
    let dir = layout.backups();
    std::fs::create_dir_all(&dir)?;
    let now = time::OffsetDateTime::now_utc();
    let stamp = format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        now.year(),
        now.month() as u8,
        now.day(),
        now.hour(),
        now.minute(),
        now.second()
    );
    let name = format!(
        "{PREFIX}{stamp}{}.tar",
        if automatic { AUTO_SUFFIX } else { "" }
    );
    let target = dir.join(&name);
    let server_data = layout.server_data();
    // Without the key a restore would come back as a different server.
    let signing_key = key_fingerprint(&server_data.join(KEY_FILE))
        .context("the server has no signing key yet (start it once first)")?;
    let dump = dir.join(format!(".{stamp}.dump"));
    logs.push("host", format!("backup: dumping the database to {name}"));
    pg.dump(&dump, logs).await?;

    let manifest = Manifest {
        format: FORMAT,
        server_name: settings.server_name(),
        created_at: now
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default(),
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        signing_key: Some(signing_key),
    };
    let settings_json = serde_json::to_vec_pretty(settings)?;
    let partial = dir.join(format!(".{name}.partial"));
    let partial2 = partial.clone();
    let dump2 = dump.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<()> {
        let file = std::fs::File::create(&partial2)?;
        let mut tar = tar::Builder::new(std::io::BufWriter::new(file));
        tar.follow_symlinks(false);
        append_bytes(
            &mut tar,
            "manifest.json",
            &serde_json::to_vec_pretty(&manifest)?,
        )?;
        append_bytes(&mut tar, "settings.json", &settings_json)?;
        tar.append_path_with_name(&dump2, "database.dump")?;
        tar.append_dir_all("server", &server_data)?;
        tar.into_inner()?
            .into_inner()
            .map_err(|e| e.into_error())?
            .sync_all()?;
        Ok(())
    })
    .await
    .context("backup task")?;
    let _ = std::fs::remove_file(&dump);
    if let Err(e) = result {
        let _ = std::fs::remove_file(&partial);
        return Err(e);
    }
    std::fs::rename(&partial, &target)?;
    logs.push("host", format!("backup written: {}", target.display()));
    Ok(target)
}

fn append_bytes<W: std::io::Write>(
    tar: &mut tar::Builder<W>,
    name: &str,
    data: &[u8],
) -> Result<()> {
    let mut header = tar::Header::new_gnu();
    header.set_size(data.len() as u64);
    header.set_mode(0o600);
    header.set_mtime(time::OffsetDateTime::now_utc().unix_timestamp().max(0) as u64);
    header.set_cksum();
    tar.append_data(&mut header, name, data)?;
    Ok(())
}

/// Backups in the backup folder, newest first.
pub fn list(layout: &Layout) -> Vec<BackupInfo> {
    let Ok(entries) = std::fs::read_dir(layout.backups()) else {
        return Vec::new();
    };
    let mut out: Vec<BackupInfo> = entries
        .filter_map(Result::ok)
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.starts_with(PREFIX) || !name.ends_with(".tar") {
                return None;
            }
            let meta = e.metadata().ok()?;
            let created = meta
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_secs() as i64;
            Some(BackupInfo {
                automatic: name.ends_with(&format!("{AUTO_SUFFIX}.tar")),
                path: e.path(),
                size: meta.len(),
                created,
                name,
            })
        })
        .collect();
    out.sort_by(|a, b| b.name.cmp(&a.name));
    out
}

/// Deletes automatic backups beyond the newest `keep`.
pub fn prune(layout: &Layout, keep: u32) {
    for old in list(layout)
        .into_iter()
        .filter(|b| b.automatic)
        .skip(keep.max(1) as usize)
    {
        let _ = std::fs::remove_file(old.path);
    }
}

/// Reads the manifest of an archive (to show before restoring).
pub fn manifest(archive: &Path) -> Result<Manifest> {
    let file =
        std::fs::File::open(archive).with_context(|| format!("opening {}", archive.display()))?;
    let mut tar = tar::Archive::new(file);
    for entry in tar.entries()? {
        let mut entry = entry?;
        if entry.path()?.as_os_str() == "manifest.json" {
            let mut buf = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut buf)?;
            return Ok(serde_json::from_slice(&buf)?);
        }
    }
    anyhow::bail!("not a Rookla backup (no manifest)")
}

/// SHA-256 (hex) of a signing key file.
fn key_fingerprint(path: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    let key = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let digest = Sha256::digest(key.trim_ascii());
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

/// Restores an archive. The database must run and the server must be
/// stopped. Returns the restored settings; the database password of the
/// current installation is kept, since it belongs to this cluster.
///
/// Nothing of the current installation changes until the archive is
/// unpacked, its signing key checked and its dump imported into a side
/// database. Then the databases and the server files are swapped; a failure
/// after that puts the previous ones back.
pub async fn restore(
    layout: &Layout,
    pg: &Postgres,
    current: &Settings,
    archive: &Path,
    logs: &Logs,
) -> Result<Settings> {
    let manifest = manifest(archive)?;
    anyhow::ensure!(
        (1..=FORMAT).contains(&manifest.format),
        "unsupported backup format {}",
        manifest.format
    );
    let staging = layout.root.join(".restore");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;
    let result = restore_staged(layout, pg, current, archive, &manifest, &staging, logs).await;
    let _ = std::fs::remove_dir_all(&staging);
    result
}

async fn restore_staged(
    layout: &Layout,
    pg: &Postgres,
    current: &Settings,
    archive: &Path,
    manifest: &Manifest,
    staging: &Path,
    logs: &Logs,
) -> Result<Settings> {
    let archive = archive.to_owned();
    let staging2 = staging.to_owned();
    tokio::task::spawn_blocking(move || -> Result<()> {
        let file = std::fs::File::open(&archive)?;
        let mut tar = tar::Archive::new(file);
        // `unpack` refuses paths outside the target directory.
        tar.unpack(&staging2)?;
        Ok(())
    })
    .await
    .context("restore task")??;

    let restored = staging.join("server");
    let fingerprint = key_fingerprint(&restored.join(KEY_FILE))
        .context("the backup has no server signing key")?;
    if let Some(expected) = &manifest.signing_key {
        anyhow::ensure!(
            *expected == fingerprint,
            "the signing key in the backup doesn't match its manifest"
        );
    }
    let mut settings: Settings =
        serde_json::from_slice(&std::fs::read(staging.join("settings.json"))?)
            .context("settings in the backup")?;
    settings.secrets.db_password = current.secrets.db_password.clone();
    settings.ports.postgres = current.ports.postgres;

    logs.push(
        "host",
        format!("restoring the backup of {}", manifest.created_at),
    );
    pg.restore_side(&staging.join("database.dump"), logs)
        .await
        .context("importing the database dump")?;
    pg.swap_in().await?;

    let server_data = layout.server_data();
    let old = layout.root.join(".server-before-restore");
    let swapped = (|| -> Result<()> {
        let _ = std::fs::remove_dir_all(&old);
        if server_data.exists() {
            std::fs::rename(&server_data, &old)?;
        }
        if let Err(e) = std::fs::rename(&restored, &server_data) {
            if old.exists() {
                std::fs::rename(&old, &server_data)?;
            }
            return Err(e.into());
        }
        if let Err(e) = settings.save(&layout.settings()) {
            std::fs::rename(&server_data, &restored)?;
            if old.exists() {
                std::fs::rename(&old, &server_data)?;
            }
            return Err(e);
        }
        Ok(())
    })();
    if let Err(e) = swapped {
        if let Err(back) = pg.swap_back().await {
            logs.push(
                "host",
                format!("restore: putting the previous database back failed: {back:#}"),
            );
        }
        return Err(e.context("replacing the server files"));
    }

    if let Err(e) = pg.drop_previous().await {
        logs.push(
            "host",
            format!("restore: dropping the previous database failed: {e:#}"),
        );
    }
    let _ = std::fs::remove_dir_all(&old);
    logs.push("host", "backup restored");
    Ok(settings)
}
