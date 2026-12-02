# syntax=docker/dockerfile:1
# Multi-arch image (linux/amd64, linux/arm64 e.g. Raspberry Pi 4/5). The
# build stage runs on the build machine and cross-compiles, so no emulation
# is needed: `docker buildx build --platform linux/amd64,linux/arm64 .`
FROM --platform=$BUILDPLATFORM rust:1-slim-bookworm AS build
ARG TARGETARCH
ARG BUILDARCH
WORKDIR /src
# A cross linker (for ring's C code and linking) when building for another
# architecture.
RUN set -eu; \
    if [ "$TARGETARCH" != "$BUILDARCH" ]; then \
      case "$TARGETARCH" in \
        arm64) pkg=gcc-aarch64-linux-gnu; libc=libc6-dev-arm64-cross ;; \
        amd64) pkg=gcc-x86-64-linux-gnu; libc=libc6-dev-amd64-cross ;; \
        *) echo "unsupported architecture $TARGETARCH" >&2; exit 1 ;; \
      esac; \
      apt-get update && apt-get install -y --no-install-recommends "$pkg" "$libc" && rm -rf /var/lib/apt/lists/*; \
    fi; \
    case "$TARGETARCH" in \
      arm64) echo aarch64-unknown-linux-gnu > /target ;; \
      amd64) echo x86_64-unknown-linux-gnu > /target ;; \
    esac; \
    rustup target add "$(cat /target)"
ENV CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
    CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc \
    CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=x86_64-linux-gnu-gcc \
    CC_x86_64_unknown_linux_gnu=x86_64-linux-gnu-gcc
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY migrations ./migrations
RUN set -eu; \
    target="$(cat /target)"; \
    if [ "$TARGETARCH" = "$BUILDARCH" ]; then \
      # Native build: the default system linker.
      unset CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER CC_aarch64_unknown_linux_gnu \
            CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER CC_x86_64_unknown_linux_gnu; \
    fi; \
    cargo build --release --locked -p rookla-server --target "$target"; \
    cp "target/$target/release/rookla-server" /rookla-server; \
    mkdir /data-empty

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /rookla-server /usr/local/bin/rookla-server
# Data dir owned by the nonroot user, so new volumes inherit that owner.
COPY --from=build --chown=65532:65532 /data-empty /data
ENV ROOKLA_BIND=0.0.0.0:8080 \
    ROOKLA_DATA_DIR=/data
VOLUME ["/data"]
EXPOSE 8080
USER nonroot
ENTRYPOINT ["/usr/local/bin/rookla-server"]
