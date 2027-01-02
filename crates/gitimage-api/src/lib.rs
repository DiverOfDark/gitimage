//! Shared API surface of GitImage: the `GitImage` CRD, the annotation and label keys,
//! and the controller `Config` read from the `gitimage-config` ConfigMap.

pub mod config;
pub mod gitimage;
pub mod keys;

pub use config::Config;
pub use gitimage::{
    BuildArg, BuildOutcome, BuildRecord, BuildSecret, BuildSpec, Builder, CaBundleObject,
    CaBundleSource, Condition, ConfigMapKeyRef, DetectSpec, GitImage, GitImageSpec, GitImageStatus,
    OnNewCommit, Resources, SecretKeyRef, SecretRef, StateVolumeStatus,
};

/// API group and version of every GitImage resource.
pub const GROUP: &str = "gitimage.dev";
pub const VERSION: &str = "v1alpha1";

/// Release version of this build, injected by the pipeline (`GITIMAGE_VERSION`); the crate
/// version otherwise.
pub const RELEASE_VERSION: &str = match option_env!("GITIMAGE_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};
