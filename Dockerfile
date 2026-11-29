# syntax=docker/dockerfile:1
FROM rust:1-slim-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY migrations ./migrations
RUN cargo build --release --locked -p opencom-server && mkdir /data-empty

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /src/target/release/opencom-server /usr/local/bin/opencom-server
# Data dir owned by the nonroot user, so new volumes inherit that owner.
COPY --from=build --chown=65532:65532 /data-empty /data
ENV OPENCOM_BIND=0.0.0.0:8080 \
    OPENCOM_DATA_DIR=/data
VOLUME ["/data"]
EXPOSE 8080
USER nonroot
ENTRYPOINT ["/usr/local/bin/opencom-server"]
