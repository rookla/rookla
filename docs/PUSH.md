# Push notifications

The Rookla Android app (M6) can't keep a connection open in the
background, so servers wake it with push notifications. This page explains
how that works and what operators can decide. Wire formats are in
[PROTOCOL.md](PROTOCOL.md#push-notifications--implemented).

## How it works

```
 hosting server ──(signed /s2s/push)──▶ home server ──▶ push gateway ──▶ FCM ──▶ phone
 (decides who)                          (encrypts per       (rookla-push)
                                         device)        └──▶ UnifiedPush endpoint ──▶ phone
```

1. The app registers its device with the user's **home server** only
   (`POST /users/@me/push-devices`): an FCM token or a UnifiedPush endpoint
   plus an encryption key pair it generated. The device belongs to that
   login session; logging out, a password change, a suspension or an
   expired session stops its pushes.
2. When a message arrives, the **server hosting the channel** decides who
   is notified, with the same rules the desktop and web clients use:
   the channel's notification level, else the guild's, else the default
   (DMs: every message, guilds: mentions only); muted means nothing.
   Encrypted guild messages can't be checked for mentions, so they only
   reach members who want every message. A DM call rings the other
   participants.
3. Its own users are pushed directly; for users of other servers it sends
   a signed `POST /s2s/push` to their home server. A home server only
   accepts notices from servers its user actually uses. If that request
   fails, the hosting server sends `PUSH_UNDELIVERED` to the users' clients
   connected to it, and those notify locally (they otherwise leave it to
   the push while a push device is registered).
4. The home server skips users in Do Not Disturb and users who blocked
   the author, encrypts the notification for each device (RFC 8291,
   the same scheme as Web Push and UnifiedPush) and hands it to the push
   gateway (FCM) or straight to the UnifiedPush endpoint.

Gateways, Google and UnifiedPush distributors only see that *some* push of
a certain size goes to a device at a certain time, never its content.
Plaintext previews (sender, channel, first 300 characters with mentions
resolved) travel inside the encryption; for end-to-end encrypted messages
there is no preview, the app decrypts the message itself.

How the app receives, decrypts and shows pushes, and how to choose
between FCM and UnifiedPush on the phone, is described in
[ANDROID.md](ANDROID.md#push-notifications).

## For server operators

Push is **off by default** for the push gateway; each operator decides:

| Variable | Default | Meaning |
|---|---|---|
| `ROOKLA_PUSH_GATEWAY` | `off` | URL of a push gateway for FCM, e.g. `https://push.rookla.org`. Without it, Android devices can't get FCM pushes from this server |
| `ROOKLA_PUSH_UNIFIEDPUSH` | `on` | Lets devices use UnifiedPush (e.g. [ntfy](https://ntfy.sh)): the server posts directly to the endpoint the user chose, no Google and no gateway involved |

With both off, the server pushes nothing and ignores notices from other
servers; its users get notifications only while the app is open.
Users of *other* servers in your guilds and DMs are still notified through
their own home server, which applies its operator's choice.

What enabling `https://push.rookla.org` means: the Rookla project's
gateway learns your server's IP address, the FCM tokens of your users'
phones and when and how big each push is; Google learns the same for
delivery. Neither can read the notifications.

With the Docker Compose install, set the variables in `/opt/rookla/.env`
and run `docker compose up -d` there (install.sh keeps them).

FCM tokens only work with the app they were issued for: the Rookla app's
tokens can only be used through the project's gateway (and Firebase
project). Running your own gateway is only useful with your own build of
the app.

## Running the gateway (rookla.org)

`crates/rookla-push` is a small stateless service: `POST /v1/push` with
`{token, payload, urgency, ttl}` forwards the encrypted payload to the FCM
HTTP v1 API as a data message (`{"p": payload}`); `GET /health`. Callers
are not authenticated (a token is a secret only the device and its home
server know); rate limits per token and per client address apply. A token
FCM no longer knows is answered with 410 `unregistered`, and the home
server forgets the device.

| Variable | Default | Meaning |
|---|---|---|
| `ROOKLA_PUSH_BIND` | `127.0.0.1:8090` | Listen address |
| `ROOKLA_PUSH_FCM_CREDENTIALS` | none | Path to the Firebase service account key (JSON). Without it pushes get 503 `fcm_unconfigured` |
| `ROOKLA_PUSH_FCM_VALIDATE_ONLY` | `off` | `on`: FCM validates messages without delivering them (for testing) |
| `ROOKLA_PUSH_TRUSTED_PROXY` | none | Reverse proxy whose `X-Forwarded-For` is trusted |
| `ROOKLA_PUSH_PER_TOKEN` | `60` | Pushes per token and minute |
| `ROOKLA_PUSH_PER_IP` | `6000` | Pushes per client address and minute |

Next to a Docker Compose install (as the install's user, see
OPERATOR_GUIDE "With a separate service user"):

```sh
PUSH_DOMAIN=push.rookla.org sh /opt/rookla/src/deploy/push/install.sh
```

This builds the image from the clone, runs it in `/opt/rookla/push` in the
install's network and adds `/opt/rookla/sites/push.caddy` (Caddy gets the
certificate). The Firebase key goes to
`/opt/rookla/push/secrets/fcm-service-account.json` (mode 0600, never into
the repository); run the script again afterwards. `update-from-source.sh`
updates the gateway too.

Firebase setup: create a project in the Firebase console, add an Android
app with the app's package name (its `google-services.json` goes into the
app build), and create a key under Project settings → Service accounts.
