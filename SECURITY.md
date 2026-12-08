# Security policy

## Reporting a vulnerability

Please **do not** open a public issue for security problems. Report them
privately through GitHub instead: on the repository's **Security** tab,
choose **Report a vulnerability**. Only the maintainers can see the report,
and we can work on a fix together in a private advisory.

Please include:

- what is affected (server, web client, desktop app, E2EE, federation,
  the install script) and which version or commit;
- how to reproduce it, or a proof of concept;
- what an attacker could achieve.

Rookla is a spare-time project, so there are no guaranteed response times.
We aim to confirm a report within a week and to fix serious problems
first. Once a fix is released, we publish the advisory and credit you if
you want.

## Supported versions

Rookla is in early development. Only the latest release and `main` receive
security fixes. Server operators should update promptly (see
[docs/OPERATOR_GUIDE.md](docs/OPERATOR_GUIDE.md), "Upgrades").

## Scope and known limitations

In scope: anything that lets someone read, change or delete data they
should not have access to; bypass permissions, bans or blocks; impersonate
users or servers (federation signatures, tokens); break end-to-end
encryption; or run code on a server or client.

Known limitations (not vulnerabilities, but reports that improve them are
welcome):

- **The end-to-end encryption has not been independently audited.** It
  uses [OpenMLS](https://github.com/openmls/openmls) (MLS, RFC 9420); the
  integration around it (device certificates, key backup, franking) is our
  own. See [docs/PROTOCOL.md](docs/PROTOCOL.md).
- Direct messages are end-to-end encrypted by default. Community text
  channels are end-to-end encrypted only if someone with Manage Channels
  switches it on for that channel (one-way, up to 200 devices; earlier
  messages stay unencrypted). All other community channels are protected
  in transit (HTTPS), but the server hosting the community can read them.
- Voice and video are encrypted in transit; the LiveKit server can access
  the media.
- Metadata (who talks to whom and when) is visible to the servers
  involved.
- Installers are not code-signed yet (see
  [docs/RELEASING.md](docs/RELEASING.md)).
