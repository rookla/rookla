# syntax=docker/dockerfile:1
# The push gateway (crates/rookla-push). Build from the repository root:
#   docker build -f deploy/push/Dockerfile -t rookla-push:local .
FROM rust:1-slim-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY migrations ./migrations
RUN cargo build --release --locked -p rookla-push && cp target/release/rookla-push /rookla-push

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /rookla-push /usr/local/bin/rookla-push
ENV ROOKLA_PUSH_BIND=0.0.0.0:8090
EXPOSE 8090
USER nonroot
ENTRYPOINT ["/usr/local/bin/rookla-push"]
