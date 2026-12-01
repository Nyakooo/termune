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
        ;;
    *)
        echo "Usage: $0 [pull|--build]" >&2
        exit 2
        ;;
esac

docker image prune --force --filter 'label=org.opencontainers.image.title=termune-lx-proxy'

# Older GHCR images may have a repository reference but no project label.
dangling=$(docker image ls --filter dangling=true --no-trunc --format '{{.Repository}} {{.ID}}')
printf '%s\n' "$dangling" | while read -r repository image; do
    if [ "$repository" = 'ghcr.io/nyakooo/termune-lx-proxy' ]; then
        docker image rm "$image" || true
    fi
done
