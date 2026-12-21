# Rookla Server app

The server app runs a complete Rookla server on an ordinary computer: a
small group installs it on one PC, clicks through a short wizard and has
its own server. It bundles everything: PostgreSQL, the Rookla server,
LiveKit for voice and video, and the web app. No Docker, no command line.

It is meant for Windows (an installer for Linux exists too). For a server
that is always on, a small rented server or a Raspberry Pi with the
one-command installer is the better choice: see the
[operator guide](OPERATOR_GUIDE.md).

## Before you start

- **The server is only online while the PC runs.** The app starts with
  Windows and keeps running in the tray when its window is closed. If the
  PC sleeps or is switched off, nobody can chat.
- **Reachable from the internet** needs:
  - a domain or a free DynDNS name that points at your internet
    connection (for example from your router's DynDNS feature or a DynDNS
    provider). User names look like `@alice:chat.example.org`; the domain
    can't be changed later without losing the accounts.
  - a router that forwards ports to this PC. The app does it with UPnP if
    the router allows it (FRITZ!Box: "Permit independent port sharing"
    for this device). It finds the router with a UPnP search and, when
    that gets no answer (Windows drops it on networks marked "public"),
    asks the default gateway directly; the router's address can also be
    entered under **Settings**, where **Check router** tests every step
    (router reachable, UPnP on, public address, port forwarding allowed).
    Otherwise forward them by hand:

    | Port | Protocol | For |
    |------|----------|-----|
    | 443  | TCP      | the web app, the API and voice signalling (HTTPS) |
    | 7881 | TCP      | voice and video (fallback) |
    | 7882 | UDP      | voice and video |

  - IPv6 (optional): the app opens the ports for this PC's stable IPv6
    address with UPnP too. Routers only accept that when the request comes
    from that address, so the app asks over IPv6. If the router doesn't
    do it, open the ports by hand for this PC's **interface ID** (the last
    four blocks of the address), which **Check router** shows. Windows
    uses a different interface ID per network prefix, so the one a
    FRITZ!Box suggests can be outdated; enter the one the app shows.
    "Open the firewall for delegated IPv6 prefixes" is not needed.
  - a public IPv4 address or IPv6. Some connections (often cable or mobile
    internet, "DS-Lite" or "CGNAT") can't be reached from outside over
    IPv4 at all; the app's self-test detects that. Then ask your provider
    for a public IPv4 address, or use a rented server instead. The project
    deliberately runs no relay service.
- **Only in the local network** needs nothing of that: others in the same
  network open `https://<this PC's address>` and accept a certificate
  warning once (the app shows the certificate's fingerprint to compare).
  This mode has no federation, and the desktop app can't connect to a
  self-signed certificate yet, so use a browser.

## Installing

Download `Rookla Server_<version>_x64-setup.exe` from the releases and run
it. The installer is not code-signed yet, so Windows SmartScreen warns
("Windows protected your PC"): click **More info → Run anyway**. The
installer asks for administrator rights because it adds two Windows
Firewall rules (for the app and for LiveKit); uninstalling removes them.

## Setting up

1. **Who should be able to connect?** Anyone on the internet (enter your
   domain and optionally an e-mail address for Let's Encrypt) or only
   devices in the local network (pick this PC's address; give the PC a
   fixed address in the router).
2. **Your operator account.** Username and password of the account you
   manage the server with in the Rookla app (reports, invites,
   statistics). The app creates this account itself; an account that
   already exists under that name is never made the operator.
3. **Options.** Who may create accounts (recommended: only people with an
   invite link) and whether voice and video channels are on.

The first start takes a minute. Then the dashboard shows the address and
the reachability self-test:

- the domain points at this connection (compared with the public address
  the router reports),
- the router forwards the ports (UPnP),
- Windows doesn't treat the network as "public" (its firewall then blocks
  other devices and the router's UPnP answers; switch the network profile
  to private),
- Let's Encrypt issued a certificate, which proves that the server was
  reachable from the internet on port 443,
- the address answers from this PC (many routers can't reach their own
  public address from inside, so a warning here can be harmless: ask
  someone outside to open the address).

## Inviting people

**Accounts → Invite people** creates a link (once or several times, valid for a
number of days). Whoever opens it gets the registration form with the
code filled in. More invite links and the list of open ones are in the
Rookla app under *Server admin → Invites*.

## Can't log in?

The **Accounts** tab also has **Can't log in?**: enter a username (your
operator account is filled in) and create a single-use link (24 hours) to
choose a new password. Tick **Also turn off two-factor authentication** if
the authenticator app and the recovery codes are lost too. Other users
can also be helped in the Rookla app under *Server admin → Users →
Manage*.

## Backups

The app makes a backup every day while it runs and keeps the last seven
(configurable). **Back up now** makes one by hand. A backup is a single
`.tar` file with the database, the uploaded files, the server's signing
keys and the settings; copy it to another device from time to time
(**Open backup folder**).

To move the server to another PC, or after a disk failure: install the
app there and choose **Restore from a backup instead** in the wizard, or
**Backups → Restore a backup…** in the dashboard. Restoring replaces
everything on that server with the backup. The backup is checked and
imported next to the current database first, so a damaged backup leaves
the server as it was; backups without the server's signing key are
refused, since the server would come back with a different identity. If
the app is closed or crashes while the restored data is swapped in, the
next start puts the previous database, server files and settings back
(`.restore-journal` in the data folder marks an unfinished swap).

## Updates

Release builds check for a new version on start and once a day while
running, and ask before installing it. To check right away, use
**Check for updates** next to the version in the settings, or the same
entry in the tray menu. A version you postponed with "Later" is offered
again by the next manual check or start, not by the daily one. The server
stops cleanly first; database changes are applied automatically when it
starts again.

When an update brings a new major version of PostgreSQL, the first start
upgrades the database: the app downloads the previous PostgreSQL version
(checked against a pinned SHA-256 sum), copies the data into a new
database with `pg_upgrade` and removes the old copy once the new one runs.
This needs an internet connection and, for a moment, about twice the
database's disk space. If it fails, the old database stays as it was and
the error is shown on the dashboard.

## Where things are

| What | Where |
|------|-------|
| Data (database, files, keys, settings, backups, logs) | `%LOCALAPPDATA%\org.rookla.server` |
| Program and bundled tools | the installation folder (`sidecars\`) |

`logs\host.log` has the log of all parts; the dashboard shows it live
(**Logs**).

## For developers

The app is `server-app/` (React + Tauri). The engine is the
`rookla-host` crate: it supervises PostgreSQL (`initdb`/`pg_ctl`, loopback
only, generated password), `rookla-server` and LiveKit as child processes
and serves HTTPS itself (Let's Encrypt via TLS-ALPN-01 with `rustls-acme`,
or a self-signed certificate) in front of them, like Caddy does in the
Docker setup.

```sh
cd server-app
npm ci
npm run sidecars -- --debug   # downloads PostgreSQL + LiveKit, builds rookla-server and the web client
npm run tauri dev             # the app (Vite on port 5174)
npx tauri build               # the installer
```

`rookla-host` also has a command-line front end for headless use and
testing:

```sh
cargo run -p rookla-host -- --data /tmp/rh --bin server-app/src-tauri/sidecars \
  setup lan 192.168.1.20 --admin admin --https-port 8443
cargo run -p rookla-host -- --data /tmp/rh --bin server-app/src-tauri/sidecars \
  run --admin-password '…'
# also: backup, restore <file>,
#       reset-password <username> [--disable-2fa]  (prints a reset link;
#                                     quit the app first, like backup)
#       upnp-probe [--gateway <ip>]  (step-by-step router check; creates a
#                                     test port mapping and removes it)
```
