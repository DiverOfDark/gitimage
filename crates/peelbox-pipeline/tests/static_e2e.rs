//! Fixture-driven detection tests. Every directory under `tests/fixtures/<category>/` is a
//! small repository, and its `universalbuild.json` is what detection must produce for it
//! against the frozen Wolfi index (`WolfiPackageIndex::for_tests`). A fixture without a
//! snapshot must detect nothing.
//!
//! One test per fixture, named `<category>::<fixture>`:
//!
//! ```sh
//! cargo test -p peelbox-pipeline --test static_e2e               # all
//! cargo test -p peelbox-pipeline --test static_e2e -- rust-cargo # one
//! PEELBOX_UPDATE_SNAPSHOTS=1 cargo test -p peelbox-pipeline --test static_e2e
//! ```
//!
//! The last form rewrites the snapshots that no longer match: review the diff.
//!
//! With the example repositories of railpack and nixpacks fetched
//! (`hack/fetch-compat-fixtures.sh`), there is also one test per snapshot in
//! `tests/compat-snapshots/`, named `compat-<source>::<example>`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use libtest_mimic::{Arguments, Failed, Trial};
use peelbox_core::UniversalBuild;
use peelbox_pipeline::DetectionService;
use peelbox_wolfi::WolfiPackageIndex;

const CATEGORIES: [&str; 3] = ["single-language", "monorepo", "edge-cases"];
/// Fixtures detection does not handle yet.
const SKIPPED: [&str; 3] = ["multiple-manifests", "nested-projects", "vendor-heavy"];
const SNAPSHOT: &str = "universalbuild.json";

const COMPAT_SOURCES: [&str; 2] = ["railpack", "nixpacks"];

#[derive(Clone)]
struct Fixture {
    category: String,
    name: String,
    /// The repository detection runs on.
    path: PathBuf,
    /// What detection must produce. No such file: detection must find nothing.
    snapshot: PathBuf,
    /// Not run unless asked for: a compat example detection finds nothing in.
    ignored: bool,
}

fn main() {
    let args = Arguments::from_args();
    let index = Arc::new(WolfiPackageIndex::for_tests());
    let mut all = fixtures();
    all.extend(compat_fixtures());
    let trials = all
        .into_iter()
        .map(|fixture| {
            let index = index.clone();
            let ignored = fixture.ignored;
            Trial::test(
                format!("{}::{}", fixture.category, fixture.name),
                move || run(&fixture, index),
            )
            .with_ignored_flag(ignored)
        })
        .collect();
    libtest_mimic::run(&args, trials).exit();
}

fn fixtures() -> Vec<Fixture> {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let mut found = Vec::new();
    for category in CATEGORIES {
        let dir = base.join(category);
        let entries = std::fs::read_dir(&dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
        for entry in entries {
            let path = entry.expect("read a fixture directory entry").path();
            let name = path
                .file_name()
                .expect("a directory entry has a name")
                .to_string_lossy()
                .into_owned();
            if path.is_dir() && !name.starts_with('.') && !SKIPPED.contains(&name.as_str()) {
                found.push(Fixture {
                    category: category.into(),
                    name,
                    snapshot: path.join(SNAPSHOT),
                    path,
                    ignored: false,
                });
            }
        }
    }
    found.sort_by(|a, b| (&a.category, &a.name).cmp(&(&b.category, &b.name)));
    found
}

/// One fixture per snapshot in `tests/compat-snapshots/<source>/<example>/` whose example
/// repository has been fetched into `target/external/<source>/examples/<example>/`. None
/// when nothing was fetched: the examples are other projects' and are not kept here.
fn compat_fixtures() -> Vec<Fixture> {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let external = manifest_dir.join("../../target/external");
    let mut found = Vec::new();
    for source in COMPAT_SOURCES {
        let examples = external.join(source).join("examples");
        let snapshots = manifest_dir.join("tests/compat-snapshots").join(source);
        let (true, Ok(entries)) = (examples.is_dir(), std::fs::read_dir(&snapshots)) else {
            continue;
        };
        for entry in entries {
            let dir = entry.expect("read a snapshot directory entry").path();
            let name = dir
                .file_name()
                .expect("a directory entry has a name")
                .to_string_lossy()
                .into_owned();
            let snapshot = dir.join(SNAPSHOT);
            let path = examples.join(&name);
            if !snapshot.is_file() || !path.is_dir() {
                continue;
            }
            let ignored = std::fs::read_to_string(&snapshot).is_ok_and(|s| s.trim() == "[]");
            found.push(Fixture {
                category: format!("compat-{source}"),
                name,
                path,
                snapshot,
                ignored,
            });
        }
    }
    found.sort_by(|a, b| (&a.category, &a.name).cmp(&(&b.category, &b.name)));
    found
}

fn run(fixture: &Fixture, index: Arc<WolfiPackageIndex>) -> Result<(), Failed> {
    // Detection runs on a copy that looks like a checkout of its own: the `.git` directory
    // makes the walker honour the fixture's `.gitignore` and stop at the fixture's root,
    // instead of applying this repository's ignore rules.
    let work = tempfile::tempdir()?;
    let repo = work.path().join(&fixture.name);
    copy_dir(&fixture.path, &repo)?;
    std::fs::create_dir_all(repo.join(".git"))?;
    let detected = DetectionService::new().detect(&repo.canonicalize()?, index);

    let snapshot = &fixture.snapshot;
    if !snapshot.exists() {
        return match detected {
            Ok(builds) if !builds.is_empty() => Err(format!(
                "no {SNAPSHOT} for this fixture, so detection must find nothing; it found {}",
                builds.len()
            )
            .into()),
            _ => Ok(()),
        };
    }
    let mut detected = detected.map_err(|e| e.to_string())?;
    let mut expected = read_snapshot(snapshot)?;
    detected.sort_by(|a, b| a.metadata.project_name.cmp(&b.metadata.project_name));
    expected.sort_by(|a, b| a.metadata.project_name.cmp(&b.metadata.project_name));
    if detected == expected {
        return Ok(());
    }
    if std::env::var_os("PEELBOX_UPDATE_SNAPSHOTS").is_some() {
        let json = serde_json::to_string_pretty(&detected)?;
        std::fs::write(snapshot, format!("{json}\n"))?;
        return Ok(());
    }
    Err(format!(
        "detection differs from {SNAPSHOT} (left: detected, right: snapshot)\n{}",
        pretty_assertions::Comparison::new(&detected, &expected)
    )
    .into())
}

/// A snapshot is a list of builds; a single object is accepted for a one-service fixture.
fn read_snapshot(path: &Path) -> Result<Vec<UniversalBuild>, Failed> {
    let content = std::fs::read_to_string(path)?;
    match serde_json::from_str::<Vec<UniversalBuild>>(&content) {
        Ok(builds) => Ok(builds),
        Err(as_list) => match serde_json::from_str::<UniversalBuild>(&content) {
            Ok(build) => Ok(vec![build]),
            Err(_) => Err(format!("{}: {as_list}", path.display()).into()),
        },
    }
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}
