FROM docker.io/library/rust:1.101-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src src
COPY tooling/xtask tooling/xtask
COPY crates crates
RUN cargo build --locked --release -p etch-server -p etch-mcp --bins

FROM docker.io/library/debian:bookworm-slim AS mcp
COPY --from=build /src/target/release/etch-mcp /usr/local/bin/etch-mcp
USER 10001:10001
ENTRYPOINT ["etch-mcp"]

FROM docker.io/library/debian:bookworm-slim AS backend
RUN apt-get update && apt-get install -y --no-install-recommends curl libjemalloc2 && \
    rm -rf /var/lib/apt/lists/* && install -d -o 10001 -g 10001 /data
WORKDIR /app
COPY --from=build /src/target/release/etch-server /usr/local/bin/etch-server
ENV ETCH_PROFILE=/data
# Purge unused pages even when the last editor disconnects and allocations stop.
ENV LD_PRELOAD=libjemalloc.so.2 MALLOC_CONF=background_thread:true,dirty_decay_ms:1000,muzzy_decay_ms:0
USER 10001:10001
ENTRYPOINT ["etch-server"]
