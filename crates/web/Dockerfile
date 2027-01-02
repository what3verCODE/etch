FROM docker.io/library/rust:1.101-bookworm AS build
WORKDIR /src
RUN rustup target add wasm32-unknown-unknown && cargo install --locked wasm-bindgen-cli --version 0.2.132
COPY Cargo.toml Cargo.lock ./
COPY src src
COPY tooling/xtask tooling/xtask
COPY crates crates
RUN cargo build --locked --release -p etch-web --target wasm32-unknown-unknown && \
    wasm-bindgen --target web --out-dir /web --out-name etch target/wasm32-unknown-unknown/release/etch_web.wasm

FROM docker.io/library/nginx:alpine
COPY --from=build /web /usr/share/nginx/html
COPY crates/web/static /usr/share/nginx/html
COPY crates/web/nginx.conf /etc/nginx/conf.d/default.conf
