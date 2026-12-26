# Operator guide

How to run a Rookla server for other people. For development setups see
the README; all configuration variables are listed there. To run a server
on a Windows PC without any command line, use the server app instead:
[SERVER_APP.md](SERVER_APP.md).

## Quick install (Docker Compose)

On a Linux machine with Docker (a VPS, or a Raspberry Pi 4/5 with a 64-bit
OS) and a domain whose DNS points at it:

```sh
curl -fsSLO https://raw.githubusercontent.com/rookla/rookla/main/deploy/install.sh
sh install.sh
```

(or `sh deploy/install.sh` from a clone). It asks for the domain, an
e-mail for Let's Encrypt, the first operator's username, whether sign-up is
open and whether to enable voice. Then it writes `/opt/rookla` (`.env` with
generated passwords, `docker-compose.yml`, `Caddyfile`, `livekit.yaml`) and
starts:

- PostgreSQL;
- the Rookla server (`ghcr.io/rookla/rookla-server`, amd64 and arm64);
- Caddy with the web client (`ghcr.io/rookla/rookla-web`), automatic HTTPS
  certificates, and routing of `/api`, `/.well-known/rookla` and LiveKit's
  `/rtc` on the same domain;
- LiveKit (optional) with generated keys, finding its public address via
  STUN.

Then create an invite for the operator account with
`cd /opt/rookla && docker compose exec rookla rookla-server invite`, open the
printed link and register the operator's username. Settings can be
passed as variables for unattended installs
(`ROOKLA_DOMAIN=chat.example.org ROOKLA_ADMIN=alice sh install.sh --yes`).
Running the script again keeps `.env` and updates files and images.
Updating manually: `cd /opt/rookla && docker compose pull && docker compose up -d`.

Ports to open (or forward on a home router): 80 and 443 (TCP, plus 443/UDP
for HTTP/3). With voice also 7881/TCP and 50000-50100/UDP. At home, users
in the same network as the server need a router that supports NAT
loopback (hairpin NAT) to reach the public address; most do.

For short user ids (`@alice:example.org` while the server runs on
`chat.example.org`), set `ROOKLA_SERVER_NAME=example.org` and point its DNS
at the same machine. Caddy then serves `example.org` too: the delegation
document at `/.well-known/rookla`, and a website from `/opt/rookla/site`
(the project's is in `website/`), or a redirect to the web client if that
folder is empty. Further sites or services behind the same Caddy go into
`/opt/rookla/sites/*.caddy` (Caddyfile snippets; containers must join the
`rookla_internal` network). `/health` is proxied for uptime checks.

Back up `/opt/rookla/.env`, the database and the `data` volume (see
Backups): `docker compose exec postgres pg_dump -U rookla -Fc rookla > rookla.dump`
and `docker run --rm -v rookla_data:/data -v "$PWD":/out alpine tar czf /out/rookla-data.tgz -C /data .`.

Building from source instead of pulling released images (e.g. from a
private clone): clone the repository to `/opt/rookla/src`, run `install.sh`
once with `ROOKLA_VERSION=local --no-pull` after building, and update with
`sh /opt/rookla/src/deploy/update-from-source.sh`. It pulls the clone,
builds `rookla-server:local` and `rookla-web:local`
(`deploy/web-source.Dockerfile`), copies `website/` to `/opt/rookla/site`
and re-runs `install.sh`.

### With a separate service user

If `/opt/rookla` belongs to a service user (e.g. `rookla`, in the `docker`
group) that your login can't read, a plain `cd /opt/rookla` fails before
`sudo` comes into play. Run the whole command as that user instead:

```sh
sudo -u rookla nano /opt/rookla/.env                          # edit settings
sudo -u rookla docker compose --project-directory /opt/rookla up -d
sudo -u rookla sh -c 'cd /opt/rookla && docker compose logs -f rookla'
sudo -u rookla sh -c 'cd /opt/rookla && docker compose exec rookla rookla-server reset-password <name>'
sudo -u rookla sh /opt/rookla/src/deploy/update-from-source.sh
```

Every `cd /opt/rookla && docker compose …` in this guide works the same
way. Settings in `.env` take effect after `docker compose up -d`.

The rest of this guide explains the parts for custom setups.

## What a server consists of

| Part | Holds | Notes |
|------|-------|-------|
| `rookla-server` | – | One binary or the Docker image; runs database migrations on start. |
| PostgreSQL (tested with 18) | accounts, communities, messages, encrypted DM ciphertext | The only stateful service besides the data directory. |
| Data directory (`ROOKLA_DATA_DIR`) | `signing.key`, `retired_keys.json`, uploads (with local storage) | **Back up `signing.key` and `retired_keys.json`.** |
| Reverse proxy | TLS certificates | Caddy, nginx, Traefik, … |
| LiveKit (optional) | nothing persistent | Needed for voice and video channels. |

The signing key is the server's identity: federation tokens, signed
server-to-server requests and E2EE device certificates are verified with
it. Losing it means other servers reject your server until their caches
expire, and every device of every user has to be certified again.

### Rotating the signing key

Stop the server, run the command with the same `ROOKLA_DATA_DIR`, start it
again:

```sh
rookla-server keys list            # current and retired key ids
rookla-server keys rotate          # routine rotation
rookla-server keys rotate --revoke # the key leaked: drop it right away
rookla-server keys revoke <key_id> # stop publishing a retired key
```

A routine rotation keeps the old public key published as *retired*: device
certificates it signed stay valid, requests and tokens signed with it are
accepted for one more hour, and on start the server re-certifies all
devices with the new key. Clients pick up their new certificate within an
hour and update their encrypted groups. Signed-in users get new access
tokens automatically.

With `--revoke` the old key disappears at once. Use it only if the key
leaked: until each device has picked up its new certificate, its
encrypted messages can't be verified by others, and key packages signed
under the old key are deleted. Once all devices have been online after a
routine rotation, you may revoke the retired key as well. In Docker:
`docker compose run --rm <service> keys rotate` (with the server stopped).

## Server name and TLS

- `ROOKLA_SERVER_NAME` is part of every user id (`@alice:chat.example.org`)
  and cannot be changed later.
- `ROOKLA_PUBLIC_URL` is the https URL clients and other servers use.
- To use a short name (`example.org`) while the server runs elsewhere,
  serve a delegation document; see "Server name on another host" in the
  README.
- Federation requires HTTPS with a certificate other servers trust.
  `ROOKLA_FEDERATION_INSECURE_HTTP` is for local development only.

Example with Caddy (automatic certificates):

```caddy
chat.example.org {
    reverse_proxy 127.0.0.1:8080
}
```

The proxy must:

- forward paths unchanged (no prefix stripping or rewriting): signed
  server-to-server requests cover the path;
- pass WebSocket upgrades for `/api/v0/gateway` (Caddy does by default;
  nginx needs `proxy_http_version 1.1` and the `Upgrade`/`Connection`
  headers);
- allow request bodies as large as `ROOKLA_UPLOAD_MAX_MB` (nginx:
  `client_max_body_size`);
- not buffer media responses if you want fast seeking (nginx:
  `proxy_buffering off` for `/api/v0/attachments/`).

Set `ROOKLA_TRUSTED_PROXY` to the proxy's IP so rate limits see the real
client address. Bind the server to `127.0.0.1` (the default) or a private
network so it can't be reached around the proxy.

## Registration and operators

- `ROOKLA_REGISTRATION=closed` stops new sign-ups (existing users and
  federation keep working).
- `ROOKLA_REGISTRATION=invite` allows sign-ups only with an invite link.
  Operators create them in the admin panel ("Invites"): single-use or for
  several people, with an expiry. The link opens the web client's
  registration with the code filled in.
- `ROOKLA_ADMINS=alice,bob` makes these local users operators: they see
  escalated reports, can suspend accounts, set storage quotas, delete
  communities and read the operator audit log. The names can only be
  registered with an invite from `rookla-server invite` on the server,
  whatever the registration mode; invites from the admin panel don't work
  for them. Don't pass such an invite on to people you don't trust while
  one of the names is still free.
- Operators can export report numbers per period in the admin panel
  ("Transparency") for transparency reporting.

### Account recovery

Rookla stores no email addresses, so there is no "forgot password" mail.
Users can turn on two-factor authentication (authenticator app plus ten
recovery codes) under *Account → Security*. If someone can't log in:

- **Another operator** helps in the admin panel (*Users → Manage →
  Account access*): a single-use reset link (24 h), a temporary password
  the user must change at the next login, or turning off 2FA. Hand the
  link or password over in a way you trust; every action is in the
  operator audit log.
- **An operator locked out of their own account** (or the only operator)
  uses the command line on the server; it works while the server runs:

  ```sh
  docker compose exec rookla rookla-server reset-password alice
  docker compose exec rookla rookla-server reset-password alice --disable-2fa
  ```

  It prints a single-use link (24 h) to choose a new password; the
  audit log records it "via command line".

## Backups

Back up together, at the same point in time if possible:

1. PostgreSQL: `pg_dump -Fc rookla > rookla-$(date +%F).dump`
   (restore with `pg_restore -d rookla --clean rookla-<date>.dump`).
2. The data directory: `signing.key`, `retired_keys.json` and, with local storage, `uploads/`.
   With S3 storage, enable versioning or replication on the bucket.

Uploads without a database row are harmless (they are simply not served);
rows without an upload show the file as unavailable. Restoring an older
database means messages and devices after the backup are gone; users'
E2EE clients repair group state by re-joining, but messages encrypted in
the meantime may not be readable.

Test a restore on a second machine from time to time.

### Nightly backups with restic (Docker Compose install)

`deploy/backup/` has a script and systemd units for installs made with
`deploy/install.sh` (install steps at the top of the script). Every night
it dumps the database, backs up the dump, `.env` and the configuration,
the website and the push gateway with its key (`site/`, `push/`),
and the volumes (`data` with the signing key and uploads, Caddy's
certificates, and the monitoring data if present) into a restic
repository (default `/backup/restic`, ideally a second disk), keeps 7
daily, 4 weekly and 12 monthly snapshots, and verifies a sample of the
stored data. With a URL in `/etc/rookla-backup/push-url` (an Uptime Kuma
push monitor) it reports success or failure.

Create the repository once with `rookla-backup init`. The nightly run never
does: if the repository isn't there (disk not mounted, remote unreachable)
or the data volumes are missing, it fails and reports that.

The repository is encrypted: without `/etc/rookla-backup/restic-password`
the backups are useless, so keep a copy of the password elsewhere. A copy
of the repository on another machine (`restic copy`, or rsync of
`/backup/restic`) also protects against losing the whole server.

Restore (as root):

```sh
rookla-backup snapshots                        # pick a snapshot id
rookla-backup restore <id> --target /root/restore
cd /opt/rookla && docker compose stop rookla
# Database:
docker compose exec -T postgres pg_restore -U rookla -d rookla --clean --if-exists   < /root/restore/var/lib/rookla-backup/rookla.dump
# Data volume (signing key, uploads):
cp -a /root/restore/var/lib/docker/volumes/rookla_data/_data/.   "$(docker volume inspect -f '{{.Mountpoint}}' rookla_data)/"
docker compose up -d
```

On a new machine, run `install.sh` with the restored `.env` in
`/opt/rookla` first, then restore the database and the volume as above.

## Upgrades

1. Read the release notes.
2. Take a backup (see above).
3. Replace the binary or pull the new image and restart.

Migrations run automatically on start and are append-only; downgrading
after a migration ran is not supported, restore the backup instead. Run a
single server process while it migrates.

The gateway drops connections on restart; clients reconnect and resync on
their own.

## Voice and video (LiveKit)

Voice needs a [LiveKit](https://livekit.io) server. `docker/livekit.yaml` is
for development only (public key, loopback address). For production:

- Run LiveKit on a host with a public IP and give it a TLS name, e.g.
  `voice.example.org` behind the same proxy (LiveKit's signalling port
  7880 → `wss://voice.example.org`).
- Open the media ports: TCP 7881 and the UDP range from `rtc.port_range_*`
  (default 50000–60000). Behind NAT set `rtc.use_external_ip: true` or
  `rtc.node_ip`.
- Users behind strict firewalls need TURN; enable LiveKit's built-in TURN
  (`turn.enabled`, TLS on 5349 or 443) for best reachability.
- Generate a fresh API key and secret (secret at least 32 characters) for
  each Rookla server; never reuse the dev pair.
- Point LiveKit's webhook at `https://chat.example.org/api/v0/voice/webhook`
  with the same API key. Rookla rejects unsigned webhooks.
- Configure Rookla: `ROOKLA_LIVEKIT_URL=wss://voice.example.org`,
  `ROOKLA_LIVEKIT_API_KEY`, `ROOKLA_LIVEKIT_API_SECRET`, and
  `ROOKLA_LIVEKIT_API_URL` if the server reaches LiveKit under another
  address (e.g. `http://livekit:7880` in a private network).

Media is encrypted in transit but LiveKit can see it; run LiveKit on
infrastructure you control.

## Storage

- Local storage (`ROOKLA_STORAGE=local`) keeps uploads in
  `<data_dir>/uploads`.
- With S3 storage, the folder `avatarcache/` of versions before 0.1.9 is no
  longer used and can be deleted (local storage: the server removes it).
- S3-compatible storage (`ROOKLA_STORAGE=s3` with `ROOKLA_S3_*`) works with
  AWS, MinIO, Garage, Cloudflare R2 and similar; use `ROOKLA_S3_PATH_STYLE`
  for MinIO/Garage.
- Limit usage with `ROOKLA_UPLOAD_MAX_MB`, `ROOKLA_UPLOAD_QUOTA_MB` (per
  user; operators can override per user) and `ROOKLA_STORAGE_QUOTA_GB`;
  `ROOKLA_ATTACHMENT_MAX_AGE` deletes old uploads automatically.
- Key backups of encrypted messages are in the database, up to
  `ROOKLA_BACKUP_QUOTA_MB` per user (default 256).
- Image metadata (location, camera) is removed from unencrypted uploads.

## Monitoring

- `GET /health` returns `{"status":"ok","version":…}`; use it for uptime
  checks and container health probes.
- Logs go to stdout; set the level with `RUST_LOG` (e.g.
  `RUST_LOG=info,rookla_server=debug`).
- Watch the PostgreSQL disk and connection count, and the upload storage.

## Legal duties

Running a service for others usually comes with legal obligations. Which
apply depends on your country and audience, so check them for your case
(this guide is not legal advice). Typical topics:

- **Provider identification** (e.g. an imprint/"Impressum" in Germany).
- **Privacy policy**: what is stored (accounts, messages, IP addresses in
  logs and rate limits, uploads), how long, and who processes it (hosting,
  S3, LiveKit). Rookla keeps closed reports for `ROOKLA_REPORT_RETENTION`
  (default 365 days); attachments for `ROOKLA_ATTACHMENT_MAX_AGE` if set.
- **Data subject requests**: users can download a JSON export of their
  data and delete their account themselves (Account → Your data). Deleted
  accounts stay as anonymous tombstones so the name can't be taken over;
  closed reports involving them follow the report retention. Users of
  other servers who have no community and no DM left on yours are forgotten
  after `ROOKLA_REMOTE_USER_RETENTION` (default 30 days): sessions end and
  the record is deleted, or reduced to id, address and display name where
  their messages, bans, reports or audit entries still refer to it. The
  same applies to records other Rookla servers keep about your users.
- **Notice and action** (e.g. the EU Digital Services Act for hosting
  services): reports with the category "illegal" go straight to the
  operators; decisions are recorded in the operator audit log, and the
  Transparency tab gives the numbers for a report.
- **Terms of service** and a contact address for abuse reports.

End-to-end encrypted DMs can't be read by operators; reports of encrypted
messages contain text supplied by the reporter and are marked as
unverified.
