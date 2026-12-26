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

/// Makes a backup while the database runs. Returns the archive's path. One
/// at a time: it also removes what an interrupted one left behind.
pub async fn create(
    layout: &Layout,
    pg: &Postgres,
    settings: &Settings,
    automatic: bool,
    logs: &Logs,
) -> Result<PathBuf> {
    let dir = layout.backups();
    crate::fsutil::private_dir(&dir)?;
    remove_unfinished(&dir);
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
    let dumped = match crate::fsutil::create_private(&dump) {
        Ok(_) => pg.dump(&dump, logs).await,
        Err(e) => Err(e.into()),
    };
    if let Err(e) = dumped {
        let _ = std::fs::remove_file(&dump);
        return Err(e);
    }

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
        let file = crate::fsutil::create_private(&partial2)?;
        let mut tar = tar::Builder::new(std::io::BufWriter::new(file));
        tar.follow_symlinks(false);
        append_bytes(
            &mut tar,
            "manifest.json",
            &serde_json::to_vec_pretty(&manifest)?,
        )?;
        append_bytes(&mut tar, "settings.json", &settings_json)?;
        tar.append_path_with_name(&dump2, "database.dump")?;
        append_live_dir(&mut tar, Path::new("server"), &server_data)?;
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
    crate::fsutil::rename(&partial, &target)?;
    logs.push("host", format!("backup written: {}", target.display()));
    Ok(target)
}

/// Dumps and archives of a backup that didn't finish.
fn remove_unfinished(dir: &Path) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let dump = name.strip_prefix('.').and_then(|n| n.strip_suffix(".dump"));
        let is_dump = dump.is_some_and(|d| d.chars().all(|c| c.is_ascii_digit() || c == '-'));
        let is_archive = name.starts_with(&format!(".{PREFIX}")) && name.ends_with(".partial");
        if is_dump || is_archive {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Adds a folder the server is working in: files that vanish meanwhile and
/// unfinished uploads (`.part`) are left out, and each file takes up exactly
/// the size in its header, also if it changes while being read.
fn append_live_dir<W: std::io::Write>(
    tar: &mut tar::Builder<W>,
    name: &Path,
    dir: &Path,
) -> Result<()> {
    use std::io::Read;
    // Vanished, or (Windows) being deleted right now.
    let gone = |path: &Path| !path.try_exists().unwrap_or(false);
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) if gone(dir) => return Ok(()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", dir.display())),
    };
    tar.append_dir(name, dir)?;
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let name = name.join(entry.file_name());
        let kind = match entry.file_type() {
            Ok(kind) => kind,
            Err(_) if gone(&path) => continue,
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        if kind.is_dir() {
            append_live_dir(tar, &name, &path)?;
        } else if kind.is_file() && path.extension().is_none_or(|e| e != "part") {
            let opened = std::fs::File::open(&path).and_then(|f| Ok((f.metadata()?, f)));
            let (meta, file) = match opened {
                Ok(opened) => opened,
                Err(_) if gone(&path) => continue,
                Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
            };
            let mut header = tar::Header::new_gnu();
            header.set_metadata(&meta);
            let exact = file.chain(std::io::repeat(0)).take(meta.len());
            tar.append_data(&mut header, &name, exact)
                .with_context(|| format!("saving {}", path.display()))?;
        }
    }
    Ok(())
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

/// Marks a restore between swapping in the first part and committing.
const RESTORE_JOURNAL: &str = ".restore-journal";
/// The server files while a restore finishes.
const SERVER_BEFORE_RESTORE: &str = ".server-before-restore";
/// The settings while a restore finishes.
const SETTINGS_BEFORE_RESTORE: &str = ".settings-before-restore.json";

/// Finishes or undoes a restore that a crash interrupted. Runs on every
/// start once the database is up, before anything uses the data: with the
/// journal still there the previous database, server files and settings
/// come back; otherwise only leftovers of a finished restore are removed.
pub async fn recover(layout: &Layout, pg: &Postgres, logs: &Logs) -> Result<()> {
    if layout.root.join(RESTORE_JOURNAL).exists() {
        logs.push(
            "host",
            "a restore was interrupted, putting the previous data back",
        );
        roll_back(layout, pg)
            .await
            .context("undoing the interrupted restore")?;
        logs.push("host", "previous data put back");
    } else {
        clean_up(layout, pg, logs).await;
    }
    Ok(())
}

/// Puts back the database, server files and settings a restore replaced
/// (each step is skipped if it hadn't happened), then drops the journal.
async fn roll_back(layout: &Layout, pg: &Postgres) -> Result<()> {
    pg.undo_swap().await?;
    roll_back_files(layout)?;
    remove_fresh(layout)?;
    let _ = std::fs::remove_file(layout.root.join(RESTORE_JOURNAL));
    Ok(())
}

fn roll_back_files(layout: &Layout) -> Result<()> {
    let old = layout.root.join(SERVER_BEFORE_RESTORE);
    let server_data = layout.server_data();
    if old.exists() {
        // The server files moved aside: what is in their place (if
        // anything) came from the backup.
        if server_data.exists() {
            std::fs::remove_dir_all(&server_data).context("removing the restored server files")?;
        }
        crate::fsutil::rename(&old, &server_data).context("putting the server files back")?;
    }
    let settings_before = layout.root.join(SETTINGS_BEFORE_RESTORE);
    if settings_before.exists() {
        crate::fsutil::rename(&settings_before, layout.settings())
            .context("putting the settings back")?;
    }
    Ok(())
}

/// What the journal records about the installation before the restore.
#[derive(Debug, PartialEq, Eq)]
struct Before {
    server_files: bool,
    settings: bool,
}

impl Before {
    fn journal(&self) -> String {
        let flag = |b: bool| if b { "yes" } else { "no" };
        format!(
            "restore\nserver_files={}\nsettings={}\n",
            flag(self.server_files),
            flag(self.settings)
        )
    }

    /// A journal without these lines (written by an older version) counts
    /// as both having been there, which leaves them as they are.
    fn parse(journal: &str) -> Self {
        let absent = |key: &str| journal.lines().any(|l| l == format!("{key}=no"));
        Self {
            server_files: !absent("server_files"),
            settings: !absent("settings"),
        }
    }
}

/// After undoing the swap of a restore into an installation that had no
/// server files or settings yet (the first one): what is there now came
/// from the backup and goes, so the empty database isn't run under the
/// restored server's identity.
fn remove_fresh(layout: &Layout) -> Result<()> {
    let journal = std::fs::read_to_string(layout.root.join(RESTORE_JOURNAL)).unwrap_or_default();
    let before = Before::parse(&journal);
    let server_data = layout.server_data();
    if !before.server_files && server_data.exists() {
        std::fs::remove_dir_all(&server_data).context("removing the restored server files")?;
    }
    if !before.settings && layout.settings().exists() {
        std::fs::remove_file(layout.settings()).context("removing the restored settings")?;
    }
    Ok(())
}

/// Removes what a finished restore kept for undoing it.
async fn clean_up(layout: &Layout, pg: &Postgres, logs: &Logs) {
    if let Err(e) = pg.drop_previous().await {
        logs.push(
            "host",
            format!("restore: dropping the previous database failed: {e:#}"),
        );
    }
    let _ = std::fs::remove_dir_all(layout.root.join(SERVER_BEFORE_RESTORE));
    let _ = std::fs::remove_file(layout.root.join(SETTINGS_BEFORE_RESTORE));
}

/// Removes a file or folder an earlier restore left behind. Restoring on top
/// of it could later put that old data back, so a failure ends the restore
/// before anything changes.
fn remove_leftover(path: &Path) -> Result<()> {
    let removed = if path.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    match removed {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).with_context(|| format!("removing {} of an earlier restore", path.display()))
        }
        _ => Ok(()),
    }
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
    remove_leftover(&staging)?;
    crate::fsutil::private_dir(&staging)?;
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
    // From here on the journal marks the swap: until it is removed (the
    // commit point), a crash makes the next start put the previous data
    // back instead of running on half-swapped or empty data.
    let old = layout.root.join(SERVER_BEFORE_RESTORE);
    remove_leftover(&old)?;
    let settings_before = layout.root.join(SETTINGS_BEFORE_RESTORE);
    remove_leftover(&settings_before)?;
    let before = Before {
        server_files: layout.server_data().exists(),
        settings: layout.settings().exists(),
    };
    if before.settings {
        std::fs::copy(layout.settings(), &settings_before)
            .context("keeping the current settings")?;
    }
    crate::fsutil::write_private(
        &layout.root.join(RESTORE_JOURNAL),
        before.journal().as_bytes(),
    )?;
    let swapped = async {
        pg.swap_in().await?;
        let server_data = layout.server_data();
        if server_data.exists() {
            crate::fsutil::rename(&server_data, &old)?;
        }
        crate::fsutil::rename(&restored, &server_data)?;
        settings.save(&layout.settings())
    }
    .await;
    if let Err(e) = swapped {
        if let Err(back) = roll_back(layout, pg).await {
            logs.push(
                "host",
                format!("restore: putting the previous data back failed: {back:#}"),
            );
        }
        return Err(e.context("replacing the database and server files"));
    }
    std::fs::remove_file(layout.root.join(RESTORE_JOURNAL)).context("finishing the restore")?;
    clean_up(layout, pg, logs).await;
    logs.push("host", "backup restored");
    Ok(settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(name: &str) -> Layout {
        let root = std::env::temp_dir().join(format!("rookla-host-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Layout::new(root)
    }

    fn read(path: PathBuf) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn archives_a_folder_in_use() {
        let l = layout("live");
        let data = l.server_data();
        std::fs::create_dir_all(data.join("attachments")).unwrap();
        std::fs::write(data.join(KEY_FILE), "key").unwrap();
        std::fs::write(data.join("attachments").join("1"), "file").unwrap();
        std::fs::write(data.join("attachments").join("2.7-1.part"), "half").unwrap();
        let mut tar = tar::Builder::new(Vec::new());
        append_live_dir(&mut tar, Path::new("server"), &data).unwrap();
        // One that vanished between listing and reading.
        append_live_dir(&mut tar, Path::new("gone"), &data.join("gone")).unwrap();
        let archive = tar.into_inner().unwrap();
        let out = l.root.join("out");
        tar::Archive::new(archive.as_slice()).unpack(&out).unwrap();
        assert_eq!(read(out.join("server").join(KEY_FILE)), "key");
        let files = out.join("server").join("attachments");
        assert_eq!(read(files.join("1")), "file");
        assert_eq!(std::fs::read_dir(files).unwrap().count(), 1);
        assert!(!out.join("gone").exists());
    }

    #[test]
    fn removes_only_unfinished_backups() {
        let l = layout("unfinished");
        let dir = l.backups();
        std::fs::create_dir_all(&dir).unwrap();
        let keep = [
            "rookla-backup-20260101-000000.tar",
            "my.dump",
            ".notes.dump",
        ];
        let gone = [
            ".20260101-000000.dump",
            ".rookla-backup-20260101-000000.tar.partial",
        ];
        for name in keep.iter().chain(&gone) {
            std::fs::write(dir.join(name), "x").unwrap();
        }
        remove_unfinished(&dir);
        assert!(keep.iter().all(|n| dir.join(n).exists()));
        assert!(gone.iter().all(|n| !dir.join(n).exists()));
    }

    #[test]
    fn leftovers_are_gone_or_end_the_restore() {
        let l = layout("leftover");
        let old = l.root.join(SERVER_BEFORE_RESTORE);
        remove_leftover(&old).unwrap();
        std::fs::create_dir_all(old.join("uploads")).unwrap();
        std::fs::write(old.join(KEY_FILE), "older").unwrap();
        // Windows doesn't delete a file that is open like this.
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let open = std::fs::OpenOptions::new()
                .read(true)
                .share_mode(1)
                .open(old.join(KEY_FILE))
                .unwrap();
            assert!(remove_leftover(&old).is_err());
            drop(open);
        }
        remove_leftover(&old).unwrap();
        assert!(!old.exists());
    }

    #[test]
    fn rolls_back_files_after_a_crash_mid_swap() {
        // Crashed after the restored files moved in, before the settings.
        let l = layout("swapped");
        std::fs::create_dir_all(l.root.join(SERVER_BEFORE_RESTORE)).unwrap();
        std::fs::write(l.root.join(SERVER_BEFORE_RESTORE).join(KEY_FILE), "old").unwrap();
        std::fs::create_dir_all(l.server_data()).unwrap();
        std::fs::write(l.server_data().join(KEY_FILE), "restored").unwrap();
        std::fs::write(l.settings(), "restored").unwrap();
        std::fs::write(l.root.join(SETTINGS_BEFORE_RESTORE), "old").unwrap();
        roll_back_files(&l).unwrap();
        assert_eq!(read(l.server_data().join(KEY_FILE)), "old");
        assert_eq!(read(l.settings()), "old");
        assert!(!l.root.join(SERVER_BEFORE_RESTORE).exists());
        assert!(!l.root.join(SETTINGS_BEFORE_RESTORE).exists());

        // Crashed between moving the old files aside and moving the
        // restored ones in.
        let l = layout("aside");
        std::fs::create_dir_all(l.root.join(SERVER_BEFORE_RESTORE)).unwrap();
        std::fs::write(l.root.join(SERVER_BEFORE_RESTORE).join(KEY_FILE), "old").unwrap();
        roll_back_files(&l).unwrap();
        assert_eq!(read(l.server_data().join(KEY_FILE)), "old");

        // Crashed before any file moved: nothing changes.
        let l = layout("untouched");
        std::fs::create_dir_all(l.server_data()).unwrap();
        std::fs::write(l.server_data().join(KEY_FILE), "old").unwrap();
        std::fs::write(l.settings(), "old").unwrap();
        roll_back_files(&l).unwrap();
        assert_eq!(read(l.server_data().join(KEY_FILE)), "old");
        assert_eq!(read(l.settings()), "old");
    }

    #[test]
    fn rolls_back_the_first_restore_to_nothing() {
        // Crashed after the settings were saved: the files came from the
        // backup and must not stay with the empty database put back.
        let l = layout("first");
        let before = Before {
            server_files: false,
            settings: false,
        };
        std::fs::write(l.root.join(RESTORE_JOURNAL), before.journal()).unwrap();
        std::fs::create_dir_all(l.server_data()).unwrap();
        std::fs::write(l.server_data().join(KEY_FILE), "restored").unwrap();
        std::fs::write(l.settings(), "restored").unwrap();
        roll_back_files(&l).unwrap();
        remove_fresh(&l).unwrap();
        assert!(!l.server_data().exists());
        assert!(!l.settings().exists());

        // A journal of an older version leaves the files alone.
        assert_eq!(
            Before::parse("restore\n"),
            Before {
                server_files: true,
                settings: true
            }
        );
        let both = Before {
            server_files: true,
            settings: false,
        };
        assert_eq!(Before::parse(&both.journal()), both);
    }
}
