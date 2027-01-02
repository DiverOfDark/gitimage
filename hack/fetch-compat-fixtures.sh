#!/usr/bin/env bash
# Fetches the example repositories of railpack and nixpacks into target/external/, at the
# commits pinned in crates/peelbox-pipeline/tests/compat-sources.toml. With them present, the
# detection fixture tests also run against the snapshots in tests/compat-snapshots/, and
# `hack/plan-smoke.sh --compat` builds them.
#
# Only each repository's examples/ directory is checked out. A repository already at its
# pinned commit is left alone. Needs git.
set -euo pipefail
cd "$(dirname "$0")/.."
CONFIG=crates/peelbox-pipeline/tests/compat-sources.toml
TARGET_DIR="$PWD/target/external"

# value <section> <key>, from the TOML above.
value() {
  awk -v section="$1" -v key="$2" '
    /^\[/ { in_section = ($0 == "[" section "]") }
    in_section && $0 ~ "^" key " *=" { gsub(/.*= *"/, ""); gsub(/".*/, ""); print; exit }
  ' "$CONFIG"
}

fetch() {
  local name=$1 repo commit dest
  repo=$(value "$name" repo)
  commit=$(value "$name" commit)
  [ -n "$repo" ] && [ -n "$commit" ] || { echo "no repo or commit for [$name] in $CONFIG" >&2; return 1; }
  dest="$TARGET_DIR/$name"
  if [ "$(git -C "$dest" rev-parse HEAD 2>/dev/null || true)" = "$commit" ]; then
    echo "$name: at $commit"
    return 0
  fi
  echo "$name: fetching $commit from $repo"
  # A fresh directory next to the old one, swapped in at the end.
  local fresh="$dest.new"
  mkdir -p "$fresh"
  git -C "$fresh" init -q
  git -C "$fresh" remote add origin "$repo" 2>/dev/null || git -C "$fresh" remote set-url origin "$repo"
  git -C "$fresh" sparse-checkout set examples/
  git -C "$fresh" fetch --depth 1 origin "$commit" -q
  git -C "$fresh" checkout FETCH_HEAD -q
  if [ -e "$dest" ]; then mv "$dest" "$dest.old"; fi
  mv "$fresh" "$dest"
}

mkdir -p "$TARGET_DIR"
fetch railpack
fetch nixpacks
