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
RUN apt-get update && apt-get install -y --no-install-recommends fonts-dejavu-core curl && \
    mkdir -p /data/fonts && cp /usr/share/fonts/truetype/dejavu/DejaVuSans*.ttf /data/fonts/ && \
    chown -R 10001:10001 /data
WORKDIR /app
COPY --from=build /src/target/release/etch-server /usr/local/bin/etch-server
ENV ETCH_PROFILE=/data
USER 10001:10001
ENTRYPOINT ["etch-server"]
