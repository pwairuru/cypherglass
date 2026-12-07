FROM rust:1-slim-bookworm AS builder
WORKDIR /src
# Workspace manifests first for layer caching (scheduler shares the root lockfile).
COPY Cargo.toml Cargo.lock ./
COPY backend-rs/Cargo.toml ./backend-rs/Cargo.toml
COPY decoder/Cargo.toml ./decoder/Cargo.toml
COPY decoder/Cargo.lock ./decoder/Cargo.lock
COPY scheduler/Cargo.toml ./scheduler/Cargo.toml
RUN mkdir -p backend-rs/src decoder/src scheduler/src && \
    cargo fetch || true
COPY backend-rs ./backend-rs
COPY decoder ./decoder
COPY scheduler ./scheduler
RUN cargo build --release --locked -p scheduler && \
    cp target/release/scheduler /scheduler

FROM debian:12-slim
RUN apt-get update && apt-get install -y ca-certificates && rm -rf /var/lib/apt/lists/* && \
    useradd -m -u 10001 appuser
COPY --from=builder /scheduler /usr/local/bin/scheduler
USER appuser
# Bare invocation runs the serve loop (see scheduler/src/main.rs: no args = Serve).
CMD ["/usr/local/bin/scheduler"]
