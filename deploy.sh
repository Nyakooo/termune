#!/bin/sh
set -eu

root=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
compose() {
    docker compose --project-directory "$root/deploy/lx-proxy" \
        -f "$root/deploy/lx-proxy/compose.yaml" "$@"
}

case "${1:-pull}" in
    pull)
        compose pull
        compose up -d --no-build --pull never
        ;;
    --build)
        compose build --pull
        compose up -d --no-build --pull never --force-recreate
        docker image prune --force --filter 'label=org.opencontainers.image.title=termune-lx-proxy'
        ;;
    *)
        echo "Usage: $0 [pull|--build]" >&2
        exit 2
        ;;
esac
