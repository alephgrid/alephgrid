# syntax=docker/dockerfile:1
#
# Three stages: the web UI (Node), the server binary with the UI embedded (Rust), and a small
# runtime image that runs it as a non-root user with its data in a volume.
#
#   docker build -t alephgrid .
#   docker run -p 127.0.0.1:7878:7878 -v alephgrid-data:/data -v alephgrid-backups:/backups \
#     -e ALEPHGRID_BACKUP_DIR=/backups -e ALEPHGRID_BACKUP_EVERY=6h alephgrid
#
# docker-compose.yml does the same with health checks; docs/OPERATIONS.md has the details.

FROM node:22-bookworm-slim AS web
WORKDIR /src/web
COPY web/package.json web/package-lock.json* ./
RUN npm ci
COPY web/ ./
COPY crates/alephgrid-core/data/ /src/crates/alephgrid-core/data/
RUN npm run build

FROM rust:1.97-bookworm AS server
WORKDIR /src
COPY Cargo.toml Cargo.lock* rust-toolchain.toml ./
COPY crates ./crates
COPY vendor ./vendor
COPY --from=web /src/web/dist ./web/dist
RUN cargo build --release --locked -p alephgrid-server

FROM debian:bookworm-slim
# The server runs as alephgrid (uid and gid 10001), never root. /data and /backups are created
# and owned by it, so new named volumes mounted there are writable; a bind-mounted host
# directory must be owned by 10001 (chown -R 10001:10001 DIR), see docs/OPERATIONS.md.
# /backups is for scheduled backups (ALEPHGRID_BACKUP_DIR=/backups, ALEPHGRID_BACKUP_EVERY)
# and offline ones (--backup-to /backups/...); it is not a volume unless one is mounted.
LABEL org.opencontainers.image.title="Alephgrid" \
      org.opencontainers.image.source="https://github.com/alephgrid/alephgrid" \
      org.opencontainers.image.licenses="Apache-2.0" \
      io.modelcontextprotocol.server.name="dev.alephgrid/alephgrid"
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 alephgrid \
    && useradd --system --create-home --uid 10001 --gid alephgrid alephgrid \
    && mkdir -p /data /backups && chown alephgrid:alephgrid /data /backups
COPY --from=server /src/target/release/alephgrid /usr/local/bin/alephgrid
COPY LICENSE NOTICE THIRD-PARTY-NOTICES.md /usr/share/doc/alephgrid/
USER alephgrid
WORKDIR /home/alephgrid
ENV ALEPHGRID_HOST=0.0.0.0 \
    ALEPHGRID_PORT=7878 \
    ALEPHGRID_AUTH=accounts \
    ALEPHGRID_DATA_DIR=/data
VOLUME ["/data"]
EXPOSE 7878
# GET /readyz through the binary itself (the image has no curl).
HEALTHCHECK --interval=30s --timeout=10s --start-period=60s --retries=3 CMD ["alephgrid", "health"]
ENTRYPOINT ["alephgrid"]
