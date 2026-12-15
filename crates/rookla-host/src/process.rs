//! Child processes: started without a console window, output forwarded to
//! the log buffer, stopped with the host. Process ids are written to the
//! run directory so that leftovers of a crashed host can be cleaned up.

use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};

use anyhow::{Context, Result};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};

use crate::logs::{strip_ansi, Logs};

#[cfg(windows)]
static JOB: std::sync::OnceLock<Option<win32job::Job>> = std::sync::OnceLock::new();

/// Makes Windows end all child processes (including the database started
/// through `pg_ctl`) when this process ends, even if it crashes: the
/// process joins a job object that kills its members when its last handle
/// closes. Elsewhere leftovers are cleaned up through the pid files.
pub fn tie_children_to_this_process() {
    #[cfg(windows)]
    {
        let job = JOB.get_or_init(|| {
            let job = win32job::Job::create().ok()?;
            job.assign_current_process().ok()?;
            Some(job)
        });
        // Set every time: an update that failed to start may have untied us.
        if let Some(job) = job {
            let mut info = win32job::ExtendedLimitInfo::new();
            info.limit_kill_on_job_close();
            let _ = job.set_extended_limit_info(&info);
        }
    }
}

/// Undoes [`tie_children_to_this_process`] for processes started from now
/// on, so they outlive this one. Needed before handing over to an
/// installer: it is started from this process, joins the job, and would
/// otherwise be killed the moment this process exits for it. Call it only
/// after the host has stopped its children.
pub fn untie_children_from_this_process() {
    #[cfg(windows)]
    if let Some(Some(job)) = JOB.get() {
        let mut info = win32job::ExtendedLimitInfo::new();
        info.clear_limits();
        if let Err(err) = job.set_extended_limit_info(&info) {
            eprintln!("could not release the job object: {err}");
        }
    }
}

/// A command that runs hidden (no console window on Windows) with its
/// output piped.
pub fn command(program: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

fn forward(reader: impl AsyncRead + Unpin + Send + 'static, source: &'static str, logs: Logs) {
    tokio::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            logs.push(source, strip_ansi(&line));
        }
    });
}

/// Runs a command to completion; fails with its last output lines.
pub async fn run(source: &'static str, mut cmd: Command, logs: &Logs) -> Result<()> {
    let program = format!("{:?}", cmd.as_std().get_program());
    let output = cmd
        .output()
        .await
        .with_context(|| format!("starting {program}"))?;
    let mut text = String::new();
    for stream in [&output.stdout, &output.stderr] {
        for line in String::from_utf8_lossy(stream).lines() {
            logs.push(source, strip_ansi(line));
            text.push_str(line);
            text.push('\n');
        }
    }
    if !output.status.success() {
        let tail: Vec<&str> = text.lines().rev().take(8).collect();
        let tail: Vec<&str> = tail.into_iter().rev().collect();
        anyhow::bail!("{program} failed ({}): {}", output.status, tail.join(" / "));
    }
    Ok(())
}

/// A long-running child.
pub struct Managed {
    pub name: &'static str,
    child: Child,
    pid_file: PathBuf,
}

impl Managed {
    pub fn spawn(
        name: &'static str,
        mut cmd: Command,
        logs: &Logs,
        run_dir: &Path,
    ) -> Result<Self> {
        let program = format!("{:?}", cmd.as_std().get_program());
        let mut child = cmd.spawn().with_context(|| format!("starting {program}"))?;
        if let Some(out) = child.stdout.take() {
            forward(out, name, logs.clone());
        }
        if let Some(err) = child.stderr.take() {
            forward(err, name, logs.clone());
        }
        std::fs::create_dir_all(run_dir)?;
        let pid_file = run_dir.join(format!("{name}.pid"));
        if let Some(pid) = child.id() {
            std::fs::write(&pid_file, pid.to_string())?;
        }
        Ok(Self {
            name,
            child,
            pid_file,
        })
    }

    /// The exit status if the process has ended.
    pub fn exited(&mut self) -> Option<ExitStatus> {
        self.child.try_wait().ok().flatten()
    }

    pub async fn stop(mut self) {
        let _ = self.child.start_kill();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(10), self.child.wait()).await;
        let _ = std::fs::remove_file(&self.pid_file);
    }
}

/// Kills a leftover process from an earlier run whose id is in
/// `<run_dir>/<name>.pid`, if it still runs `exe_name`.
pub async fn kill_stale(run_dir: &Path, name: &str, exe_name: &str, logs: &Logs) {
    let pid_file = run_dir.join(format!("{name}.pid"));
    let Ok(pid) = std::fs::read_to_string(&pid_file) else {
        return;
    };
    let _ = std::fs::remove_file(&pid_file);
    let Ok(pid) = pid.trim().parse::<u32>() else {
        return;
    };
    if !runs(pid, exe_name).await {
        return;
    }
    logs.push("host", format!("stopping leftover {name} process {pid}"));
    #[cfg(windows)]
    let mut cmd = Command::new("taskkill");
    #[cfg(windows)]
    cmd.args(["/PID", &pid.to_string(), "/F"]);
    #[cfg(not(windows))]
    let mut cmd = Command::new("kill");
    #[cfg(not(windows))]
    cmd.arg(pid.to_string());
    let _ = run("host", hidden(cmd), logs).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
}

fn hidden(mut cmd: Command) -> Command {
    cmd.stdin(Stdio::null());
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Whether process `pid` exists and runs a program named `exe_name`.
async fn runs(pid: u32, exe_name: &str) -> bool {
    #[cfg(windows)]
    let output = {
        let mut cmd = Command::new("tasklist");
        cmd.args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"]);
        hidden(cmd).output().await
    };
    #[cfg(not(windows))]
    let output = {
        let mut cmd = Command::new("ps");
        cmd.args(["-p", &pid.to_string(), "-o", "comm="]);
        hidden(cmd).output().await
    };
    match output {
        Ok(out) => String::from_utf8_lossy(&out.stdout)
            .to_lowercase()
            .contains(&exe_name.to_lowercase()),
        Err(_) => false,
    }
}
