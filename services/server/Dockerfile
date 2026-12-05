# syntax=docker/dockerfile:1
FROM rust:1.95.0-bookworm AS build
WORKDIR /src
ARG CARGO_BUILD_JOBS=4
ENV CARGO_INCREMENTAL=0
RUN apt-get update && apt-get install -y --no-install-recommends \
    cmake pkg-config libssl-dev clang && rm -rf /var/lib/apt/lists/*
COPY . .
RUN --mount=type=cache,id=rdc-server-cargo-registry,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=rdc-server-release-rust-1.95,target=/src/services/server/target,sharing=locked \
    cargo build --locked --release --manifest-path services/server/Cargo.toml -p rdc-server && \
    install -Dm755 services/server/target/release/rdc-server /out/rdc-server

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates curl libssl3 && rm -rf /var/lib/apt/lists/* && \
    groupadd -g 10001 rdc && \
    useradd -u 10001 -g 10001 -M -d /nonexistent -s /usr/sbin/nologin rdc && \
    install -d -o 10001 -g 10001 /var/lib/rdc
COPY --from=build /out/rdc-server /usr/local/bin/rdc-server
USER 10001:10001
WORKDIR /var/lib/rdc
EXPOSE 8080 9030 9031 9032
STOPSIGNAL SIGINT
ENTRYPOINT ["/usr/local/bin/rdc-server"]
