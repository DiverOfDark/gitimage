use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HealthCheck {
    pub endpoint: String,
}

fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::deserialize(deserializer)?.unwrap_or_default())
}

fn deserialize_null_default_version<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::deserialize(deserializer)?.unwrap_or_else(default_version))
}

fn default_version() -> String {
    "1.0".to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UniversalBuild {
    #[serde(
        default = "default_version",
        deserialize_with = "deserialize_null_default_version"
    )]
    pub version: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub metadata: BuildMetadata,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub build: BuildStage,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub runtime: RuntimeStage,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct BuildMetadata {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub language: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub build_system: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub framework: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub reasoning: String,
    /// Versioned packages the repository asked for that Wolfi does not have, and what the
    /// build uses instead.
    #[serde(
        default,
        deserialize_with = "deserialize_null_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub substitutions: Vec<Substitution>,
}

/// `requested` (`ruby-2.6`) is not a Wolfi package; the build uses `used` (`ruby-3.0`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Substitution {
    pub requested: String,
    pub used: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct BuildStage {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub packages: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub env: BTreeMap<String, String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub commands: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub cache: Vec<String>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct RuntimeStage {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub packages: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub env: BTreeMap<String, String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub copy: Vec<CopySpec>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub command: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub workdir: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub ports: Vec<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub health: Option<HealthCheck>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct CopySpec {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub from: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub to: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_minimal_valid_build() -> UniversalBuild {
        UniversalBuild {
            version: "1.0".to_string(),
            metadata: BuildMetadata {
                project_name: Some("test-app".to_string()),
                language: "rust".to_string(),
                build_system: "cargo".to_string(),
                framework: None,
                reasoning: "Detected Cargo.toml".to_string(),
                substitutions: Vec::new(),
            },
            build: BuildStage {
                packages: vec!["rust".to_string(), "build-base".to_string()],
                env: BTreeMap::new(),
                commands: vec!["cargo build --release".to_string()],
                cache: vec![],
            },
            runtime: RuntimeStage {
                packages: vec!["glibc".to_string(), "ca-certificates".to_string()],
                env: BTreeMap::new(),
                copy: vec![CopySpec {
                    from: "target/release/app".to_string(),
                    to: "/usr/local/bin/app".to_string(),
                }],
                command: vec!["/usr/local/bin/app".to_string()],
                workdir: "/app".to_string(),
                ports: vec![],
                health: None,
            },
        }
    }

    #[test]
    fn test_json_round_trip() {
        let build = create_minimal_valid_build();
        let json = serde_json::to_string(&build).unwrap();
        assert_eq!(
            serde_json::from_str::<UniversalBuild>(&json).unwrap(),
            build
        );
    }

    #[test]
    fn test_deserialize_minimal_universal_build() {
        let minimal_json = r#"{
            "metadata": {},
            "build": {},
            "runtime": {}
        }"#;

        let result: Result<UniversalBuild, _> = serde_json::from_str(minimal_json);
        assert!(result.is_ok());

        let build = result.unwrap();
        assert_eq!(build.version, "1.0");
        assert_eq!(build.metadata.language, "");
        assert_eq!(build.metadata.build_system, "");
        assert_eq!(build.metadata.reasoning, "");
        assert!(build.build.commands.is_empty());
        assert!(build.runtime.copy.is_empty());
        assert!(build.runtime.command.is_empty());
    }

    #[test]
    fn test_deserialize_with_null_values() {
        let json_with_nulls = r#"{
            "version": null,
            "metadata": {
                "language": null,
                "build_system": null,
                "reasoning": null
            },
            "build": {
                "packages": null,
                "commands": null,
                "context": null,
                "artifacts": null
            },
            "runtime": {
                "packages": null,
                "copy": null,
                "command": null
            }
        }"#;

        let result: Result<UniversalBuild, _> = serde_json::from_str(json_with_nulls);
        assert!(result.is_ok());

        let build = result.unwrap();
        assert_eq!(build.version, "1.0");
        assert_eq!(build.metadata.language, "");
        assert!(build.build.packages.is_empty());
        assert!(build.build.commands.is_empty());
        assert!(build.runtime.copy.is_empty());
    }

    #[test]
    fn test_deserialize_missing_optional_fields() {
        let json = r#"{
            "metadata": {
                "language": "rust",
                "build_system": "cargo"
            },
            "build": {
                "packages": ["rust", "build-base"],
                "commands": ["cargo build --release"]
            },
            "runtime": {
                "packages": ["glibc"],
                "command": ["./app"]
            }
        }"#;

        let result: Result<UniversalBuild, _> = serde_json::from_str(json);
        assert!(result.is_ok());

        let build = result.unwrap();
        assert_eq!(build.version, "1.0");
        assert_eq!(build.metadata.project_name, None);
        assert_eq!(build.metadata.reasoning, "");
        assert_eq!(build.build.packages, vec!["rust", "build-base"]);
        assert!(build.build.env.is_empty());
        assert!(build.build.cache.is_empty());
        assert_eq!(build.runtime.packages, vec!["glibc"]);
        assert!(build.runtime.ports.is_empty());
    }

    #[test]
    fn test_deserialize_empty_copy_spec() {
        let json = r#"{
            "metadata": {},
            "build": {},
            "runtime": {
                "copy": [{}]
            }
        }"#;

        let result: Result<UniversalBuild, _> = serde_json::from_str(json);
        assert!(result.is_ok());

        let build = result.unwrap();
        assert_eq!(build.runtime.copy.len(), 1);
        assert_eq!(build.runtime.copy[0].from, "");
        assert_eq!(build.runtime.copy[0].to, "");
    }

    #[test]
    fn test_deserialize_partial_valid_build() {
        let json = r#"{
            "version": "1.0",
            "metadata": {
                "language": "rust",
                "build_system": "cargo"
            },
            "build": {
                "packages": ["rust", "build-base"],
                "commands": ["cargo build --release"]
            },
            "runtime": {
                "packages": ["glibc", "ca-certificates"],
                "copy": [
                    {
                        "from": "target/release/app",
                        "to": "/usr/local/bin/app"
                    }
                ],
                "command": ["/usr/local/bin/app"]
            }
        }"#;

        let result: Result<UniversalBuild, _> = serde_json::from_str(json);
        if let Err(e) = &result {
            eprintln!("Deserialization error: {}", e);
        }
        assert!(result.is_ok());

        let build = result.unwrap();
        assert_eq!(build.metadata.reasoning, "");
        assert_eq!(build.build.packages, vec!["rust", "build-base"]);
        assert!(build.runtime.ports.is_empty());
    }
}
