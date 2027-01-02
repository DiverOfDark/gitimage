#!/usr/bin/env bash
# Builds detection fixtures the way a build Job does with `builder: detect`, and runs the
# result. For each service of each fixture:
#   1. `gitimage plan` detects it and writes the build graph and the image config;
#   2. the chart's BuildKit image builds it with stock buildctl (the graph on stdin, no
#      frontend), through the Job's shell wrapper, and pushes to a throwaway registry;
#   3. the image is run and checked:
#        expected_output[_<service>].txt  it runs to completion and prints that text
#        expected_log.txt                 it keeps running and logs that text
#        otherwise                        it answers HTTP on the detected port
#      (a service with none of these is built and only started).
#
#   hack/plan-smoke.sh                     # rust-cargo node-npm python-pip, about 3 minutes
#   hack/plan-smoke.sh go-mod java-maven   # any of crates/peelbox-pipeline/tests/fixtures/*/
#   hack/plan-smoke.sh ~/src/my-app        # or any directory
#   hack/plan-smoke.sh railpack/go-mod     # an example fetched by hack/fetch-compat-fixtures.sh
#   hack/plan-smoke.sh --known-good        # the fixtures in hack/plan-smoke.known-good
#   hack/plan-smoke.sh --all               # every fixture detection has a snapshot for
#   hack/plan-smoke.sh --compat            # every fetched example with a compat snapshot
#   KEEP=1 hack/plan-smoke.sh              # leave the registry, network and BuildKit state up
#   ATTEST=1 hack/plan-smoke.sh            # with SBOM and provenance; each push must carry them
#
# Results go to target/plan-smoke/results.tsv; each service's logs are next to it.
# Needs docker, jq and curl. Pulls base images and packages from the internet.
set -euo pipefail
cd "$(dirname "$0")/.."

FIXTURES=crates/peelbox-pipeline/tests/fixtures
COMPAT=crates/peelbox-pipeline/tests/compat-snapshots
EXTERNAL=target/external
KNOWN_GOOD=hack/plan-smoke.known-good
# Two runs at once need different names and ports: SMOKE_NAME, REGISTRY_PORT, APP_PORT.
SMOKE_NAME=${SMOKE_NAME:-plan-smoke}
NETWORK=gitimage-$SMOKE_NAME
REGISTRY=$SMOKE_NAME-registry
STATE=$SMOKE_NAME-buildkit
APP=$SMOKE_NAME-app
REGISTRY_PORT=${REGISTRY_PORT:-5005}
APP_PORT=${APP_PORT:-18080}
DH=${E2E_DOCKERHUB_PREFIX:-docker.io/}
REGISTRY_IMAGE=${REGISTRY_IMAGE:-${DH}library/registry:3}
# The rootless BuildKit image the chart ships.
BUILDKIT_IMAGE=${BUILDKIT_IMAGE:-$(sed -n 's/^  image: \(moby\/buildkit:.*-rootless\)$/\1/p' charts/gitimage/values.yaml)}
META=/etc/gitimage/meta
OUT="$PWD/target/$SMOKE_NAME"

case "${1:-}" in
  --all)
    set --
    for snapshot in "$FIXTURES"/*/*/universalbuild.json; do
      set -- "$@" "$(basename "$(dirname "$snapshot")")"
    done ;;
  --compat)
    set --
    for snapshot in "$COMPAT"/*/*/universalbuild.json; do
      example=${snapshot#"$COMPAT"/}
      example=${example%/universalbuild.json}
      # `[]`: detection finds nothing in that example.
      [ "$(jq 'length' "$snapshot")" -gt 0 ] && [ -d "$EXTERNAL/${example%%/*}/examples/${example#*/}" ] \
        && set -- "$@" "$example"
    done
    [ $# -gt 0 ] || { echo "no examples under $EXTERNAL: run hack/fetch-compat-fixtures.sh" >&2; exit 2; } ;;
  --known-good)
    # shellcheck disable=SC2046
    set -- $(grep -v '^#' "$KNOWN_GOOD") ;;
  "") set -- rust-cargo node-npm python-pip ;;
esac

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
  docker volume rm "$STATE" >/dev/null 2>&1 || true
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

mkdir -p "$OUT"
results="$OUT/results.tsv"
printf 'fixture\tservice\tdetected\tresult\tseconds\n' > "$results"
failed=0

# check <meta> <image> <dir with the expected_* files> <service>: runs the image; prints the
# result line.
check() {
  local meta=$1 image=$2 expect=$3 service=$4 expected="" mode=port
  if [ -f "$expect/expected_output_$service.txt" ]; then
    expected=$(cat "$expect/expected_output_$service.txt"); mode=output
  elif [ -f "$expect/expected_output.txt" ]; then
    expected=$(cat "$expect/expected_output.txt"); mode=output
  elif [ -f "$expect/expected_log.txt" ]; then
    expected=$(cat "$expect/expected_log.txt"); mode=log
  fi
  # Trimmed, like the text it is looked for in.
  expected=$(printf '%s' "$expected" | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//')
  local port health
  port=$(jq -r '.build.runtime.ports[0] // empty' "$meta/plan.json")
  health=$(jq -r '.build.runtime.health.endpoint // "/"' "$meta/plan.json")
  docker pull -q "$image" >/dev/null
  docker rm -f "$APP" >/dev/null 2>&1 || true

  if [ "$mode" = output ]; then
    if ! timeout 120 docker run --name "$APP" "$image" > "$meta/run.log" 2>&1; then
      echo "FAILED: exited non-zero (expected to print: $expected)"; return 1
    fi
    grep -qF -- "$expected" "$meta/run.log" && { echo "ok: printed the expected output"; return 0; }
    echo "FAILED: output lacks: $expected"; return 1
  fi

  docker run -d --name "$APP" ${port:+-p "127.0.0.1:$APP_PORT:$port"} "$image" >/dev/null
  local status=000 i
  for i in $(seq 1 60); do
    docker logs "$APP" > "$meta/run.log" 2>&1 || true
    if [ "$mode" = log ]; then
      grep -qF -- "$expected" "$meta/run.log" && { echo "ok: logged the expected text"; return 0; }
    elif [ -n "$port" ]; then
      status=$(curl -s -o /dev/null -m 5 -w '%{http_code}' "http://127.0.0.1:$APP_PORT$health" || true)
      [ "$status" != 000 ] && break
    elif [ "$i" -ge 5 ]; then
      break
    fi
    [ -n "$(docker ps -q -f name="^${APP}$")" ] || break
    sleep 1
  done
  if [ "$mode" = log ]; then
    echo "FAILED: log lacks: $expected"; return 1
  elif [ -z "$port" ]; then
    # Nothing says what it should do: it must at least not crash on start.
    [ -n "$(docker ps -q -f name="^${APP}$")" ] && { echo "ok: started (no port or expected output to check)"; return 0; }
    [ "$(docker inspect -f '{{.State.ExitCode}}' "$APP")" = 0 ] && { echo "ok: exited 0 (no port or expected output to check)"; return 0; }
    echo "FAILED: exited non-zero on start"; return 1
  elif [ "$status" -ge 200 ] && [ "$status" -lt 400 ]; then
    echo "ok: GET $health on port $port -> $status"; return 0
  fi
  echo "FAILED: GET $health on port $port -> $status"; return 1
}

for name in "$@"; do
  # fixture: the repository to build. expect: where its snapshot and expected_* files are.
  expect=""
  if [ -d "$name" ]; then
    fixture=$(cd "$name" && pwd)
    name=$(basename "$fixture")
  elif [ "$name" != "${name#*/}" ] && [ -d "$EXTERNAL/${name%%/*}/examples/${name#*/}" ]; then
    fixture="$PWD/$EXTERNAL/${name%%/*}/examples/${name#*/}"
    expect="$PWD/$COMPAT/$name"
    name=${name%%/*}-${name#*/}
  else
    fixture=$(find "$PWD/$FIXTURES" -mindepth 2 -maxdepth 2 -type d -name "$name" | head -1)
    [ -n "$fixture" ] || { echo "no directory, fixture or fetched example named $name" >&2; exit 2; }
  fi
  expect=${expect:-$fixture}
  # One image per service; the snapshot lists the services.
  services=("")
  if [ -f "$expect/universalbuild.json" ] && [ "$(jq 'length' "$expect/universalbuild.json")" -gt 1 ]; then
    mapfile -t services < <(jq -r '.[].metadata.project_name' "$expect/universalbuild.json")
  fi

  for service in "${services[@]}"; do
    label=$name${service:+/$service}
    meta="$OUT/$name${service:+-$service}"
    rm -rf "$meta" && mkdir -p "$meta"
    started=$(date +%s)
    detected="" result=""
    echo "=== $label"
    # As `gitimage clone` would: the commit's time, which becomes the image's timestamp.
    date +%s > "$meta/commit-time"
    if ! "$GITIMAGE" --log-format text --log-level warn plan \
        --context-dir "$fixture" --meta-dir "$meta" --termination-log "$meta/termination-log" \
        --cache-namespace "smoke/$name" --label "org.opencontainers.image.revision=smoke" \
        ${service:+--service "$service"} > "$meta/plan.log" 2>&1; then
      result="FAILED: plan: $(head -1 "$meta/termination-log" 2>/dev/null || tail -1 "$meta/plan.log")"
    else
      detected=$(head -1 "$meta/termination-log" | cut -d' ' -f3-)
      # A registry repository name: lowercase letters, digits, dots and dashes.
      image="smoke/$(printf '%s' "$name${service:+-$service}" | tr '[:upper:]' '[:lower:]' | tr -c 'a-z0-9.-' '-'):test"
      if ! docker run --rm --network "$NETWORK" \
          --security-opt seccomp=unconfined --security-opt apparmor=unconfined \
          --security-opt label=disable -e BUILDKITD_FLAGS=--oci-worker-no-process-sandbox \
          -e "GITIMAGE_OUTPUT=type=image,name=$REGISTRY:5000/$image,push=true,oci-mediatypes=true,registry.insecure=true" \
          -v "$fixture:/workspace:ro" -v "$meta:$META:ro" \
          -v "$STATE:/home/user/.local/share/buildkit" \
          --entrypoint sh "$BUILDKIT_IMAGE" -c "$WRAPPER" buildctl-daemonless.sh \
          build --local=context=/workspace --progress=plain \
          ${ATTEST:+--opt=attest:sbom= --opt=attest:provenance=mode=max} > "$meta/build.log" 2>&1; then
        result="FAILED: build: $(grep -E '^(error|ERROR)' "$meta/build.log" | tail -1 | cut -c1-200)"
      elif [ -n "${ATTEST:-}" ] && ! curl -fsS -H 'Accept: application/vnd.oci.image.index.v1+json' \
          "http://127.0.0.1:$REGISTRY_PORT/v2/${image%:*}/manifests/${image##*:}" \
          | jq -e '[.manifests[]?.annotations["vnd.docker.reference.type"]] | index("attestation-manifest")' >/dev/null; then
        result="FAILED: the push has no attestation manifest"
      else
        result=$(check "$meta" "127.0.0.1:$REGISTRY_PORT/$image" "$expect" "$service") || true
      fi
    fi
    docker rm -f "$APP" >/dev/null 2>&1 || true
    echo "    ${detected:+$detected: }$result"
    printf '%s\t%s\t%s\t%s\t%s\n' "$name" "$service" "$detected" "$result" "$(($(date +%s) - started))" >> "$results"
    case "$result" in ok*) ;; *) failed=$((failed + 1)) ;; esac
  done
done

total=$(($(wc -l < "$results") - 1))
echo "$((total - failed)) of $total passed; results: $results"
[ "$failed" -eq 0 ]
