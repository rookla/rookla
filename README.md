# OpenCom

A federated, open-source chat platform with Discord-style communities.
Run your own server, keep your data, and still talk to everyone on the
network.

> **Status:** early development (milestone M0). Not usable for chatting yet.

## Why

Large centralized platforms are single points of control. OpenCom combines
the familiar guild/channel model of Discord with federation in the spirit of
Matrix, but with a deliberately simpler model: **every guild lives on one
server**, users from other servers join it with signed federation tokens.
See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Repository layout

| Path                    | Content                                    |
|-------------------------|--------------------------------------------|
| `crates/opencom-proto`  | Shared protocol types                      |
| `crates/opencom-server` | Server (Rust, axum)                        |
| `client/`               | Web client (React, Vite), English + German |
| `docs/`                 | Architecture and protocol specification    |

## Development

Requirements: Rust (stable), Node.js 24+, optionally Docker.

```sh
# Server on http://localhost:8080
cargo run -p opencom-server

# Client on http://localhost:5173
cd client
npm install
npm run dev
```

In the client, connect to `http://localhost:8080` to check discovery. The UI
language can be switched between English and German in the top bar.

Server configuration uses environment variables:

| Variable              | Default                | Meaning                          |
|-----------------------|------------------------|----------------------------------|
| `OPENCOM_SERVER_NAME` | `localhost:8080`       | Name used in user ids            |
| `OPENCOM_BIND`        | `127.0.0.1:8080`       | Listen address                   |
| `OPENCOM_PUBLIC_URL`  | `http://<server_name>` | Public base URL                  |
| `OPENCOM_DATA_DIR`    | `./data`               | Signing key and other data       |

Two federated servers plus Postgres and NATS:

```sh
docker compose up --build
# http://localhost:8081/.well-known/opencom
# http://localhost:8082/.well-known/opencom
```

Checks (same as CI):

```sh
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
cd client && npm run lint && npm run typecheck && npm test && npm run build
```

## License

[AGPL-3.0-or-later](LICENSE) © keksi2k
