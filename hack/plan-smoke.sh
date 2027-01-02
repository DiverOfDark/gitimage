#!/usr/bin/env bash
# Builds detection fixtures the way a build Job does without a Dockerfile, and runs the result.
# For each fixture:
#   1. `gitimage plan` detects it and writes the build graph and the image config;
#   2. the chart's BuildKit image builds it with stock buildctl (the graph on stdin, no
#      frontend), through the same shell wrapper as the Job, and pushes to a throwaway registry;
#   3. the image must start and answer on the port detection found.
#
#   hack/plan-smoke.sh                     # rust-cargo node-npm python-pip
#   hack/plan-smoke.sh go-mod java-maven   # any of crates/peelbox-pipeline/tests/fixtures/*/
#   hack/plan-smoke.sh ~/src/my-app        # or any directory
#   KEEP=1 hack/plan-smoke.sh              # leave the registry and the network up afterwards
#
# Needs docker, jq and curl. Pulls base images and packages from the internet.
set -euo pipefail
cd "$(dirname "$0")/.."

FIXTURES=crates/peelbox-pipeline/tests/fixtures
NETWORK=gitimage-plan-smoke
REGISTRY=plan-smoke-registry
APP=plan-smoke-app
REGISTRY_PORT=${REGISTRY_PORT:-5005}
APP_PORT=${APP_PORT:-18080}
DH=${E2E_DOCKERHUB_PREFIX:-docker.io/}
REGISTRY_IMAGE=${REGISTRY_IMAGE:-${DH}library/registry:3}
# The rootless BuildKit image the chart ships.
BUILDKIT_IMAGE=${BUILDKIT_IMAGE:-$(sed -n 's/^  image: \(moby\/buildkit:.*-rootless\)$/\1/p' charts/gitimage/values.yaml)}
META=/etc/gitimage/meta

[ $# -gt 0 ] || set -- rust-cargo node-npm python-pip

GITIMAGE=${GITIMAGE_BIN:-}
if [ -z "$GITIMAGE" ]; then
  cargo build --quiet -p gitimage
  GITIMAGE=target/debug/gitimage
fi

cleanup() {
  docker rm -f "$APP" >/dev/null 2>&1 || true
  [ -n "${KEEP:-}" ] && return
  docker rm -f "$REGISTRY" >/dev/null 2>&1 || true
  docker network rm "$NETWORK" >/dev/null 2>&1 || true
}
trap cleanup EXIT

docker network inspect "$NETWORK" >/dev/null 2>&1 || docker network create "$NETWORK" >/dev/null
if [ -z "$(docker ps -q -f name="^${REGISTRY}$")" ]; then
  docker rm -f "$REGISTRY" >/dev/null 2>&1 || true
  docker run -d --name "$REGISTRY" --network "$NETWORK" -p "127.0.0.1:$REGISTRY_PORT:5000" \
    "$REGISTRY_IMAGE" >/dev/null
fi

# What the Job's BuildKit container runs (`planned_build_wrapper` in job.rs): append the
# planned `--output` attributes to the controller's and feed the planned graph to buildctl's
# stdin.
# shellcheck disable=SC2016
WRAPPER='{ read -r a || [ -n "$a" ]; } < '"$META"'/output-attrs && exec "$0" "$@" "--output=$GITIMAGE_OUTPUT,$a" < '"$META"'/llb.pb'

failed=()
for name in "$@"; do
  if [ -d "$name" ]; then
    fixture=$(cd "$name" && pwd)
    name=$(basename "$fixture")
  else
    fixture=$(find "$PWD/$FIXTURES" -mindepth 2 -maxdepth 2 -type d -name "$name" | head -1)
    [ -n "$fixture" ] || { echo "no directory or fixture named $name" >&2; exit 2; }
  fi
  meta="$PWD/target/plan-smoke/$name"
  rm -rf "$meta" && mkdir -p "$meta"
  echo "=== $name: plan"
  # As `gitimage clone` would: the commit's time, which becomes the image's timestamp.
  date +%s > "$meta/commit-time"
  "$GITIMAGE" --log-format text --log-level warn plan \
    --context-dir "$fixture" --meta-dir "$meta" --termination-log "$meta/termination-log" \
    --cache-namespace "smoke/$name" --label "org.opencontainers.image.revision=smoke"
  echo "    $(cat "$meta/termination-log")"

  echo "=== $name: build ($BUILDKIT_IMAGE)"
  image="smoke/$name:test"
  if ! docker run --rm --network "$NETWORK" \
      --security-opt seccomp=unconfined --security-opt apparmor=unconfined \
      --security-opt label=disable -e BUILDKITD_FLAGS=--oci-worker-no-process-sandbox \
      -e "GITIMAGE_OUTPUT=type=image,name=$REGISTRY:5000/$image,push=true,oci-mediatypes=true,registry.insecure=true" \
      -v "$fixture:/workspace:ro" -v "$meta:$META:ro" \
      --entrypoint sh "$BUILDKIT_IMAGE" -c "$WRAPPER" buildctl-daemonless.sh \
      build --local=context=/workspace --progress=plain > "$meta/build.log" 2>&1; then
    tail -30 "$meta/build.log"
    echo "FAILED $name: build (log: $meta/build.log)"
    failed+=("$name")
    continue
  fi

  echo "=== $name: run"
  port=$(jq -r '.build.runtime.ports[0] // empty' "$meta/plan.json")
  health=$(jq -r '.build.runtime.health.endpoint // "/"' "$meta/plan.json")
  docker pull -q "127.0.0.1:$REGISTRY_PORT/$image" >/dev/null
  docker rm -f "$APP" >/dev/null 2>&1 || true
  if [ -z "$port" ]; then
    # Not a server: it must run to completion.
    if docker run --name "$APP" "127.0.0.1:$REGISTRY_PORT/$image" > "$meta/run.log" 2>&1; then
      echo "ok $name: exited 0"
    else
      tail -20 "$meta/run.log"; echo "FAILED $name: run"; failed+=("$name")
    fi
    continue
  fi
  docker run -d --name "$APP" -p "127.0.0.1:$APP_PORT:$port" "127.0.0.1:$REGISTRY_PORT/$image" >/dev/null
  status=000
  for _ in $(seq 1 60); do
    status=$(curl -s -o /dev/null -w '%{http_code}' "http://127.0.0.1:$APP_PORT$health" || true)
    [ "$status" != 000 ] && break
    [ -n "$(docker ps -q -f name="^${APP}$")" ] || break
    sleep 1
  done
  if [ "$status" -ge 200 ] && [ "$status" -lt 400 ]; then
    echo "ok $name: GET $health on port $port -> $status"
  else
    docker logs "$APP" 2>&1 | tail -20
    echo "FAILED $name: GET $health on port $port -> $status"
    failed+=("$name")
  fi
  docker rm -f "$APP" >/dev/null 2>&1 || true
done

if [ ${#failed[@]} -gt 0 ]; then
  echo "failed: ${failed[*]}"
  exit 1
fi
echo "all passed: $*"
