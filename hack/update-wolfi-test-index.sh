#!/usr/bin/env bash
# Refreshes crates/peelbox-wolfi/testdata/wolfi-packages.txt, the frozen Wolfi package index
# the detection tests and fixture snapshots run against (package names only, one per line).
#
# The fixture snapshots name package versions from this index, so refresh them in the same
# commit:
#   hack/update-wolfi-test-index.sh
#   PEELBOX_UPDATE_SNAPSHOTS=1 cargo test -p peelbox-pipeline --test static_e2e
#
# Needs curl and tar.
set -euo pipefail
cd "$(dirname "$0")/.."
curl -fsSL https://packages.wolfi.dev/os/x86_64/APKINDEX.tar.gz \
  | tar -xzO APKINDEX | sed -n 's/^P://p' | LC_ALL=C sort -u \
  > crates/peelbox-wolfi/testdata/wolfi-packages.txt
wc -l crates/peelbox-wolfi/testdata/wolfi-packages.txt
