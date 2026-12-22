# Android app

The Android app is the web client in a Tauri shell (`client/src-tauri`,
Android project in `client/src-tauri/gen/android`, package `org.rookla.app`).
It is distributed as an APK without a store (GitHub releases); from 0.1.5 on
it offers updates itself (see below). iOS is not built.

## What is different from the web client

- **One pane at a time** on narrow screens (`client/src/store/mobile.ts`):
  the navigation (community rail + channel list) or the open channel, with
  a back arrow in the header. Android's back button and the browser's back
  return to the navigation; from there back leaves the app.
- **Push notifications** (`client/src-tauri/plugins/rookla-push`, see
  below). While pushes reach the device the web client shows no
  notifications of its own.
- **Edge to edge**: `MainActivity` keeps the web view clear of the status
  and navigation bars and the keyboard (window insets as padding).
- Voice and video ask for the microphone and camera permissions when used.
- **Updates** come from the app itself (`AppUpdate.kt`, see below), not
  from a store.

## Push notifications

The plugin's Kotlin half receives pushes without starting the web view:

1. The user picks how pushes arrive (Account → Notifications → Push
   notifications): **Google (FCM)** if the build has a Firebase project and
   the home server offers it, or a **UnifiedPush distributor** installed on
   the phone (e.g. ntfy). The first start after login picks one
   automatically (FCM, else the first distributor) and asks for the
   notification permission.
2. Each registration gets a P-256 key pair and auth secret in the app's
   private storage, the private key wrapped by an Android Keystore key.
   UnifiedPush keys are kept by the connector's key manager; FCM keys by
   the plugin's `FcmKeys` (the connector's key table only accepts its own
   registrations). The web client sends endpoint and public keys to the home
   server (`POST /users/@me/push-devices`) on every start, so the device
   follows the current login session, and again when the endpoint changes.
   If it changes while the app is closed, the plugin tells the home server
   itself (`HomeServer.kt`). Signing out drops the registration, the keys
   and all shown notifications on the device, also without a connection.
3. A push (FCM data message `{"p": …}` or a UnifiedPush message) is
   decrypted (RFC 8291) and shown as a notification: one per channel with
   the last lines (messaging style), calls on a separate channel with the
   ringtone until answered or after 45 s. Encrypted messages show
   "Encrypted message" (the MLS keys live in the web view). Texts come from
   the web client in the app's language.
4. Tapping a notification opens the channel. The channel on screen gets no
   notifications, and its old ones are removed when it is opened.

FCM is optional at build time: set `ROOKLA_GOOGLE_SERVICES` (environment
variable or Gradle property) to the path of the Firebase project's
`google-services.json` (Android app `org.rookla.app`). Without it the app
offers UnifiedPush only. The file is never committed. FCM tokens only work
with the Firebase project the app was built with, so a server needs the
push gateway of that project (see [PUSH.md](PUSH.md)).

## Building

Requirements: the [Tauri prerequisites for
Android](https://tauri.app/start/prerequisites/#android) (Android SDK with
platform, build tools and NDK, JDK 21) and the Rust targets
(`rustup target add aarch64-linux-android armv7-linux-androideabi
x86_64-linux-android i686-linux-android`).

```sh
export JAVA_HOME=…/jdk-21 ANDROID_HOME=…/Android/Sdk NDK_HOME=$ANDROID_HOME/ndk/<version>
cd client
npm run tauri android dev                                    # emulator or device, hot reload
npm run tauri android build -- --debug --apk --target x86_64 # emulator APK
npm run tauri android build -- --apk --target aarch64 --target armv7
```

Release APKs are signed when these are set (environment or Gradle
properties): `ROOKLA_ANDROID_KEYSTORE` (path), `ROOKLA_ANDROID_KEYSTORE_PASSWORD`,
`ROOKLA_ANDROID_KEY_ALIAS`, `ROOKLA_ANDROID_KEY_PASSWORD`. Keep the keystore
safe: Android only installs updates signed with the same key.

The release workflow builds the APK (job `android`, see
[RELEASING.md](RELEASING.md)); CI builds a debug APK on every push.

## In-app updates

`MainActivity` calls `AppUpdate.onResume`. In release builds signed with the
release key (`BuildConfig.UPDATE_CHECK`), the app asks
`https://api.github.com/repos/rookla/rookla/releases/latest` for the latest
release when it comes to the foreground, at most every 6 hours (30 minutes
after a failed check). If its tag is newer than the installed `versionName`,
a native dialog offers it; "Later" postpones that version until the app
restarts. "Install" downloads the release's `*_android.apk` into the cache
(progress dialog, size checked) and hands it to Android's package installer
via the FileProvider. The first time, Android 8+ needs the user to allow
"install unknown apps" for Rookla (`REQUEST_INSTALL_PACKAGES`); the app
opens that settings page and continues when the user comes back. The
installer only accepts an APK signed with the same key, so the download
needs no signature of its own. The web view has no part in any of this.

`ROOKLA_ANDROID_UPDATE_URL` points builds at another feed in the same JSON
format (`tag_name`, `assets[].name/size/browser_download_url`), e.g. for a
fork. To test locally, build a debug APK with `ROOKLA_ANDROID_UPDATE_TEST=1`
and a feed on the host (`http://10.0.2.2:<port>/latest.json` from the
emulator; debug builds also accept plain http download URLs) whose tag is
higher than the installed version; the same debug APK can serve as the
"update".

## Testing pushes locally

Without Firebase, with a local ntfy server as UnifiedPush distributor:

```sh
docker run -d --name ntfy -p 8091:80 -e NTFY_BASE_URL=http://127.0.0.1:8091 binwiederhier/ntfy serve
# server with ROOKLA_FEDERATION_INSECURE_HTTP=true (allows http endpoints)
adb reverse tcp:8080 tcp:8080 && adb reverse tcp:8091 tcp:8091
```

Install the ntfy app (F-Droid build) in the emulator, set its default
server to `http://127.0.0.1:8091`, exempt it from battery optimization
(`adb shell dumpsys deviceidle whitelist +io.heckel.ntfy`) and open it
once, then log in to Rookla in the app. The web view can be inspected with
`chrome://inspect`.
