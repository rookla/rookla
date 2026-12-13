//! Where the host keeps its data and finds the bundled programs.

use std::path::{Path, PathBuf};

/// The host's data directory (`%LOCALAPPDATA%\Rookla Server` in the app).
#[derive(Debug, Clone)]
pub struct Layout {
    pub root: PathBuf,
}

impl Layout {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: simplify(&root.into()),
        }
    }
    /// `settings.json`: the configuration including generated secrets.
    pub fn settings(&self) -> PathBuf {
        self.root.join("settings.json")
    }
    /// The PostgreSQL cluster.
    pub fn pg_data(&self) -> PathBuf {
        self.root.join("postgres")
    }
    /// The cluster's password while no settings hold it yet (a first
    /// restore that didn't finish).
    pub fn pg_password(&self) -> PathBuf {
        self.root.join("postgres-password")
    }
    /// `ROOKLA_DATA_DIR` of the server: signing keys and uploads.
    pub fn server_data(&self) -> PathBuf {
        self.root.join("server")
    }
    pub fn livekit_config(&self) -> PathBuf {
        self.root.join("livekit.yaml")
    }
    pub fn backups(&self) -> PathBuf {
        self.root.join("backups")
    }
    pub fn logs(&self) -> PathBuf {
        self.root.join("logs")
    }
    /// Let's Encrypt account and certificates.
    pub fn acme_cache(&self) -> PathBuf {
        self.root.join("acme")
    }
    /// The self-signed certificate of LAN mode.
    pub fn tls_dir(&self) -> PathBuf {
        self.root.join("tls")
    }
    /// Process ids of running children, to clean up after a crash.
    pub fn run_dir(&self) -> PathBuf {
        self.root.join("run")
    }
}

/// The bundled programs.
#[derive(Debug, Clone)]
pub struct Binaries {
    /// Directory with `initdb`, `pg_ctl`, `pg_dump`, `pg_restore`, `psql`.
    pub postgres_bin: PathBuf,
    /// `rookla-server` executable.
    pub server: PathBuf,
    /// `livekit-server` executable; `None` disables voice.
    pub livekit: Option<PathBuf>,
    /// The built web client (`client/dist`).
    pub web: PathBuf,
}

impl Binaries {
    /// The layout `scripts/fetch-server-app-sidecars` produces:
    /// `postgres/bin/…`, `livekit/livekit-server`, `rookla-server`, `web/`.
    pub fn in_dir(dir: &Path) -> Self {
        let dir = &simplify(dir);
        let exe = |p: PathBuf| p.with_extension(std::env::consts::EXE_EXTENSION);
        let livekit = exe(dir.join("livekit").join("livekit-server"));
        Self {
            postgres_bin: dir.join("postgres").join("bin"),
            server: exe(dir.join("rookla-server")),
            livekit: livekit.exists().then_some(livekit),
            web: dir.join("web"),
        }
    }

    /// A program in the PostgreSQL `bin` directory.
    pub fn pg(&self, name: &str) -> PathBuf {
        self.postgres_bin
            .join(name)
            .with_extension(std::env::consts::EXE_EXTENSION)
    }

    /// Fails with a readable message if something is missing.
    pub fn check(&self) -> anyhow::Result<()> {
        for path in [self.pg("initdb"), self.pg("pg_ctl"), self.server.clone()] {
            anyhow::ensure!(path.exists(), "bundled program missing: {}", path.display());
        }
        anyhow::ensure!(
            self.web.join("index.html").exists(),
            "web client missing: {}",
            self.web.display()
        );
        Ok(())
    }
}

/// Turns Windows verbatim paths (`\\?\D:\...`, as some APIs return them)
/// into normal ones: PostgreSQL's tools can't handle them.
pub fn simplify(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with(r"UNC\") && rest.as_bytes().get(1) == Some(&b':') => {
            PathBuf::from(rest)
        }
        _ => path.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_verbatim_prefix() {
        assert_eq!(simplify(Path::new(r"\\?\D:\a\b")), PathBuf::from(r"D:\a\b"));
        assert_eq!(
            simplify(Path::new(r"\\?\UNC\srv\x")),
            PathBuf::from(r"\\?\UNC\srv\x")
        );
        assert_eq!(
            simplify(Path::new("/opt/rookla")),
            PathBuf::from("/opt/rookla")
        );
    }
}
