//! The build graph of a distroless Wolfi image.
//!
//! ```text
//! wolfi-base ── apk add build packages ── build commands (context at /app, cache mounts)
//!     │                                          │ root and /app
//!     └── apk add --root /runtime-root ──┐       │
//! glibc-dynamic ─────────────────────── merge ── copy artifacts ── result
//! ```
//!
//! The runtime packages are installed into an empty directory, which becomes a layer of its
//! own on top of `glibc-dynamic`. The result therefore has no package manager and no shell
//! unless a runtime package brings one, and no layer of `wolfi-base`.

use peelbox_core::output::schema::UniversalBuild;

use crate::builder::LLBBuilder;
use crate::pb;

const WOLFI_BASE_IMAGE: &str = "cgr.dev/chainguard/wolfi-base:latest";
const RUNTIME_BASE_IMAGE: &str = "cgr.dev/chainguard/glibc-dynamic:latest";
const WOLFI_REPOSITORY: &str = "https://packages.wolfi.dev/os";
const PATH: &str = "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
/// Constant in the steps' environment, so their cache keys do not change with the commit.
/// The image exporter sets the real timestamps (`source-date-epoch`).
const SOURCE_DATE_EPOCH: &str = "SOURCE_DATE_EPOCH=0";

fn shell(script: String, env: Vec<String>) -> pb::Meta {
    pb::Meta {
        args: vec!["sh".into(), "-c".into(), script],
        env,
        cwd: "/".into(),
        ..Default::default()
    }
}

/// `/app/<path>` for a path relative to the repository.
fn in_app(path: &str) -> String {
    if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/app/{path}")
    }
}

pub(crate) fn build_graph(builder: &mut LLBBuilder, spec: &UniversalBuild) {
    let wolfi_base = builder.create_image_source(WOLFI_BASE_IMAGE);
    let runtime_image = builder.create_image_source(RUNTIME_BASE_IMAGE);
    let context = builder.create_local_source();

    let cache_mounts = |builder: &LLBBuilder| -> Vec<pb::Mount> {
        spec.build
            .cache
            .iter()
            .map(|path| builder.cache_mount(&in_app(path), path))
            .collect()
    };

    let build_root = if spec.build.packages.is_empty() {
        wolfi_base
    } else {
        let mut packages = spec.build.packages.clone();
        packages.sort();
        let mounts = vec![
            builder.layer_mount(0, 0, "/"),
            builder.scratch_mount("/tmp"),
        ];
        builder.create_exec(
            "Install build packages",
            &[(wolfi_base, 0)],
            mounts,
            shell(format!("apk add --no-cache {}", packages.join(" ")), vec![]),
        )
    };

    // (root filesystem, /app) after the build commands.
    let mut built = ((build_root, 0), (context, 0));
    let build_env: Vec<String> = spec
        .build
        .env
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    for command in &spec.build.commands {
        let mut mounts = vec![
            builder.layer_mount(0, 0, "/"),
            builder.layer_mount(1, 1, "/app"),
            builder.scratch_mount("/tmp"),
        ];
        mounts.extend(cache_mounts(builder));
        let step = builder.create_exec(
            &format!("Build: {command}"),
            &[built.0, built.1],
            mounts,
            shell(format!("cd /app && {command}"), build_env.clone()),
        );
        built = ((step, 0), (step, 1));
    }

    let runtime_base = if spec.runtime.packages.is_empty() {
        runtime_image
    } else {
        let mut packages = spec.runtime.packages.clone();
        packages.sort();
        // `--no-scripts` skips busybox's post-install script, which is what creates its
        // applets (sh, env, ln). chroot, so the links point at /usr/bin/busybox and not into
        // /runtime-root.
        let busybox = if packages.iter().any(|p| p == "busybox") {
            " && chroot /runtime-root /usr/bin/busybox --install -s /usr/bin"
        } else {
            ""
        };
        let script = format!(
            "mkdir -p /runtime-root/etc/apk /runtime-root/var/lib/apk \
             && cp -r /etc/apk/keys /runtime-root/etc/apk/ \
             && echo \"{WOLFI_REPOSITORY}\" > /runtime-root/etc/apk/repositories \
             && apk add --root /runtime-root --no-cache --no-scripts --initdb {}{busybox} \
             && find /runtime-root -name \"*apk*\" -exec rm -rf {{}} +",
            packages.join(" ")
        );
        // Output 0 is the runtime root; the step's own root is output 1, which nothing uses
        // (see `LLBBuilder::layer_mount` for why it is an output at all).
        let mounts = vec![
            builder.layer_mount(0, 1, "/"),
            builder.layer_mount(-1, 0, "/runtime-root"),
            builder.scratch_mount("/tmp"),
        ];
        let installed = builder.create_exec(
            "Install runtime packages",
            &[(wolfi_base, 0)],
            mounts,
            shell(script, vec![PATH.into(), SOURCE_DATE_EPOCH.into()]),
        );
        builder.create_merge(&[(runtime_image, 0), (installed, 0)])
    };

    let image = if spec.runtime.copy.is_empty() {
        runtime_base
    } else {
        // Copied by a step that mounts the same caches as the build: an artifact may live in
        // a cache directory (`target/`), which no layer of the build holds.
        let mut script = Vec::new();
        for copy in &spec.runtime.copy {
            let mut from = if copy.from == "." {
                "/app/.".to_string()
            } else {
                in_app(&copy.from)
            };
            let to = format!("/out{}", copy.to);
            if copy.to.ends_with('/') {
                script.push(format!("mkdir -p {to}"));
                // A directory's contents, not the directory itself.
                if from.ends_with('/') {
                    from.push('.');
                }
            } else if let Some(parent) = std::path::Path::new(&to).parent() {
                script.push(format!("mkdir -p {}", parent.display()));
            }
            script.push(format!("cp -vra {from} {to}"));
        }
        // The build's root filesystem supplies the shell and cp; /out starts as the runtime
        // base and is the result, output 0. Outputs 1 and 2 are not used.
        let mut mounts = vec![
            builder.layer_mount(0, 1, "/"),
            builder.layer_mount(1, 2, "/app"),
            builder.layer_mount(2, 0, "/out"),
        ];
        mounts.extend(cache_mounts(builder));
        builder.create_exec(
            "Copy artifacts",
            &[built.0, built.1, (runtime_base, 0)],
            mounts,
            shell(script.join(" && "), vec![SOURCE_DATE_EPOCH.into()]),
        )
    };

    builder.create_output_reference((image, 0));
}
