//! The graph and image config for a representative build. The snapshot is the graph as
//! `describe` prints it: review a change to it as a change to every image this crate builds.

use std::collections::BTreeMap;

use peelbox_core::output::schema::{
    BuildMetadata, BuildStage, CopySpec, RuntimeStage, UniversalBuild,
};
use peelbox_llb::{Platform, definition, describe, image_config};

fn rust_service() -> UniversalBuild {
    UniversalBuild {
        version: "1.0".into(),
        metadata: BuildMetadata {
            project_name: Some("hello".into()),
            language: "Rust".into(),
            build_system: "Cargo".into(),
            framework: None,
            reasoning: String::new(),
            substitutions: Vec::new(),
        },
        build: BuildStage {
            packages: vec!["rust-1.92".into(), "build-base".into()],
            env: BTreeMap::from([("CARGO_HOME".into(), ".cargo".into())]),
            commands: vec!["cargo build --release".into()],
            cache: vec![".cargo".into(), "target".into()],
        },
        runtime: RuntimeStage {
            packages: vec!["glibc".into(), "ca-certificates".into()],
            env: BTreeMap::from([("PORT".into(), "8080".into())]),
            copy: vec![CopySpec {
                from: "target/release/hello".into(),
                to: "/app/hello".into(),
            }],
            command: vec!["/app/hello".into()],
            workdir: "/app".into(),
            ports: vec![8080],
            health: None,
        },
    }
}

fn amd64() -> Platform {
    "linux/amd64".parse().unwrap()
}

#[test]
fn graph_of_a_compiled_service() {
    let definition = definition(&rust_service(), &amd64(), "team-a/hello");
    insta::assert_snapshot!(describe(&definition).unwrap());
}

#[test]
fn graph_without_build_steps_or_runtime_packages() {
    let mut spec = rust_service();
    spec.build.packages.clear();
    spec.build.commands.clear();
    spec.build.cache.clear();
    spec.runtime.packages.clear();
    spec.runtime.copy = vec![CopySpec {
        from: ".".into(),
        to: "/app/".into(),
    }];
    let definition = definition(&spec, &amd64(), "team-a/static");
    insta::assert_snapshot!(describe(&definition).unwrap());
}

/// What Sysbox and Kata need of every mount of an input (see `LLBBuilder::layer_mount`).
#[test]
fn inputs_are_mounted_writable_with_an_output_and_no_content_hash() {
    use peelbox_llb::pb;
    use prost::Message as _;

    let definition =
        pb::Definition::decode(&definition(&rust_service(), &amd64(), "x")[..]).unwrap();
    let mut checked = 0;
    for op in &definition.def {
        let op = pb::Op::decode(&op[..]).unwrap();
        let Some(pb::op::Op::Exec(exec)) = op.op else {
            continue;
        };
        for mount in exec.mounts.iter().filter(|m| m.input >= 0) {
            assert!(!mount.readonly, "{mount:?}");
            assert!(mount.output >= 0, "{mount:?}");
            assert_eq!(
                mount.content_cache,
                pb::MountContentCache::Off as i32,
                "{mount:?}"
            );
            checked += 1;
        }
    }
    // The roots of four steps, /app of two and /out.
    assert_eq!(checked, 7);
}

#[test]
fn copied_paths_are_quoted_but_globs_expand() {
    let mut spec = rust_service();
    spec.runtime.workdir = "/srv/my app".into();
    spec.runtime.copy = vec![
        CopySpec {
            from: "target/*.jar".into(),
            to: "/app/app.jar".into(),
        },
        CopySpec {
            from: "my dir/it's here/".into(),
            to: "/root/.local/".into(),
        },
    ];
    let graph = describe(&definition(&spec, &amd64(), "x")).unwrap();
    let copy = graph
        .lines()
        .skip_while(|line| !line.contains("\"Copy artifacts\""))
        .nth(1)
        .unwrap();
    for expected in [
        "cp -ra '/app/target/'*'.jar' '/out/app/app.jar'",
        r"cp -ra '/app/my dir/it'\\''s here/.' '/out/root/.local/'",
        "mkdir -p '/out/srv/my app'",
        // The image's user owns what was copied, and can enter /root and its working directory.
        "chown -R 65532:65532 '/out/app/app.jar' '/out/root/.local'",
        "chown 65532:65532 '/out/root' '/out/srv/my app'",
    ] {
        assert!(copy.contains(expected), "no {expected:?} in {copy}");
    }
}

#[test]
fn the_same_build_gives_the_same_bytes() {
    let spec = rust_service();
    assert_eq!(
        definition(&spec, &amd64(), "team-a/hello"),
        definition(&spec, &amd64(), "team-a/hello")
    );
}

#[test]
fn platform_and_cache_namespace_are_part_of_the_graph() {
    let spec = rust_service();
    let base = definition(&spec, &amd64(), "team-a/hello");
    assert_ne!(
        base,
        definition(&spec, &"linux/arm64".parse().unwrap(), "team-a/hello")
    );
    assert_ne!(base, definition(&spec, &amd64(), "team-b/hello"));
    let arm = describe(&definition(&spec, &"linux/arm64".parse().unwrap(), "x")).unwrap();
    assert!(
        arm.contains("[linux/arm64]") && !arm.contains("amd64"),
        "{arm}"
    );
}

#[test]
fn image_config_of_a_service() {
    let labels = BTreeMap::from([(
        "org.opencontainers.image.revision".to_string(),
        "abc123".to_string(),
    )]);
    let config = image_config(&rust_service(), &amd64(), &labels);
    insta::assert_snapshot!(serde_json::to_string_pretty(&config).unwrap());
}

#[test]
fn image_config_defaults() {
    let mut spec = rust_service();
    spec.runtime.workdir.clear();
    spec.runtime.ports.clear();
    spec.runtime.env = BTreeMap::from([("PATH".into(), "/opt/bin".into())]);
    let config = image_config(&spec, &"linux/arm/v7".parse().unwrap(), &BTreeMap::new());
    assert_eq!(config["variant"], "v7");
    assert_eq!(config["config"]["WorkingDir"], "/");
    assert_eq!(
        config["config"]["Env"],
        serde_json::json!([
            "HOME=/home/nonroot",
            "PATH=/opt/bin",
            "SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt"
        ])
    );
    assert_eq!(config["config"]["User"], "65532:65532");
    assert!(config["config"].get("Labels").is_none());
    assert!(config["config"].get("ExposedPorts").is_none());
}
