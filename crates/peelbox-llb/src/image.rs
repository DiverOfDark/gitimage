//! The OCI image config of the built image. A build from raw LLB has no frontend to write
//! one, so the image exporter takes it as the `containerimage.config` attribute.

use std::collections::BTreeMap;

use peelbox_core::output::schema::UniversalBuild;
use serde_json::{Value, json};

use crate::builder::Platform;

/// What the base image's own config sets, which a build from raw LLB does not inherit, and
/// the user's home directory: package managers keep their caches there.
const DEFAULT_ENV: [(&str, &str); 3] = [
    ("HOME", crate::graph::RUN_AS_HOME),
    (
        "PATH",
        "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
    ),
    ("SSL_CERT_FILE", "/etc/ssl/certs/ca-certificates.crt"),
];

/// Entry point, environment, working directory and exposed ports from `spec`, plus `labels`.
/// The image runs as the base image's `nonroot` user.
///
/// The base image's config is not inherited, so its environment is set here unless `spec`
/// sets it: without `PATH` a container has no search path at all.
pub fn image_config(
    spec: &UniversalBuild,
    platform: &Platform,
    labels: &BTreeMap<String, String>,
) -> Value {
    let mut env: Vec<String> = spec
        .runtime
        .env
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    for (name, value) in DEFAULT_ENV {
        if !spec.runtime.env.contains_key(name) {
            env.push(format!("{name}={value}"));
        }
    }
    env.sort();

    let workdir = match spec.runtime.workdir.as_str() {
        "" => "/",
        dir => dir,
    };
    let mut config = json!({
        "Entrypoint": spec.runtime.command,
        "Env": env,
        "User": crate::graph::RUN_AS,
        "WorkingDir": workdir,
    });
    if !labels.is_empty() {
        config["Labels"] = json!(labels);
    }
    if !spec.runtime.ports.is_empty() {
        let ports: BTreeMap<String, Value> = spec
            .runtime
            .ports
            .iter()
            .map(|port| (format!("{port}/tcp"), json!({})))
            .collect();
        config["ExposedPorts"] = json!(ports);
    }

    let mut image = json!({
        "architecture": platform.architecture,
        "os": platform.os,
        "config": config,
    });
    if !platform.variant.is_empty() {
        image["variant"] = json!(platform.variant);
    }
    image
}
