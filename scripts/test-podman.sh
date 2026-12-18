#!/usr/bin/env bash
set -Eeuo pipefail

root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)"
project="porcula-podman-test"
export PORCULA_IMAGE="porcula:podman-test"
export PORCULA_PORT="${PORCULA_PORT:-8083}"
export DOCKER_CONTEXT="${PORCULA_DOCKER_CONTEXT:-podman}"
unset DOCKER_HOST

usage() {
    cat <<'EOF'
Usage: scripts/test-podman.sh [--stop | --clean | --help]

Without arguments, rebuild and start an isolated local test service.
Each run removes the porcula-podman-test project's containers and volumes.
--stop   Stop the service and preserve its test data.
--clean  Remove the project's containers, network and test volumes.
PORCULA_PORT changes the localhost port (default: 8083).
PORCULA_DOCKER_CONTEXT selects the Podman Docker context (default: podman).
EOF
}

action="${1:-start}"
if [[ $# -gt 1 ]]; then
    usage >&2
    exit 2
fi
case "$action" in
    start|--stop|--clean) ;;
    --help|-h) usage; exit 0 ;;
    *) usage >&2; exit 2 ;;
esac

for cmd in docker podman curl; do
    if ! command -v "$cmd" >/dev/null 2>&1; then
        echo "Missing required command: $cmd" >&2
        exit 1
    fi
done
if command -v docker-compose >/dev/null 2>&1; then
    compose_cmd=(docker-compose)
elif docker compose version >/dev/null 2>&1; then
    compose_cmd=(docker compose)
else
    echo "Docker Compose is required." >&2
    exit 1
fi
compose() {
    "${compose_cmd[@]}" -p "$project" -f "$root/docker-compose.yml" "$@"
}

if [[ "$(uname -s)" == "Darwin" ]]; then
    machine_state="$(podman machine inspect --format '{{.State}}')" || {
        echo "Podman machine is not configured." >&2
        exit 1
    }
    if [[ "$machine_state" == "stopped" ]]; then
        echo "Starting Podman machine..."
        podman machine start
    elif [[ "$machine_state" != "running" ]]; then
        echo "Podman machine is not ready: $machine_state" >&2
        exit 1
    fi
fi
if ! docker context inspect "$DOCKER_CONTEXT" >/dev/null 2>&1; then
    echo "Docker context '$DOCKER_CONTEXT' is not configured for Podman." >&2
    exit 1
fi
if ! docker info >/dev/null 2>&1; then
    echo "Cannot connect to Podman using Docker context '$DOCKER_CONTEXT'." >&2
    exit 1
fi

case "$action" in
    --stop) compose stop; exit ;;
    --clean) compose down --volumes --remove-orphans; exit ;;
esac

if [[ ! "$PORCULA_PORT" =~ ^[1-9][0-9]{0,4}$ ]] || (( PORCULA_PORT > 65535 )); then
    echo "PORCULA_PORT must be between 1 and 65535." >&2
    exit 1
fi
if [[ ! -d "$root/testing_data" ]] || [[ -z "$(find "$root/testing_data" -maxdepth 1 -type f -iname '*.zip' -print -quit)" ]]; then
    echo "No ZIP archives found in $root/testing_data." >&2
    exit 1
fi

on_error() {
    local status=$?
    trap - ERR
    echo "Test startup failed (exit $status). Project: $project" >&2
    compose ps -a >&2 || true
    compose logs --tail 50 app >&2 || true
    echo "Test volumes are preserved for diagnosis; use --clean to remove them." >&2
    exit "$status"
}
trap on_error ERR

echo "Building $PORCULA_IMAGE using Podman context $DOCKER_CONTEXT..."
compose build app
echo "Recreating only the $project test project and its volumes..."
compose down --volumes --remove-orphans
compose create test-data-loader
compose cp "$root/testing_data/." test-data-loader:/books
compose run --rm --no-deps test-data-loader
compose rm -f test-data-loader
echo "Indexing test archives..."
compose run --rm --no-deps indexer
compose up -d --no-build app

base_url="http://127.0.0.1:$PORCULA_PORT"
ready=false
for ((attempt = 1; attempt <= 30; attempt++)); do
    if curl --silent --fail --connect-timeout 2 --max-time 4 \
        --output /dev/null "$base_url/porcula/home.html"; then
        ready=true
        break
    fi
    sleep 1
done
if [[ "$ready" != true ]]; then
    echo "Web interface did not become ready at $base_url." >&2
    false
fi
curl --silent --show-error --fail --max-time 10 --output /dev/null "$base_url/porcula/opds"
echo
echo "Service: $base_url/porcula/home.html"
echo "OPDS:    $base_url/porcula/opds"
echo "Project: $project (context: $DOCKER_CONTEXT, image: $PORCULA_IMAGE)"
echo "Index information:"
curl --silent --show-error --fail --max-time 10 "$base_url/porcula/index/info"
echo
echo "Container status:"
compose ps -a
echo "Recent server logs:"
compose logs --tail 20 app
echo "Stop:  $0 --stop"
echo "Clean: $0 --clean"
