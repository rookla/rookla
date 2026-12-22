//! Headless use of the server app's engine (and a way to test it):
//!
//! ```text
//! rookla-host --data <dir> --bin <dir> setup lan <host> --admin <name> [options]
//! rookla-host --data <dir> --bin <dir> setup internet <domain> --admin <name> [--email <e>] [--staging] [options]
//! rookla-host --data <dir> --bin <dir> run [--admin-password <pw>]
//! rookla-host --data <dir> --bin <dir> backup
//! rookla-host --data <dir> --bin <dir> reset-password <username> [--disable-2fa]
//! rookla-host --data <dir> --bin <dir> restore <backup.tar>
//! rookla-host --data <dir> --bin <dir> upnp-probe [--gateway <ip>]
//! ```
//!
//! Options for `setup` (what isn't given stays as it was):
//! `--https-port <n>`, `--voice`, `--no-voice`, `--upnp`, `--no-upnp`,
//! `--registration open|invite|closed`, `--federation open|allowlist|closed`,
//! `--federation-allow <names>`, `--federation-block <names>` (comma-separated).
//! `--bin` is the sidecar directory
//! (`postgres/`, `livekit/`, `rookla-server`, `web/`).

use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use rookla_host::settings::{parse_server_list, FederationMode, Mode, Registration, Settings};
use rookla_host::{Binaries, Host, Layout};

const USAGE: &str = "usage: rookla-host --data <dir> --bin <dir> (setup lan <host> | setup internet <domain>) --admin <name> [--email <e>] [--staging] [--https-port <n>] [--voice | --no-voice] [--upnp | --no-upnp] [--registration open|invite|closed] [--federation open|allowlist|closed] [--federation-allow <names>] [--federation-block <names>]
       rookla-host --data <dir> --bin <dir> run [--admin-password <pw>]
       rookla-host --data <dir> --bin <dir> backup
       rookla-host --data <dir> --bin <dir> reset-password <username> [--disable-2fa]
       rookla-host --data <dir> --bin <dir> restore <backup.tar>
       rookla-host --data <dir> --bin <dir> upnp-probe [--gateway <ip>]";

#[tokio::main]
async fn main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut take = |flag: &str| -> Option<String> {
        let i = args.iter().position(|a| a == flag)?;
        args.remove(i);
        (i < args.len()).then(|| args.remove(i))
    };
    let data = take("--data").map(PathBuf::from).context(USAGE)?;
    let bin = take("--bin").map(PathBuf::from).context(USAGE)?;
    let admin = take("--admin");
    let email = take("--email");
    let https_port = take("--https-port");
    let registration = take("--registration");
    let federation = take("--federation");
    let federation_allow = take("--federation-allow");
    let federation_block = take("--federation-block");
    let password = take("--admin-password");
    let gateway = take("--gateway");
    let flag = |args: &mut Vec<String>, f: &str| -> bool {
        match args.iter().position(|a| a == f) {
            Some(i) => {
                args.remove(i);
                true
            }
            None => false,
        }
    };
    let staging = flag(&mut args, "--staging");
    let voice = flag(&mut args, "--voice");
    let upnp = flag(&mut args, "--upnp");
    let no_voice = flag(&mut args, "--no-voice");
    let no_upnp = flag(&mut args, "--no-upnp");
    let disable_2fa = flag(&mut args, "--disable-2fa");

    let host = Host::new(Layout::new(&data), Binaries::in_dir(&bin));
    // Mirror the log buffer to the terminal.
    {
        let logs = host.logs().clone();
        tokio::spawn(async move {
            let mut next = 0;
            loop {
                for line in logs.since(next) {
                    println!("[{}] {}", line.source, line.text);
                    next = line.seq + 1;
                }
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        });
    }

    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["setup", kind, name] => {
            let mode = match *kind {
                "lan" => Mode::Lan {
                    host: (*name).to_owned(),
                },
                "internet" => Mode::Internet {
                    domain: (*name).to_owned(),
                    acme_email: email,
                    acme_staging: staging,
                },
                _ => bail!("{USAGE}"),
            };
            let admin = admin.context("--admin is required")?;
            let mut settings = match host.settings()? {
                // Keep generated secrets when set up again.
                Some(mut old) => {
                    old.mode = mode;
                    old.admin = admin;
                    old
                }
                None => Settings::new(mode, &admin)?,
            };
            if let Some(p) = https_port {
                settings.ports.https = p.parse().context("--https-port")?;
            }
            if let Some(r) = registration {
                settings.registration = match r.as_str() {
                    "open" => Registration::Open,
                    "invite" => Registration::Invite,
                    "closed" => Registration::Closed,
                    _ => bail!("--registration must be open, invite or closed"),
                };
            }
            if let Some(f) = federation {
                settings.federation.mode = match f.as_str() {
                    "open" => FederationMode::Open,
                    "allowlist" => FederationMode::Allowlist,
                    "closed" => FederationMode::Closed,
                    _ => bail!("--federation must be open, allowlist or closed"),
                };
            }
            if let Some(list) = federation_allow {
                settings.federation.allowlist = parse_server_list(&list)?;
            }
            if let Some(list) = federation_block {
                settings.federation.blocklist = parse_server_list(&list)?;
            }
            if voice || no_voice {
                settings.voice = !no_voice;
            }
            if upnp || no_upnp {
                settings.upnp = !no_upnp;
            }
            // Done once `run --admin-password` created the operator.
            settings.setup_done = settings.admin_ready();
            host.configure(settings).await?;
            println!("saved {}", host.layout().settings().display());
        }
        ["run"] => {
            host.start().await?;
            if let Some(pw) = password {
                host.ensure_admin(&pw).await?;
                if let Some(mut settings) = host.settings()? {
                    if !settings.setup_done {
                        settings.setup_done = true;
                        settings.save(&host.layout().settings())?;
                    }
                }
            } else if host.settings()?.is_some_and(|s| !s.admin_ready()) {
                println!("no operator account yet: run again with --admin-password");
            }
            let status = host.status().await;
            println!("running at {}", status.public_url.unwrap_or_default());
            if let Some(fp) = status.fingerprint {
                println!("certificate fingerprint (SHA-256): {fp}");
            }
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            for check in host.self_test().await? {
                println!(
                    "self-test {:?} {} {:?}",
                    check.level, check.code, check.params
                );
            }
            let _ = tokio::signal::ctrl_c().await;
            host.stop().await;
        }
        // Checks the way to the router step by step (creates a short test
        // port mapping and removes it again).
        ["upnp-probe"] => {
            let gateway = gateway
                .map(|g| g.parse())
                .transpose()
                .context("--gateway must be an IP address")?;
            for check in rookla_host::upnp::diagnose(gateway).await {
                println!("{:?} {} {:?}", check.level, check.code, check.params);
            }
        }
        // Account recovery: a password reset link (and optionally 2FA off),
        // e.g. for an operator who can't log in anymore. Like `backup`, it
        // starts the instance, so quit the server app first.
        ["reset-password", user] => {
            host.start().await?;
            let link = host.recover_account(user, disable_2fa).await;
            host.stop().await;
            println!("{}", link?);
        }
        ["backup"] => {
            host.start().await?;
            let file = host.backup_now().await;
            host.stop().await;
            println!("backup: {}", file?.display());
        }
        ["restore", file] => {
            host.restore(std::path::Path::new(file)).await?;
            host.stop().await;
        }
        _ => bail!("{USAGE}"),
    }
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    Ok(())
}
