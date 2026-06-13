# Multi-stage build: React UI + Rust API/CLI, served by one binary on :8200.
FROM node:22-slim AS ui
WORKDIR /ui
COPY frontend/package*.json ./
RUN npm install
COPY frontend/ ./
RUN npm run build

FROM rust:1.96-slim AS build
WORKDIR /app
COPY . .
RUN cargo build --release -p iserver -p icli

FROM debian:bookworm-slim
RUN useradd -m app
COPY --from=build /app/target/release/iserver /usr/local/bin/iserver
COPY --from=build /app/target/release/intraday /usr/local/bin/intraday
COPY --from=ui /ui/dist /app/frontend/dist
ENV INTRADAY_DATA_DIR=/data/intraday \
    INTRADAY_PORT=8200 \
    INTRADAY_GATE_MB=3000 \
    INTRADAY_UI_DIR=/app/frontend/dist \
    RUST_LOG=info
WORKDIR /app
USER app
EXPOSE 8200
# iserver serves the UI + API on one port. Migrate on the host (GVFS share is
# host-only) into /data/intraday, which this container mounts read-only.
CMD ["iserver"]
