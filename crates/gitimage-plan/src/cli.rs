//! `gitimage plan`: the build Job's second init container when a GitImage builds without a
//! Dockerfile. It runs after `clone`, on the checked-out context, and leaves in `--meta-dir`
//! what the BuildKit container needs. It holds no git credentials.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use gitimage_api::keys;
use peelbox_llb::Platform;
use peelbox_wolfi::WolfiPackageIndex;
use serde::Serialize;

use crate::{Plan, PlanRequest, output_attrs, plan};

#[derive(Debug, Clone, clap::Args)]
pub struct PlanArgs {
    /// The checked-out build context to detect.
    #[arg(long)]
    pub context_dir: PathBuf,
    /// Directory to write `llb.pb`, `output-attrs` and `plan.json` into. A `commit-time` file
    /// there (written by `gitimage clone`) becomes the image's timestamp.
    #[arg(long, required_unless_present = "dry_run")]
    pub meta_dir: Option<PathBuf>,
    /// Print the plan and the build graph instead of writing them.
    #[arg(long)]
    pub dry_run: bool,
    /// The service to build, when the repository holds several.
    #[arg(long)]
    pub service: Option<String>,
    /// The platform to build for, e.g. `linux/amd64`. Default: the platform this runs on,
    /// which in a build pod is the node BuildKit builds on.
    #[arg(long)]
    pub platform: Option<String>,
    /// Keeps this build's cache mounts apart from every other project's on the same
    /// BuildKit: `<namespace>/<gitimage>`.
    #[arg(long, default_value = "local")]
    pub cache_namespace: String,
    /// An image label, `key=value`. Repeatable.
    #[arg(long = "label", value_name = "KEY=VALUE", value_parser = key_value)]
    pub labels: Vec<(String, String)>,
    /// An environment variable for the build steps, `NAME=value`. Repeatable.
    #[arg(long = "build-env", value_name = "NAME=VALUE", value_parser = key_value)]
    pub build_env: Vec<(String, String)>,
    /// An `APKINDEX.tar.gz` to use instead of downloading Wolfi's.
    #[arg(long)]
    pub wolfi_index: Option<PathBuf>,
    /// Where to write `planned <service> <stack>` (then one `substituted <requested> <used>`
    /// line per version Wolfi does not have), or why there is no plan.
    #[arg(long, default_value = "/dev/termination-log")]
    pub termination_log: PathBuf,
}

fn key_value(s: &str) -> Result<(String, String), String> {
    match s.split_once('=') {
        Some((key, value)) if !key.is_empty() => Ok((key.into(), value.into())),
        _ => Err(format!("{s:?} is not KEY=VALUE")),
    }
}

/// `plan.json`: what was detected, for people and for the status UI.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PlanFile<'a> {
    service: &'a str,
    /// Every service detection found.
    services: &'a [String],
    platform: String,
    build: &'a peelbox_core::UniversalBuild,
    image_config: &'a serde_json::Value,
}

/// Runs the plan; returns the process exit code: 0 when planned,
/// [`keys::PLAN_EXIT_NOTHING_DETECTED`] or [`keys::PLAN_EXIT_SERVICE_NEEDED`] when detection
/// cannot say what to build.
pub async fn run_plan_cli(args: PlanArgs) -> anyhow::Result<i32> {
    let result = plan_for_args(&args).await;
    if let Err(e) = &result {
        // The controller shows the termination message as the build's failure.
        report(&args, &format!("{e:#}"));
    }
    result
}

async fn plan_for_args(args: &PlanArgs) -> anyhow::Result<i32> {
    let platform: Platform = match &args.platform {
        Some(platform) => platform.parse()?,
        None => host_platform()?,
    };
    let index = match &args.wolfi_index {
        Some(path) => {
            let bytes = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
            WolfiPackageIndex::from_apkindex(&bytes)?
        }
        None => fetch_index(&platform).await?,
    };
    run(args, &platform, Arc::new(index))
}

fn run(args: &PlanArgs, platform: &Platform, index: Arc<WolfiPackageIndex>) -> anyhow::Result<i32> {
    let request = PlanRequest {
        context_dir: args
            .context_dir
            .canonicalize()
            .with_context(|| format!("context {}", args.context_dir.display()))?,
        service: args.service.clone(),
        platform: platform.clone(),
        cache_namespace: args.cache_namespace.clone(),
        labels: args.labels.iter().cloned().collect::<BTreeMap<_, _>>(),
        build_env: args.build_env.iter().cloned().collect::<BTreeMap<_, _>>(),
    };
    let plan = match plan(&request, index) {
        Ok(plan) => plan,
        Err(e) => {
            report(args, &e.to_string());
            tracing::error!(context = %args.context_dir.display(), "no plan: {e}");
            return Ok(e.exit_code());
        }
    };

    let service = plan
        .build
        .metadata
        .project_name
        .as_deref()
        .unwrap_or_default();
    let file = PlanFile {
        service,
        services: &plan.services,
        platform: platform.to_string(),
        build: &plan.build,
        image_config: &plan.image_config,
    };
    let json = serde_json::to_string_pretty(&file)?;

    let Some(meta_dir) = args.meta_dir.as_ref().filter(|_| !args.dry_run) else {
        println!("{json}\n\n{}", peelbox_llb::describe(&plan.definition)?);
        return Ok(0);
    };
    write_plan(meta_dir, &plan, &json)?;
    let line = format!("planned {service} {}", stack(&plan));
    tracing::info!(context = %args.context_dir.display(), "{line}");
    // One line each, after the first: the controller adds them to what it shows as detected.
    let mut message = line;
    for s in &plan.build.metadata.substitutions {
        tracing::warn!(requested = %s.requested, used = %s.used, "Wolfi does not have the requested version");
        message.push_str(&format!("\nsubstituted {} {}", s.requested, s.used));
    }
    report(args, &message);
    Ok(0)
}

/// `linux/<architecture>` of this process, in OCI terms.
fn host_platform() -> anyhow::Result<Platform> {
    let architecture = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => anyhow::bail!("no default platform for {other}: pass --platform"),
    };
    format!("linux/{architecture}").parse()
}

/// `Rust/Cargo` or `TypeScript/npm/Next.js`.
fn stack(plan: &Plan) -> String {
    let metadata = &plan.build.metadata;
    let mut stack = format!("{}/{}", metadata.language, metadata.build_system);
    if let Some(framework) = &metadata.framework {
        stack.push_str(&format!("/{framework}"));
    }
    stack
}

fn report(args: &PlanArgs, line: &str) {
    if args.dry_run {
        return;
    }
    if let Err(e) = std::fs::write(&args.termination_log, line) {
        tracing::debug!(path = %args.termination_log.display(), "termination log not written: {e}");
    }
}

fn write_plan(meta_dir: &Path, plan: &Plan, json: &str) -> anyhow::Result<()> {
    // `gitimage clone` wrote the commit's time here; without it the image keeps build time.
    let commit_time = std::fs::read_to_string(meta_dir.join(keys::META_COMMIT_TIME))
        .ok()
        .and_then(|s| s.trim().parse::<i64>().ok());
    let files: [(&str, Vec<u8>); 3] = [
        (keys::META_LLB, plan.definition.clone()),
        (
            keys::META_OUTPUT_ATTRS,
            format!("{}\n", output_attrs(&plan.image_config, commit_time)).into_bytes(),
        ),
        (keys::META_PLAN, format!("{json}\n").into_bytes()),
    ];
    for (name, content) in files {
        let path = meta_dir.join(name);
        std::fs::write(&path, content).with_context(|| format!("write {}", path.display()))?;
    }
    Ok(())
}

async fn fetch_index(platform: &Platform) -> anyhow::Result<WolfiPackageIndex> {
    let arch = peelbox_wolfi::apk_arch(&platform.architecture)
        .with_context(|| format!("Wolfi has no packages for {platform}"))?;
    let url = peelbox_wolfi::apkindex_url(arch);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()?;
    let response = client
        .get(&url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .with_context(|| format!("fetch the Wolfi package index {url}"))?;
    let bytes = response
        .bytes()
        .await
        .with_context(|| format!("read the Wolfi package index {url}"))?;
    WolfiPackageIndex::from_apkindex(&bytes).with_context(|| format!("parse {url}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_value_splits_at_the_first_equals() {
        assert_eq!(key_value("a=b=c"), Ok(("a".into(), "b=c".into())));
        assert_eq!(key_value("a="), Ok(("a".into(), String::new())));
        assert!(key_value("a").is_err());
        assert!(key_value("=b").is_err());
    }

    fn args(context: &Path, meta: &Path) -> PlanArgs {
        PlanArgs {
            context_dir: context.to_path_buf(),
            meta_dir: Some(meta.to_path_buf()),
            dry_run: false,
            service: None,
            platform: Some("linux/amd64".into()),
            cache_namespace: "team-a/app".into(),
            labels: vec![("revision".into(), "abc".into())],
            build_env: vec![],
            wolfi_index: None,
            termination_log: meta.join("termination-log"),
        }
    }

    fn run_with_test_index(args: &PlanArgs) -> i32 {
        let platform = args.platform.as_deref().unwrap().parse().unwrap();
        run(args, &platform, Arc::new(WolfiPackageIndex::for_tests())).unwrap()
    }

    fn rust_repo(dir: &Path) {
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"hello\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        std::fs::write(dir.join("src/main.rs"), "fn main() {}\n").unwrap();
    }

    #[test]
    fn writes_the_graph_the_output_attributes_and_the_plan() {
        let (repo, meta) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        rust_repo(repo.path());
        std::fs::write(meta.path().join(keys::META_COMMIT_TIME), "1767225600\n").unwrap();

        assert_eq!(run_with_test_index(&args(repo.path(), meta.path())), 0);

        let read = |name: &str| std::fs::read(meta.path().join(name)).unwrap();
        let graph = peelbox_llb::describe(&read(keys::META_LLB)).unwrap();
        assert!(graph.contains("cargo build --release"), "{graph}");
        let attrs = String::from_utf8(read(keys::META_OUTPUT_ATTRS)).unwrap();
        assert!(
            attrs.starts_with(
                "rewrite-timestamp=true,source-date-epoch=1767225600,\"containerimage.config={"
            ),
            "{attrs}"
        );
        assert!(
            attrs.ends_with("}\"\n") && attrs.matches('\n').count() == 1,
            "{attrs}"
        );
        let plan: serde_json::Value = serde_json::from_slice(&read(keys::META_PLAN)).unwrap();
        assert_eq!(plan["service"], "hello");
        assert_eq!(plan["platform"], "linux/amd64");
        assert_eq!(plan["build"]["metadata"]["language"], "Rust");
        assert_eq!(plan["imageConfig"]["config"]["Labels"]["revision"], "abc");
        assert_eq!(read("termination-log"), b"planned hello Rust/Cargo");
    }

    #[test]
    fn a_version_wolfi_lacks_is_reported_after_the_plan() {
        let (repo, meta) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::write(
            repo.path().join("go.mod"),
            "module example.com/hello\n\ngo 1.18\n",
        )
        .unwrap();
        std::fs::write(
            repo.path().join("main.go"),
            "package main\n\nfunc main() {}\n",
        )
        .unwrap();

        assert_eq!(run_with_test_index(&args(repo.path(), meta.path())), 0);

        let message = std::fs::read_to_string(meta.path().join("termination-log")).unwrap();
        let mut lines = message.lines();
        assert!(
            lines.next().unwrap().starts_with("planned hello Go/"),
            "{message}"
        );
        let substituted = lines.next().expect("a substitution line");
        assert!(
            substituted.starts_with("substituted go-1.18 go-1."),
            "{message}"
        );
        let plan: serde_json::Value =
            serde_json::from_slice(&std::fs::read(meta.path().join(keys::META_PLAN)).unwrap())
                .unwrap();
        assert_eq!(
            plan["build"]["metadata"]["substitutions"][0]["requested"],
            "go-1.18"
        );
    }

    #[test]
    fn without_a_commit_time_the_image_keeps_build_time() {
        let (repo, meta) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        rust_repo(repo.path());
        assert_eq!(run_with_test_index(&args(repo.path(), meta.path())), 0);
        let attrs = std::fs::read_to_string(meta.path().join(keys::META_OUTPUT_ATTRS)).unwrap();
        assert!(attrs.starts_with("\"containerimage.config={"), "{attrs}");
    }

    #[test]
    fn nothing_to_build_is_reported_and_writes_no_graph() {
        let (repo, meta) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::write(repo.path().join("README.md"), "# nothing\n").unwrap();

        let code = run_with_test_index(&args(repo.path(), meta.path()));

        assert_eq!(code, keys::PLAN_EXIT_NOTHING_DETECTED);
        assert!(!meta.path().join(keys::META_LLB).exists());
        assert_eq!(
            std::fs::read_to_string(meta.path().join("termination-log")).unwrap(),
            "nothing to build: no supported manifest found"
        );
    }

    #[test]
    fn a_dry_run_writes_nothing() {
        let (repo, meta) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        rust_repo(repo.path());
        let mut args = args(repo.path(), meta.path());
        args.dry_run = true;
        assert_eq!(run_with_test_index(&args), 0);
        assert_eq!(std::fs::read_dir(meta.path()).unwrap().count(), 0);
    }
}
