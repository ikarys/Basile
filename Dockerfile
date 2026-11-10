# syntax=docker/dockerfile:1
# Keep Node out of the runtime image.
FROM node:24-bookworm-slim AS web
WORKDIR /app/web
# Install dependencies before sources so unchanged manifests reuse cache.
COPY web/package.json web/package-lock.json ./
RUN npm ci
COPY web/ ./
RUN npm run build

# Use a stable Rust toolchain for reproducible server builds.
FROM rust:1-bookworm AS build
WORKDIR /app
# Install rango before copying sources so the CLI layer is cached independently.
RUN cargo install --locked --git https://github.com/ikarys/rango-orm --tag v0.1.1 rango-orm-cli \
    && cp /usr/local/cargo/bin/rango /app/rango
# Copy manifests first to maximize Cargo layer cache hits.
COPY Cargo.toml Cargo.lock ./
COPY crates/ ./crates/
# Cache mounts keep build artifacts out of the image while speeding rebuilds.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/app/target \
    cargo build --release --locked -p alert-sleuth-server \
    && cp /app/target/release/alert-sleuth /app/alert-sleuth

# Use a minimal runtime to reduce attack surface.
FROM gcr.io/distroless/cc-debian12:nonroot
LABEL org.opencontainers.image.source="https://github.com/ikarys/alert-sleuth" \
      org.opencontainers.image.licenses="MIT OR Apache-2.0"
WORKDIR /app
COPY --from=build /app/alert-sleuth /app/alert-sleuth
COPY --from=build /app/rango /app/rango
COPY --from=build /app/crates/store/migrations /app/migrations
COPY --from=web /app/web/dist /app/web
ENV WEB_DIR=/app/web \
    BIND_ADDR=0.0.0.0:8080
USER nonroot:nonroot
EXPOSE 8080
ENTRYPOINT ["/app/alert-sleuth"]
