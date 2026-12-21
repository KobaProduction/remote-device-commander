# syntax=docker/dockerfile:1
# OPTIONAL isolated Linux test client, not part of default server deployment.
# Runs inside its own container namespace, NOT on the Docker host.
FROM rust:1.95.0-bookworm AS build
WORKDIR /src
ARG CARGO_BUILD_JOBS=1
ENV CARGO_INCREMENTAL=0
RUN apt-get update && apt-get install -y --no-install-recommends \
    cmake pkg-config libssl-dev clang && rm -rf /var/lib/apt/lists/*
COPY . .
RUN cargo build --locked --release --manifest-path services/client/Cargo.toml -p remote-device-commander && \
    install -Dm755 services/client/target/release/remote-device-commander /out/remote-device-commander
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates libssl3 && rm -rf /var/lib/apt/lists/* && \
    groupadd -g 10001 rdc && \
    useradd -u 10001 -g 10001 -M -d /nonexistent -s /usr/sbin/nologin rdc && \
    install -d -o 10001 -g 10001 /data
COPY --from=build /out/remote-device-commander /usr/local/bin/remote-device-commander
USER 10001:10001
WORKDIR /data
ENTRYPOINT ["/usr/local/bin/remote-device-commander"]
