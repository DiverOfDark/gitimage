//! `gitimage clone`: the build Job's init container. Fetches one commit, checks it out unless
//! the context tree is unchanged, and reports the tree id in the termination log. With
//! `--meta-dir`, also writes the commit's metadata there for the BuildKit container, which
//! passes it to the build as `GITIMAGE_*` build args.

use std::path::PathBuf;

use crate::{CaBundle, CloneRequest, Credentials, GitClient, GixClient};

#[derive(Debug, Clone, clap::Args)]
pub struct CloneArgs {
    /// Repository URL (https or ssh).
    #[arg(long)]
    pub url: String,
    /// Full commit sha to fetch.
    #[arg(long)]
    pub sha: String,
    /// Directory to check the commit out into.
    #[arg(long)]
    pub dest: PathBuf,
    /// Build context, repo-relative ("." = root).
    #[arg(long, default_value = ".")]
    pub context: String,
    /// Skip the checkout (exit 3) if the context tree id equals this.
    #[arg(long)]
    pub skip_if_tree: Option<String>,
    /// Directory where the git Secret is mounted (`identity`, `known_hosts`, `username`,
    /// `password` as files).
    #[arg(long)]
    pub credentials_dir: Option<PathBuf>,
    /// PEM file of certificate authorities to trust for an https `--url`, on top of the
    /// system's.
    #[arg(long)]
    pub ca_bundle: Option<PathBuf>,
    /// Directory to write `commit-time` (committer time, unix seconds) into. Kept outside
    /// the build context so it never changes what the Dockerfile sees.
    #[arg(long)]
    pub meta_dir: Option<PathBuf>,
    /// Where to write `cloned <tree>` / `unchanged <tree>`.
    #[arg(long, default_value = "/dev/termination-log")]
    pub termination_log: PathBuf,
}

/// Runs the clone; returns the process exit code: 0 when checked out,
/// [`gitimage_api::keys::CLONE_EXIT_UNCHANGED`] when the context tree is unchanged.
pub async fn run_clone_cli(args: CloneArgs) -> anyhow::Result<i32> {
    let creds = match &args.credentials_dir {
        Some(dir) => Credentials::from_dir(dir)?,
        None => Credentials::None,
    };
    let ca = match &args.ca_bundle {
        Some(path) => CaBundle::from_file(path)?,
        None => CaBundle::default(),
    };
    let outcome = GixClient
        .clone_commit(CloneRequest {
            url: args.url.clone(),
            creds,
            ca,
            sha: args.sha.clone(),
            dest: args.dest.clone(),
            context: args.context.clone(),
            skip_if_tree: args.skip_if_tree.clone(),
        })
        .await?;
    if let Some(dir) = &args.meta_dir {
        let path = dir.join(gitimage_api::keys::META_COMMIT_TIME);
        std::fs::write(&path, format!("{}\n", outcome.commit_time))
            .map_err(|e| anyhow::anyhow!("write {}: {e}", path.display()))?;
    }
    let (word, code) = if outcome.unchanged {
        ("unchanged", gitimage_api::keys::CLONE_EXIT_UNCHANGED)
    } else {
        ("cloned", 0)
    };
    let line = format!("{word} {}", outcome.context_tree);
    if let Err(e) = std::fs::write(&args.termination_log, &line) {
        tracing::debug!(path = %args.termination_log.display(), "termination log not written: {e}");
    }
    tracing::info!(sha = %args.sha, context = %args.context, "{line}");
    Ok(code)
}
