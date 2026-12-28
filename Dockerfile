# doktype single-binary image.
#
# Multi-stage: Node builds the Desk SPA (embedded via include_dir!), Rust
# builds the stripped musl-static binary (vendored-desk off), and the
# runtime stage is scratch + the binary + config — no shell, no libc.
#
#   docker build -t doktype .
#   docker run -p 8080:5150 -v doktype-data:/data doktype
#
# Configuration via env: PORT, BINDING, DOKTYPE_DB, DATABASE_URL,
# DOKTYPE_ADMIN_EMAIL / DOKTYPE_ADMIN_PASSWORD (first boot),
# DOKTYPE_PASSWORD_KEY, DOKTYPE_BACKUP_ENCRYPTION_KEY, DOKTYPE_SENTRY_DSN.

FROM node:24-alpine AS web
WORKDIR /build/web
COPY web/package.json web/package-lock.json ./
RUN npm ci
COPY web/ ./
RUN npm run build

FROM rust:1-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY . .
COPY --from=web /build/web/dist ./web/dist
RUN --mount=type=cache,target=/root/.cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked --no-default-features --features full \
        --target x86_64-unknown-linux-musl --bin doktype-cli \
    && cp target/x86_64-unknown-linux-musl/release/doktype-cli /doktype-cli

FROM scratch
COPY --from=build /doktype-cli /doktype-cli
COPY config/ /config/
WORKDIR /data
ENV DOKTYPE_DB=/data/doktype.db \
    DATABASE_URL="sqlite:///data/app.sqlite?mode=rwc" \
    BINDING=0.0.0.0 \
    PORT=5150
EXPOSE 5150
ENTRYPOINT ["/doktype-cli", "start"]
