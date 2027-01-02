//! The build graph of a distroless Wolfi image.
//!
//! ```text
//! wolfi-base ── apk add build packages ── build commands (context at /app, cache mounts)
//!     │                                          │ root and /app
//!     └── apk add --root /runtime-root ───── copy artifacts ── result
//! ```
//!
//! The runtime packages are installed into an empty directory, and that directory is the
//! image: it starts from nothing, not from a base image. The result therefore has no package
//! manager and no shell unless a runtime package brings one, and no layer of `wolfi-base`. It
//! does keep apk's database of what was installed, which names every package in the image
//! for a vulnerability scanner or an SBOM tool.
//!
//! The image runs as [`RUN_AS`], and what the build copies into it belongs to that user.

use peelbox_core::output::schema::UniversalBuild;

use crate::builder::LLBBuilder;
use crate::pb;

const WOLFI_BASE_IMAGE: &str = "cgr.dev/chainguard/wolfi-base:latest";
/// What every image holds besides its own runtime packages: the files of a minimal Wolfi
/// system (users and groups, `os-release`), CA certificates, and the C and C++ runtimes.
/// It is what Chainguard's `glibc-dynamic` image holds. Installing it, instead of building
/// on that image, keeps the graph free of MergeOp: BuildKit applies a merge by copying on
/// the native snapshotter, and the copy lists extended attributes, which fails on a Kata
/// node whose virtiofs share has none.
const BASE_PACKAGES: [&str; 5] = [
    "wolfi-baselayout",
    "ca-certificates-bundle",
    "glibc",
    "libgcc",
    "libstdc++",
];
const WOLFI_REPOSITORY: &str = "https://packages.wolfi.dev/os";
const PATH: &str = "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
/// Constant in the steps' environment, so their cache keys do not change with the commit.
/// The image exporter sets the real timestamps (`source-date-epoch`).
const SOURCE_DATE_EPOCH: &str = "SOURCE_DATE_EPOCH=0";
/// The user and group an image runs as: `nonroot`, with the ids Chainguard's own images use.
pub(crate) const RUN_AS: &str = "65532:65532";
/// That user's home directory.
pub(crate) const RUN_AS_HOME: &str = "/home/nonroot";
const RUN_AS_PASSWD: &str = "nonroot:x:65532:65532:nonroot:/home/nonroot:/sbin/nologin";
const RUN_AS_GROUP: &str = "nonroot:x:65532:";

/// `s` as one word of a shell command.
fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// A path as one word of a shell command, except that `*`, `?` and `[...]` still expand:
/// detection copies `target/*.jar`.
fn quote_glob(path: &str) -> String {
    let mut word = String::new();
    let mut literal = String::new();
    for c in path.chars() {
        if matches!(c, '*' | '?' | '[' | ']') {
            if !literal.is_empty() {
                word.push_str(&quote(&literal));
                literal.clear();
            }
            word.push(c);
        } else {
            literal.push(c);
        }
    }
    if !literal.is_empty() {
        word.push_str(&quote(&literal));
    }
    word
}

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

    // The edge a later step, or the image, takes the runtime root from.
    let runtime_root = {
        let mut packages: Vec<&str> = BASE_PACKAGES.to_vec();
        packages.extend(spec.runtime.packages.iter().map(String::as_str));
        packages.sort_unstable();
        packages.dedup();
        // `--no-scripts` skips busybox's post-install script, which is what creates its
        // applets (sh, env, ln). chroot, so the links point at /usr/bin/busybox and not into
        // /runtime-root.
        let busybox = if packages.contains(&"busybox") {
            " && chroot /runtime-root /usr/bin/busybox --install -s /usr/bin"
        } else {
            ""
        };
        // wolfi-baselayout's /etc/passwd and /etc/group have no entry for the image's user,
        // and nothing creates its home: without them the user has no name, HOME is `/`, and
        // a package manager cannot create its cache.
        let script = format!(
            "mkdir -p /runtime-root/etc/apk /runtime-root/var/lib/apk \
             && cp -r /etc/apk/keys /runtime-root/etc/apk/ \
             && echo \"{WOLFI_REPOSITORY}\" > /runtime-root/etc/apk/repositories \
             && apk add --root /runtime-root --no-cache --no-scripts --initdb {}{busybox} \
             && {{ grep -q '^nonroot:' /runtime-root/etc/passwd \
             || echo '{RUN_AS_PASSWD}' >> /runtime-root/etc/passwd; }} \
             && {{ grep -q '^nonroot:' /runtime-root/etc/group \
             || echo '{RUN_AS_GROUP}' >> /runtime-root/etc/group; }} \
             && mkdir -p /runtime-root{RUN_AS_HOME} \
             && chown {RUN_AS} /runtime-root{RUN_AS_HOME} && chmod 700 /runtime-root{RUN_AS_HOME}",
            packages.join(" ")
        );
        // Output 1 is the runtime root. Output 0, the step's own root, is not used (see
        // `LLBBuilder::layer_mount` for why it is an output at all).
        let mounts = vec![
            builder.layer_mount(0, 0, "/"),
            builder.layer_mount(-1, 1, "/runtime-root"),
            builder.scratch_mount("/tmp"),
        ];
        let installed = builder.create_exec(
            "Install runtime packages",
            &[(wolfi_base, 0)],
            mounts,
            shell(script, vec![PATH.into(), SOURCE_DATE_EPOCH.into()]),
        );
        (installed, 1)
    };

    let image = if spec.runtime.copy.is_empty() {
        runtime_root
    } else {
        // Copied by a step that mounts the same caches as the build: an artifact may live in
        // a cache directory (`target/`), which no layer of the build holds.
        let mut script = Vec::new();
        // What the image's user must own (recursively) and must be able to enter.
        let mut owned = Vec::new();
        let mut entered = Vec::new();
        for copy in &spec.runtime.copy {
            let mut from = if copy.from == "." {
                "/app/.".to_string()
            } else {
                in_app(&copy.from)
            };
            let to = format!("/out{}", copy.to);
            if copy.to.ends_with('/') {
                script.push(format!("mkdir -p {}", quote(&to)));
                // A directory's contents, not the directory itself.
                if from.ends_with('/') {
                    from.push('.');
                }
            } else if let Some(parent) = std::path::Path::new(&to).parent() {
                script.push(format!("mkdir -p {}", quote(&parent.to_string_lossy())));
            }
            script.push(format!("cp -ra {} {}", quote_glob(&from), quote(&to)));

            let destination = to.trim_end_matches('/');
            if destination != "/out" {
                owned.push(quote(destination));
            }
            // pip --user and ghcup install under /root, which only root may enter.
            if copy.to.starts_with("/root/") && !entered.contains(&quote("/out/root")) {
                entered.push(quote("/out/root"));
            }
        }
        // The working directory: an application may write next to itself.
        let workdir = spec.runtime.workdir.trim_end_matches('/');
        if !workdir.is_empty() {
            let workdir = quote(&format!("/out{workdir}"));
            script.push(format!("mkdir -p {workdir}"));
            if !entered.contains(&workdir) {
                entered.push(workdir);
            }
        }
        if !owned.is_empty() {
            script.push(format!("chown -R {RUN_AS} {}", owned.join(" ")));
        }
        if !entered.is_empty() {
            script.push(format!("chown {RUN_AS} {}", entered.join(" ")));
        }
        // The build's root filesystem supplies the shell and cp; /out starts as the runtime
        // root and is the result, output 2. Outputs 0 and 1 are not used.
        let mut mounts = vec![
            builder.layer_mount(0, 0, "/"),
            builder.layer_mount(1, 1, "/app"),
            builder.layer_mount(2, 2, "/out"),
        ];
        mounts.extend(cache_mounts(builder));
        let copied = builder.create_exec(
            "Copy artifacts",
            &[built.0, built.1, runtime_root],
            mounts,
            shell(script.join(" && "), vec![SOURCE_DATE_EPOCH.into()]),
        );
        (copied, 2)
    };

    builder.create_output_reference(image);
}
