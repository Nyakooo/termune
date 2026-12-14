#!/bin/sh
set -eu

root=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
compose() {
    docker compose --project-directory "$root/deploy/lx-proxy" \
        -f "$root/deploy/lx-proxy/compose.yaml" "$@"
}

if [ "$#" -ne 0 ]; then
    echo "Usage: $0" >&2
    exit 2
fi

compose pull

if ! compose up -d --no-build --pull never --wait --wait-timeout 60; then
    echo 'Proxy startup failed. Skipping image cleanup.' >&2
    compose logs --tail 50 proxy >&2 || true
    exit 1
fi

docker image rm termune-lx-proxy:rollback 2>/dev/null || true
docker image prune --force --filter 'label=org.opencontainers.image.title=termune-lx-proxy'

# Older GHCR images may have a repository reference but no project label.
dangling=$(docker image ls --filter dangling=true --no-trunc --format '{{.Repository}} {{.ID}}')
printf '%s\n' "$dangling" | while read -r repository image; do
    if [ "$repository" = 'ghcr.io/nyakooo/termune-lx-proxy' ]; then
        docker image rm "$image" || true
    fi
done
