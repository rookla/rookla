# Releasing

One version number covers everything that ships: the server, the protocol
and E2EE crates, the web client and the desktop app.
`node scripts/version.mjs` prints it. `client/src-tauri/tauri.conf.json`
reads the app version from `client/package.json`.

## Making a release

```sh
node scripts/version.mjs 0.2.0      # sets the version everywhere, updates the lockfiles
git commit -am "Release 0.2.0"
git tag v0.2.0
git push && git push --tags
```

The tag starts `.github/workflows/release.yml`:

- **Version check**: the tag must match the version in every manifest.
- **CI checks** (`ci.yml`): nothing is built or published unless they pass.
- **Desktop**: installers for Windows (NSIS `.exe` and `.msi`), macOS (one
  universal `.dmg` for Apple silicon and Intel) and Linux (`.deb`, `.rpm`,
  `.AppImage`). They are attached to a **draft** GitHub release named
  "Rookla 0.2.0". Versions with a suffix (`0.2.0-beta.1`) become
  pre-releases.
- **Android**: `Rookla_0.2.0_android.apk` (arm64 and armv7), attached to
  the draft release if signing is configured (see below).
- **Server and web image**: `ghcr.io/<owner>/rookla-server:0.2.0` and
  `rookla-web:0.2.0` for linux/amd64 and linux/arm64, e.g. a Raspberry Pi
  4/5. `:latest` moves there when the release is published
  (`release-published.yml`), not for versions with a suffix. The Dockerfile cross-compiles, so arm64 builds without
  emulation.

Check the draft, edit the notes, then **publish** it. Only published
releases are "latest", which is what the desktop updater and
`releases/latest/download/…` links see.

The website (`website/`, English and German) links the release's files by
name; `scripts/version.mjs` updates those links with the version and
`--check` fails if they differ. Deploy the website only after the release
is published, or its download links point at files that aren't public yet.
Write `@everyone` and similar words in release notes as code
(`` `@everyone` ``): GitHub turns a bare `@name` into a mention of that
account.

To try the pipeline without releasing, run the workflow manually
(Actions → Release → Run workflow). It builds everything, pushes nothing,
and attaches the installers to the run as artifacts.

## A release of the Windows server app only

For a fix that only concerns the Windows server app, the other builds can
be skipped:

1. `node scripts/version.mjs 0.2.1 --keep-website`: the website keeps
   linking the last full release, whose files exist. Commit and push (no
   tag: a tag would start the full build).
2. Run the workflow manually with `server_app_windows_only`
   (`gh workflow run release.yml -f server_app_windows_only=true`) and
   download its artifact: the NSIS installer and `latest-server.json`.
3. Create the release from that commit with both files plus the previous
   release's `latest.json` (the desktop updater reads it from the latest
   release; a copy keeps it on the previous version instead of failing).
   Creating the release creates its tag, which starts the full workflow:
   cancel that run (`gh run cancel`). It would stop at the version check
   anyway, because the website still has the previous version.

The next full release then has to use a higher version.

## Code signing

The installers are not code-signed yet. Windows SmartScreen shows "Windows
protected your PC" (More info → Run anyway). macOS Gatekeeper refuses to
open the app at first: right-click → Open, or run
`xattr -dr com.apple.quarantine /Applications/Rookla.app`. Signing needs
certificates (Windows: an OV/EV code-signing certificate or Azure Trusted
Signing; macOS: an Apple Developer ID and notarization). See the open point
"Code signing for Windows/macOS installers".

## The Android app

The job `android` builds a universal APK. It is signed with the keystore
from these repository secrets and only then uploaded to the release:

| Secret | Value |
|---|---|
| `ANDROID_KEYSTORE_BASE64` | the keystore, `base64 -w0 rookla-release.jks` |
| `ANDROID_KEYSTORE_PASSWORD` | its password |
| `ANDROID_KEY_ALIAS` | the key's alias |
| `ANDROID_KEY_PASSWORD` | the key's password |
| `GOOGLE_SERVICES_JSON` | optional: the Firebase project's `google-services.json` (contents); without it the app offers UnifiedPush only |

Create the keystore once and keep a backup outside the repository: every
update must be signed with the same key, or Android refuses to install it.

```sh
keytool -genkeypair -keystore rookla-release.jks -alias rookla   -keyalg RSA -keysize 4096 -validity 10000 -dname "CN=Rookla"
```

The version code is derived from the version (Tauri: major × 1 000 000 +
minor × 1 000 + patch). See [ANDROID.md](ANDROID.md).

## The server app

The release workflow also builds the server app (`server-app`, job
`server-app`) for Windows and Linux: it runs
`server-app/scripts/fetch-sidecars.mjs` (PostgreSQL from
theseus-rs/postgresql-binaries and LiveKit from its GitHub releases, both
checked against the published SHA-256 sums, plus `rookla-server` and the
web client) and `tauri build`, and uploads the installers to the draft
release. Its Windows self-update reads `latest-server.json` from the
latest release (written by the job, signed with the same updater key as
the desktop app). The versions of PostgreSQL and LiveKit are pinned at the
top of the script.

Minor PostgreSQL updates are drop-in. When `POSTGRES_VERSION` moves to a
new major version, set `PREVIOUS_POSTGRES_VERSION` to the release that was
bundled until then: the script pins its download URL and SHA-256 sum in
`sidecars/postgres/upgrade.json`, and the app migrates existing clusters
with `pg_upgrade` on first start (`crates/rookla-host/src/pg_upgrade.rs`).
Installations more than one major version behind have to update through
an app release in between (or restore a backup into a new setup), so
don't skip a major version between two releases.

## Self-update of the desktop app

Release builds check for a newer version on start and ask before
installing it. Updates are signed with a key pair that is separate from
code signing. The app only installs updates signed with the private key
whose public key was compiled in.

One-time setup:

```sh
cd client
npx tauri signer generate -w ~/.tauri/rookla-updater.key
```

Keep the private key and its password safe. If they are lost, installed
apps can no longer be updated and users have to install a new version by
hand. In the GitHub repository settings, set:

| Kind | Name | Value |
|---|---|---|
| Secret | `TAURI_SIGNING_PRIVATE_KEY` | content of `~/.tauri/rookla-updater.key` |
| Secret | `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | its password |
| Variable | `TAURI_UPDATER_PUBKEY` | content of `~/.tauri/rookla-updater.key.pub` |
| Variable (optional) | `UPDATER_ENDPOINT` | where `latest.json` is served; default `https://github.com/<repo>/releases/latest/download/latest.json` |

With these set, the release workflow builds signed update bundles, adds
`latest.json` to the release and compiles the public key and endpoint into
the app (`ROOKLA_UPDATER_PUBKEY`, `ROOKLA_UPDATER_ENDPOINT`, see
`client/src-tauri/src/update.rs`). Without them, everything still builds
but the app doesn't check for updates. Local builds never do. Updates
require the signature to carry its version (`requireSignedVersion`), so a
crafted `latest.json` can't downgrade users to an older signed release.

The endpoint must be reachable without signing in: while the repository is
private, GitHub release downloads need authentication, so either make the
repository (or a separate releases repository) public or set
`UPDATER_ENDPOINT` to a public copy of `latest.json`.

## Server image visibility

GHCR packages of a private repository are private. Pulling then needs
`docker login ghcr.io` with a token that has `read:packages`. Make the
package public under the package settings on GitHub
(Packages → rookla-server → Package settings → Change visibility) for
anonymous installs (`deploy/install.sh`).
