FROM --platform=$BUILDPLATFORM golang:1.26-alpine AS build
ARG TARGETOS
ARG TARGETARCH
WORKDIR /src
COPY go.mod go.sum ./
RUN go mod download
COPY main.go engine.go catalog.go api.go playlists.go admin.html bridge.js ./
RUN CGO_ENABLED=0 GOOS=$TARGETOS GOARCH=$TARGETARCH go build -trimpath -ldflags="-s -w" -o /lx-proxy .

FROM alpine:3.23
LABEL org.opencontainers.image.title="termune-lx-proxy"
RUN apk add --no-cache ca-certificates iproute2-tc
COPY --from=build /lx-proxy /usr/local/bin/lx-proxy
RUN mkdir /data
ENTRYPOINT ["/usr/local/bin/lx-proxy"]
