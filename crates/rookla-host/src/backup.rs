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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u32,
    pub server_name: String,
    /// RFC 3339.
    pub created_at: String,
    pub app_version: String,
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
    let dump = dir.join(format!(".{stamp}.dump"));
    logs.push("host", format!("backup: dumping the database to {name}"));
    pg.dump(&dump, logs).await?;

    let manifest = Manifest {
        format: 1,
        server_name: settings.server_name(),
        created_at: now
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default(),
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
    };
    let settings_json = serde_json::to_vec_pretty(settings)?;
    let server_data = layout.server_data();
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
        if server_data.exists() {
            tar.append_dir_all("server", &server_data)?;
        }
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

/// Restores an archive. The database must run and the server must be
/// stopped. Returns the restored settings; the database password of the
/// current installation is kept, since it belongs to this cluster.
pub async fn restore(
    layout: &Layout,
    pg: &Postgres,
    current: &Settings,
    archive: &Path,
    logs: &Logs,
) -> Result<Settings> {
    let manifest = manifest(archive)?;
    anyhow::ensure!(
        manifest.format == 1,
        "unsupported backup format {}",
        manifest.format
    );
    let staging = layout.root.join(".restore");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;
    let archive = archive.to_owned();
    let staging2 = staging.clone();
    tokio::task::spawn_blocking(move || -> Result<()> {
        let file = std::fs::File::open(&archive)?;
        let mut tar = tar::Archive::new(file);
        // `unpack` refuses paths outside the target directory.
        tar.unpack(&staging2)?;
        Ok(())
    })
    .await
    .context("restore task")??;

    let mut settings: Settings =
        serde_json::from_slice(&std::fs::read(staging.join("settings.json"))?)
            .context("settings in the backup")?;
    settings.secrets.db_password = current.secrets.db_password.clone();
    settings.ports.postgres = current.ports.postgres;

    logs.push(
        "host",
        format!("restoring the backup of {}", manifest.created_at),
    );
    pg.restore(&staging.join("database.dump"), logs).await?;

    let server_data = layout.server_data();
    let old = layout.root.join(".server-before-restore");
    let _ = std::fs::remove_dir_all(&old);
    if server_data.exists() {
        std::fs::rename(&server_data, &old)?;
    }
    let restored = staging.join("server");
    if restored.exists() {
        std::fs::rename(&restored, &server_data)?;
    } else {
        std::fs::create_dir_all(&server_data)?;
    }
    let _ = std::fs::remove_dir_all(&old);
    let _ = std::fs::remove_dir_all(&staging);
    settings.save(&layout.settings())?;
    logs.push("host", "backup restored");
    Ok(settings)
}
