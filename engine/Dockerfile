FROM rust:1-bookworm AS builder
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo build --locked --release --bin engine

FROM debian:bookworm-slim
WORKDIR /app
COPY --from=builder /app/target/release/engine .
CMD ["./engine"]
