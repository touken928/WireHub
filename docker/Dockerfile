# syntax=docker/dockerfile:1
FROM --platform=$BUILDPLATFORM node:22-bookworm-slim AS frontend
WORKDIR /app/frontend
RUN corepack enable && corepack prepare pnpm@9.15.9 --activate
COPY frontend/package.json frontend/pnpm-lock.yaml frontend/pnpm-workspace.yaml ./
RUN pnpm install --frozen-lockfile
COPY api/openapi.json /app/api/openapi.json
COPY frontend/ ./
RUN pnpm build

FROM rust:1-bookworm AS backend
WORKDIR /app
ARG WIREHUB_BUILD_ID=unknown
ENV WIREHUB_BUILD_ID=$WIREHUB_BUILD_ID
RUN apt-get update && apt-get install -y --no-install-recommends musl-tools \
    && rm -rf /var/lib/apt/lists/* \
    && rustup target add "$(uname -m)-unknown-linux-musl"
COPY Cargo.toml Cargo.lock build.rs ./
COPY src/ ./src/
COPY --from=frontend /app/frontend/dist ./frontend/dist
RUN TARGET="$(uname -m)-unknown-linux-musl" \
    CC_x86_64_unknown_linux_musl=musl-gcc \
    CC_aarch64_unknown_linux_musl=musl-gcc \
    cargo build --release --locked --target "$TARGET" \
    && install -m 0755 "target/${TARGET}/release/wirehub" /usr/local/bin/wirehub \
    && install -d -m 0755 /rootfs/data

FROM gcr.io/distroless/static-debian12:nonroot AS runtime-base
USER 65532:65532
WORKDIR /data
ENV WIREHUB_PORT=51820 \
    WIREHUB_HTTP_BIND=0.0.0.0 \
    WIREHUB_DB=/data/wirehub.sqlite3 \
    WIREHUB_HUB_KEY=/data/wirehub.key
VOLUME /data
EXPOSE 51820/tcp 51820/udp
ENTRYPOINT ["/usr/local/bin/wirehub"]

FROM runtime-base AS prebuilt
ARG TARGETARCH
COPY --chown=65532:65532 rootfs /
COPY --chmod=0755 wirehub-linux-${TARGETARCH} /usr/local/bin/wirehub

FROM runtime-base AS source
COPY --from=backend --chown=65532:65532 /rootfs /
COPY --from=backend /usr/local/bin/wirehub /usr/local/bin/wirehub
