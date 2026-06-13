# Multi-stage build for the intraday-algo Rust API + CLI.
FROM rust:1.96-slim AS build
WORKDIR /app
COPY . .
RUN cargo build --release -p iserver -p icli

FROM debian:bookworm-slim
RUN useradd -m app
COPY --from=build /app/target/release/iserver /usr/local/bin/iserver
COPY --from=build /app/target/release/intraday /usr/local/bin/intraday
ENV INTRADAY_DATA_DIR=/data/intraday \
    INTRADAY_PORT=8200 \
    INTRADAY_GATE_MB=3000 \
    RUST_LOG=info
USER app
EXPOSE 8200
CMD ["iserver"]
