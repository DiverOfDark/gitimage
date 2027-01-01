//! BuildKit LLB for a [`UniversalBuild`](peelbox_core::UniversalBuild): the build graph of a
//! distroless Wolfi image. `pb` is BuildKit's `solver/pb/ops.proto` compiled with prost
//! (`hack/gen-llb-proto.sh`; the BuildKit tag is in `proto/VERSION`).

mod builder;
#[allow(clippy::all, missing_docs)]
#[rustfmt::skip]
pub mod pb;
mod strategy;

pub use builder::{LLBBuilder, calculate_context_hash, load_exclude_patterns};
pub use strategy::{BuildStrategy, PeelboxStrategy};
