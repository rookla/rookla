# syntax=docker/dockerfile:1
# The web client built from source (for servers that build their own
# images, e.g. from a private clone). Releases use deploy/web.Dockerfile
# with the client built in CI. Build context: the repository root:
#   docker build -f deploy/web-source.Dockerfile -t rookla-web .
FROM node:24-bookworm-slim AS node

FROM rust:1-slim-bookworm AS build
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates pkg-config libssl-dev \
    && rm -rf /var/lib/apt/lists/*
COPY --from=node /usr/local/bin/node /usr/local/bin/node
COPY --from=node /usr/local/lib/node_modules /usr/local/lib/node_modules
RUN ln -s ../lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm \
    && rustup target add wasm32-unknown-unknown \
    && cargo install wasm-pack --locked
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY client/package.json client/package-lock.json ./client/
RUN cd client && npm ci --no-audit --no-fund
COPY client ./client
RUN cd client && npm run build

FROM caddy:2-alpine
COPY --from=build /src/client/dist /srv
