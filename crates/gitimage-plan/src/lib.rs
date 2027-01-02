//! Planning a build without a Dockerfile: detect what the checked-out repository needs, pick
//! the service to build, and produce what BuildKit needs to build it.
//!
//! A [`Plan`] holds the LLB definition (`buildctl build` reads it from stdin, with no
//! frontend) and the image config. Raw LLB has no frontend to write an image config, so it
//! travels as an attribute of `--output`: see [`output_attrs`].

mod cli;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use peelbox_core::UniversalBuild;
use peelbox_llb::Platform;
use peelbox_pipeline::DetectionService;
use peelbox_wolfi::WolfiPackageIndex;
use serde_json::Value;

pub use cli::{PlanArgs, run_plan_cli};

pub struct PlanRequest {
    /// The checked-out build context.
    pub context_dir: PathBuf,
    /// Which service to build; needed only when detection finds several.
    pub service: Option<String>,
    pub platform: Platform,
    /// Keeps this build's cache mounts apart from every other project's.
    pub cache_namespace: String,
    pub labels: BTreeMap<String, String>,
    /// Added to the environment of the build steps; wins over what detection chose.
    pub build_env: BTreeMap<String, String>,
}

pub struct Plan {
    /// What detection decided for the chosen service, with `build_env` applied.
    pub build: UniversalBuild,
    /// Every service detection found, sorted.
    pub services: Vec<String>,
    /// The marshalled LLB definition.
    pub definition: Vec<u8>,
    pub image_config: Value,
}

#[derive(Debug, thiserror::Error)]
pub enum PlanError {
    #[error("nothing to build: no supported manifest found")]
    NothingDetected,
    #[error("several services found ({}): choose one", .services.join(", "))]
    ServiceNeeded { services: Vec<String> },
    #[error("no service named {service:?}; found: {}", .services.join(", "))]
    UnknownService {
        service: String,
        services: Vec<String>,
    },
    #[error(
        "this build downloads an x86_64 toolchain ({command}), so it can only be built for \
         linux/amd64, not {platform}"
    )]
    PlatformUnsupported { command: String, platform: String },
    #[error("{0}")]
    Detection(String),
}

impl PlanError {
    /// The exit code `gitimage plan` reports this with; the controller reads it.
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::NothingDetected => gitimage_api::keys::PLAN_EXIT_NOTHING_DETECTED,
            Self::ServiceNeeded { .. } | Self::UnknownService { .. } => {
                gitimage_api::keys::PLAN_EXIT_SERVICE_NEEDED
            }
            // The repository or the platform must change: trying again cannot help.
            Self::PlatformUnsupported { .. } => gitimage_api::keys::PLAN_EXIT_NOTHING_DETECTED,
            Self::Detection(_) => 1,
        }
    }
}

fn service_name(build: &UniversalBuild) -> String {
    build.metadata.project_name.clone().unwrap_or_default()
}

pub fn plan(request: &PlanRequest, index: Arc<WolfiPackageIndex>) -> Result<Plan, PlanError> {
    let mut builds = DetectionService::new()
        .detect(&request.context_dir, index)
        .map_err(|e| PlanError::Detection(e.to_string()))?;
    let mut services: Vec<String> = builds.iter().map(service_name).collect();
    services.sort();

    let mut build = match &request.service {
        Some(service) => {
            let found = builds.iter().position(|b| &service_name(b) == service);
            let Some(found) = found else {
                return Err(PlanError::UnknownService {
                    service: service.clone(),
                    services,
                });
            };
            builds.swap_remove(found)
        }
        None => match builds.len() {
            0 => return Err(PlanError::NothingDetected),
            1 => builds.swap_remove(0),
            _ => return Err(PlanError::ServiceNeeded { services }),
        },
    };
    build.build.env.extend(request.build_env.clone());
    // For a few stacks detection's build commands fetch a prebuilt x86_64 toolchain.
    if request.platform.architecture != "amd64"
        && let Some(command) = build
            .build
            .commands
            .iter()
            .find(|c| c.contains("x86_64") || c.contains("amd64"))
    {
        return Err(PlanError::PlatformUnsupported {
            command: command.chars().take(120).collect(),
            platform: request.platform.to_string(),
        });
    }

    let definition = peelbox_llb::definition(&build, &request.platform, &request.cache_namespace);
    let image_config = peelbox_llb::image_config(&build, &request.platform, &request.labels);
    Ok(Plan {
        build,
        services,
        definition,
        image_config,
    })
}

/// The attributes to append to `buildctl build --output=type=image,...`: one line of CSV.
///
/// `buildctl` parses `--output` as CSV, so the config, a JSON document full of commas and
/// quotes, is one quoted field with its quotes doubled. With `source_date_epoch` (the
/// commit's time), the image's `created` and the timestamps in its layers are that time
/// instead of the build's, so a rebuild of the same commit gives the same layers.
pub fn output_attrs(image_config: &Value, source_date_epoch: Option<i64>) -> String {
    let mut attrs = String::new();
    if let Some(epoch) = source_date_epoch {
        attrs.push_str(&format!(
            "rewrite-timestamp=true,source-date-epoch={epoch},"
        ));
    }
    let config = image_config.to_string().replace('"', "\"\"");
    attrs.push_str(&format!("\"containerimage.config={config}\""));
    attrs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index() -> Arc<WolfiPackageIndex> {
        Arc::new(WolfiPackageIndex::for_tests())
    }

    fn request(dir: &std::path::Path) -> PlanRequest {
        PlanRequest {
            context_dir: dir.to_path_buf(),
            service: None,
            platform: "linux/amd64".parse().unwrap(),
            cache_namespace: "team-a/app".into(),
            labels: BTreeMap::from([("a".into(), "b".into())]),
            build_env: BTreeMap::new(),
        }
    }

    fn write(dir: &std::path::Path, path: &str, content: &str) {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    fn rust_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "Cargo.toml",
            "[package]\nname = \"hello\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        );
        write(dir.path(), "src/main.rs", "fn main() {}\n");
        dir
    }

    fn two_services() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for name in ["api", "worker"] {
            write(
                dir.path(),
                &format!("{name}/Cargo.toml"),
                &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
            );
            write(dir.path(), &format!("{name}/src/main.rs"), "fn main() {}\n");
        }
        dir
    }

    #[test]
    fn plans_the_only_service() {
        let repo = rust_repo();
        let mut req = request(repo.path());
        req.build_env = BTreeMap::from([("FEATURE".into(), "on".into())]);
        let plan = plan(&req, index()).unwrap();

        assert_eq!(plan.services, ["hello"]);
        assert_eq!(plan.build.metadata.language, "Rust");
        assert_eq!(plan.build.build.env["FEATURE"], "on");
        assert_eq!(plan.image_config["config"]["Labels"]["a"], "b");
        let graph = peelbox_llb::describe(&plan.definition).unwrap();
        assert!(graph.contains("cargo build --release"), "{graph}");
        assert!(graph.contains("\"FEATURE=on\""), "{graph}");
        assert!(graph.contains("cache team-a/app/target"), "{graph}");
    }

    #[test]
    fn an_empty_repository_has_nothing_to_build() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "README.md", "# hello\n");
        let err = plan(&request(dir.path()), index()).err().unwrap();
        assert!(matches!(err, PlanError::NothingDetected), "{err}");
        assert_eq!(
            err.exit_code(),
            gitimage_api::keys::PLAN_EXIT_NOTHING_DETECTED
        );
    }

    #[test]
    fn several_services_need_a_choice() {
        let repo = two_services();
        let err = plan(&request(repo.path()), index()).err().unwrap();
        assert_eq!(
            err.to_string(),
            "several services found (api, worker): choose one"
        );
        assert_eq!(
            err.exit_code(),
            gitimage_api::keys::PLAN_EXIT_SERVICE_NEEDED
        );

        let mut req = request(repo.path());
        req.service = Some("worker".into());
        let plan = plan(&req, index()).unwrap();
        assert_eq!(plan.build.metadata.project_name.as_deref(), Some("worker"));
        assert_eq!(plan.services, ["api", "worker"]);

        req.service = Some("web".into());
        let err = super::plan(&req, index()).err().unwrap();
        assert_eq!(
            err.to_string(),
            "no service named \"web\"; found: api, worker"
        );
        assert_eq!(
            err.exit_code(),
            gitimage_api::keys::PLAN_EXIT_SERVICE_NEEDED
        );
    }

    #[test]
    fn a_procfile_command_keeps_its_variable_and_gets_a_shell() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "Procfile",
            "web: gunicorn app:app --bind 0.0.0.0:$PORT\n",
        );
        write(dir.path(), "requirements.txt", "flask\ngunicorn\n");
        write(
            dir.path(),
            "app.py",
            "from flask import Flask\napp = Flask(__name__)\n",
        );

        let plan = plan(&request(dir.path()), index()).unwrap();

        // The Procfile's command, not the framework's default, and `$PORT` still a variable.
        assert_eq!(
            plan.build.runtime.command,
            ["/bin/sh", "-c", "gunicorn app:app --bind 0.0.0.0:$PORT"]
        );
        let packages = &plan.build.runtime.packages;
        assert!(packages.iter().any(|p| p == "busybox"), "{packages:?}");
    }

    #[test]
    fn an_x86_only_toolchain_is_refused_for_other_platforms() {
        // Crystal has no Wolfi package: detection downloads the x86_64 release.
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "shard.yml",
            "name: hello\nversion: 0.1.0\ntargets:\n  hello:\n    main: src/hello.cr\n",
        );
        write(dir.path(), "src/hello.cr", "puts \"hello\"\n");

        let mut req = request(dir.path());
        assert!(plan(&req, index()).is_ok(), "builds for linux/amd64");

        req.platform = "linux/arm64".parse().unwrap();
        let err = plan(&req, index()).err().unwrap();
        assert!(
            matches!(err, PlanError::PlatformUnsupported { .. }),
            "{err}"
        );
        assert!(err.to_string().contains("not linux/arm64"), "{err}");
        assert_eq!(
            err.exit_code(),
            gitimage_api::keys::PLAN_EXIT_NOTHING_DETECTED
        );
    }

    #[test]
    fn a_missing_context_is_a_plain_failure() {
        let err = plan(&request(std::path::Path::new("/nonexistent/ctx")), index())
            .err()
            .unwrap();
        assert!(matches!(err, PlanError::Detection(_)), "{err}");
        assert_eq!(err.exit_code(), 1);
    }

    /// Splits like Go's encoding/csv, which `buildctl` parses `--output` with.
    fn csv_fields(line: &str) -> Vec<String> {
        let mut fields = Vec::new();
        let mut chars = line.chars().peekable();
        loop {
            let mut field = String::new();
            if chars.peek() == Some(&'"') {
                chars.next();
                loop {
                    match chars.next() {
                        Some('"') if chars.peek() == Some(&'"') => {
                            chars.next();
                            field.push('"');
                        }
                        Some('"') | None => break,
                        Some(c) => field.push(c),
                    }
                }
                assert!(
                    matches!(chars.peek(), None | Some(',')),
                    "text after a closing quote"
                );
            } else {
                while let Some(c) = chars.next_if(|c| *c != ',') {
                    assert_ne!(c, '"', "a quote in an unquoted field");
                    field.push(c);
                }
            }
            fields.push(field);
            if chars.next().is_none() {
                return fields;
            }
        }
    }

    #[test]
    fn output_attrs_survive_csv_parsing() {
        let config = serde_json::json!({
            "config": {
                "Entrypoint": ["sh", "-c", "echo \"a,b\" && exec app"],
                "Env": ["GREETING=it's, \"quoted\"", "PATH=/bin"],
            },
        });
        let attrs = output_attrs(&config, Some(1_767_312_000));
        assert!(!attrs.contains('\n'));

        let fields = csv_fields(&format!("type=image,name=r/a:1,push=true,{attrs}"));
        assert_eq!(
            fields[..5],
            [
                "type=image",
                "name=r/a:1",
                "push=true",
                "rewrite-timestamp=true",
                "source-date-epoch=1767312000"
            ]
        );
        assert_eq!(fields.len(), 6);
        let json = fields[5].strip_prefix("containerimage.config=").unwrap();
        assert_eq!(serde_json::from_str::<Value>(json).unwrap(), config);

        let fields = csv_fields(&output_attrs(&config, None));
        assert_eq!(fields.len(), 1);
    }
}
