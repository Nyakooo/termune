FROM --platform=$BUILDPLATFORM golang:1.26-alpine AS frontend
ARG TARGETOS
ARG TARGETARCH
WORKDIR /src
COPY deploy/lx-proxy/go.mod deploy/lx-proxy/main.go deploy/lx-proxy/admin.html ./
RUN CGO_ENABLED=0 GOOS=$TARGETOS GOARCH=$TARGETARCH go build -trimpath -ldflags="-s -w" -o /lx-proxy .

FROM rust:1.93-bookworm AS engine
ARG TARGETARCH
RUN apt-get update && apt-get install -y --no-install-recommends \
    cmake pkg-config libasound2-dev libdbus-1-dev && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY Cargo.toml Cargo.lock build.rs ./
COPY src ./src
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,id=termune-engine-${TARGETARCH},target=/src/target,sharing=locked \
    cargo clean --release -p termune && \
    cargo build --locked --release --bin termune && cp target/release/termune /termune-engine

FROM debian:bookworm-slim
LABEL org.opencontainers.image.title="termune-lx-proxy"
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates iproute2 libasound2 && rm -rf /var/lib/apt/lists/*
COPY --from=frontend /lx-proxy /usr/local/bin/lx-proxy
COPY --from=engine /termune-engine /usr/local/bin/termune
RUN mkdir /data
ENTRYPOINT ["/usr/local/bin/lx-proxy"]
