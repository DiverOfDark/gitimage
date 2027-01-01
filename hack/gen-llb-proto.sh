#!/usr/bin/env bash
# Regenerates crates/peelbox-llb/src/pb.rs: the Rust types for BuildKit's LLB, the build
# graph `gitimage plan` hands to buildctl. The result is checked in, so neither CI nor the
# image build needs a protobuf compiler.
#
#   hack/gen-llb-proto.sh            # from the checked-in proto/ops.proto
#   hack/gen-llb-proto.sh v0.35.2    # fetch ops.proto from that BuildKit tag first
#
# Needs cargo, rustfmt and, with a tag, curl.
set -euo pipefail
cd "$(dirname "$0")/.."
crate=crates/peelbox-llb

if [[ $# -gt 0 ]]; then
  curl -fsSL "https://raw.githubusercontent.com/moby/buildkit/$1/solver/pb/ops.proto" \
    -o "$crate/proto/ops.proto"
  echo "$1" > "$crate/proto/VERSION"
fi

CARGO_TARGET_DIR="$PWD/target/llb-proto-gen" cargo run --quiet --locked \
  --manifest-path hack/llb-proto-gen/Cargo.toml -- "$crate/proto/ops.proto" "$crate/src/pb.rs"
rustfmt --edition 2024 "$crate/src/pb.rs"
echo "wrote $crate/src/pb.rs from BuildKit $(cat "$crate/proto/VERSION")"
