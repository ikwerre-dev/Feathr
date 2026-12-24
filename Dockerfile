# The demo website and the API in one container. Settings (environment):
#   PORT              port to listen on (7070)
#   RATE_LIMIT        requests per visitor and minute (30)
#   LIVE_PER_DAY      seconds of live view per visitor and day (30)
#   CONCURRENCY       pages in flight at once (8)
#   CLIENT_IP_HEADER  header your host puts the visitor's address in. Only
#                     name one the host always sets itself.
FROM node:22-slim AS web
WORKDIR /web
COPY frontend/package.json frontend/package-lock.json ./
RUN npm ci
COPY frontend/ ./
RUN npm run build

FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p headless-chicken-cli \
    && cp target/release/headless-chicken /usr/local/bin/

FROM docker.io/library/debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends fonts-dejavu-core fonts-noto-core fonts-noto-cjk \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system chicken
COPY --from=build /usr/local/bin/headless-chicken /usr/local/bin/
COPY --from=web /web/dist /srv/web
USER chicken
EXPOSE 7070
CMD ["sh", "-c", "exec headless-chicken serve --addr \"0.0.0.0:${PORT:-7070}\" --web-dir /srv/web --block-private --rate-limit \"${RATE_LIMIT:-30}\" --live-per-day \"${LIVE_PER_DAY:-30}\" --concurrency \"${CONCURRENCY:-8}\" ${CLIENT_IP_HEADER:+--client-ip-header \"$CLIENT_IP_HEADER\"}"]
