//! BuildKit LLB for a [`UniversalBuild`]: the build graph of a distroless Wolfi image, and the
//! image config that goes with it.
//!
//! `pb` is BuildKit's `solver/pb/ops.proto` compiled with prost (`hack/gen-llb-proto.sh`; the
//! BuildKit tag is in `proto/VERSION`).

mod builder;
mod graph;
mod image;
#[allow(clippy::all, missing_docs)]
#[rustfmt::skip]
pub mod pb;

use peelbox_core::output::schema::UniversalBuild;

pub use builder::{Platform, describe};
pub use image::image_config;

/// The name of the build context in the graph: `buildctl build --local context=<dir>`.
pub const CONTEXT_NAME: &str = "context";

/// The marshalled `pb.Definition` that builds `spec` for `platform`, as `buildctl build`
/// reads it from stdin. The same arguments always give the same bytes.
///
/// `cache_namespace` keeps the cache mounts of one project apart from every other project's
/// on the same BuildKit.
pub fn definition(spec: &UniversalBuild, platform: &Platform, cache_namespace: &str) -> Vec<u8> {
    let mut builder = builder::LLBBuilder::new(CONTEXT_NAME, platform, cache_namespace);
    graph::build_graph(&mut builder, spec);
    builder.to_bytes()
}
