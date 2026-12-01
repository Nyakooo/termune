FROM --platform=$BUILDPLATFORM golang:1.26-alpine AS build
ARG TARGETOS
ARG TARGETARCH
WORKDIR /src
COPY go.mod main.go admin.html ./
RUN CGO_ENABLED=0 GOOS=$TARGETOS GOARCH=$TARGETARCH go build -trimpath -ldflags="-s -w" -o /lx-proxy .

FROM alpine:3.23
LABEL org.opencontainers.image.title="termune-lx-proxy"
RUN apk add --no-cache iproute2-tc
COPY --from=build /lx-proxy /usr/local/bin/lx-proxy
RUN mkdir /data
ENTRYPOINT ["/usr/local/bin/lx-proxy"]
