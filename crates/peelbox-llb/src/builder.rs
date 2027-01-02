//! The LLB graph under construction: ops, their digests and their display names.

use std::collections::BTreeMap;
use std::str::FromStr;

use anyhow::Result;
use prost::Message as _;
use sha2::{Digest, Sha256};

use crate::pb;

/// BuildKit shows this description of an op instead of its command line.
const CUSTOM_NAME: &str = "llb.customname";

/// The platform an image is built for, written `linux/amd64` or `linux/arm/v7`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Platform {
    pub os: String,
    pub architecture: String,
    pub variant: String,
}

impl FromStr for Platform {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        let mut parts = s.split('/');
        match (parts.next(), parts.next(), parts.next(), parts.next()) {
            (Some(os), Some(arch), variant, None) if !os.is_empty() && !arch.is_empty() => {
                Ok(Self {
                    os: os.into(),
                    architecture: arch.into(),
                    variant: variant.unwrap_or_default().into(),
                })
            }
            _ => anyhow::bail!("platform {s:?} is not <os>/<architecture>[/<variant>]"),
        }
    }
}

impl std::fmt::Display for Platform {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.os, self.architecture)?;
        if !self.variant.is_empty() {
            write!(f, "/{}", self.variant)?;
        }
        Ok(())
    }
}

/// Ops are referred to by their position in the graph; an edge is `(op, output of that op)`.
pub(crate) struct LLBBuilder {
    context_name: String,
    platform: Platform,
    cache_namespace: String,
    ops: Vec<pb::Op>,
    digests: Vec<String>,
    names: BTreeMap<String, String>,
}

impl LLBBuilder {
    pub(crate) fn new(context_name: &str, platform: &Platform, cache_namespace: &str) -> Self {
        Self {
            context_name: context_name.into(),
            platform: platform.clone(),
            cache_namespace: cache_namespace.into(),
            ops: Vec::new(),
            digests: Vec::new(),
            names: BTreeMap::new(),
        }
    }

    fn add_op(&mut self, mut op: pb::Op) -> i64 {
        let index = self.ops.len() as i64;
        op.platform = Some(pb::Platform {
            architecture: self.platform.architecture.clone(),
            os: self.platform.os.clone(),
            variant: self.platform.variant.clone(),
            ..Default::default()
        });
        self.digests.push(digest(&op.encode_to_vec()));
        self.ops.push(op);
        index
    }

    fn inputs(&self, edges: &[(i64, i64)]) -> Vec<pb::Input> {
        edges
            .iter()
            .map(|&(op, output)| pb::Input {
                digest: self.digests[op as usize].clone(),
                index: output,
            })
            .collect()
    }

    pub(crate) fn create_image_source(&mut self, image_ref: &str) -> i64 {
        self.add_op(pb::Op {
            op: Some(pb::op::Op::Source(pb::SourceOp {
                identifier: format!("docker-image://{image_ref}"),
                attrs: BTreeMap::new(),
            })),
            ..Default::default()
        })
    }

    /// The build context, sent by whoever runs the build (`buildctl --local <name>=<dir>`).
    pub(crate) fn create_local_source(&mut self) -> i64 {
        // With persistent BuildKit state, the next build reuses this copy and only the
        // changed files are sent again.
        let attrs = BTreeMap::from([("local.sharedkeyhint".into(), self.context_name.clone())]);
        self.add_op(pb::Op {
            op: Some(pb::op::Op::Source(pb::SourceOp {
                identifier: format!("local://{}", self.context_name),
                attrs,
            })),
            ..Default::default()
        })
    }

    pub(crate) fn create_exec(
        &mut self,
        name: &str,
        edges: &[(i64, i64)],
        mounts: Vec<pb::Mount>,
        meta: pb::Meta,
    ) -> i64 {
        // BuildKit numbers a step's outputs in the order of its mounts that have one,
        // whatever number a mount carries. The two must agree, or a later step, or the
        // image, would be built from another mount than the one the graph names.
        let mut numbered = mounts.iter().filter(|m| m.output >= 0).map(|m| m.output);
        assert!(
            numbered
                .by_ref()
                .zip(0..)
                .all(|(output, expected)| output == expected),
            "the outputs of {name:?} are not numbered in mount order"
        );
        let index = self.add_op(pb::Op {
            inputs: self.inputs(edges),
            op: Some(pb::op::Op::Exec(pb::ExecOp {
                meta: Some(meta),
                mounts,
                network: pb::NetMode::Unset as i32,
                security: pb::SecurityMode::Sandbox as i32,
                ..Default::default()
            })),
            ..Default::default()
        });
        self.names
            .insert(self.digests[index as usize].clone(), name.into());
        index
    }

    /// The op a definition ends with: it names the result and does nothing itself.
    pub(crate) fn create_output_reference(&mut self, edge: (i64, i64)) -> i64 {
        self.add_op(pb::Op {
            inputs: self.inputs(&[edge]),
            ..Default::default()
        })
    }

    /// A cache directory that outlives the build, keyed by namespace and path.
    ///
    /// `Shared`: BuildKit may run several of a build's steps at once, and package-manager
    /// caches (cargo registry, pip, npm) tolerate concurrent writers.
    pub(crate) fn cache_mount(&self, dest: &str, cache_path: &str) -> pb::Mount {
        let path = cache_path.trim_start_matches("/app/").replace('/', "-");
        pb::Mount {
            input: -1,
            dest: dest.into(),
            output: -1,
            mount_type: pb::MountType::Cache as i32,
            cache_opt: Some(pb::CacheOpt {
                id: format!("{}/{path}", self.cache_namespace),
                sharing: pb::CacheSharingOpt::Shared as i32,
            }),
            ..Default::default()
        }
    }

    /// Mounts input `input` (`-1`: an empty directory) writable; what the step leaves there
    /// is its output `output`. A step's outputs are numbered from 0 in the order of its
    /// mounts (`create_exec` checks).
    ///
    /// The only way this graph mounts an input, also one a step merely reads:
    ///
    /// - Writable with an output, like the root of a Dockerfile `RUN`, is an ordinary
    ///   overlay. A read-only mount of a snapshot with several layers is an overlay with no
    ///   upper directory, which BuildKit cannot mount under Sysbox.
    /// - Content-based caching is off. By default BuildKit keys a step's cache on a hash of
    ///   each input mounted whole, and the hash reads extended attributes: on a Kata node
    ///   whose virtiofs share has none, with BuildKit's state on an `emptyDir`, that fails
    ///   with "failed to create hash for : operation not supported". The hash would buy
    ///   little here: a step that reads the repository runs again for every commit anyway.
    pub(crate) fn layer_mount(&self, input: i64, output: i64, dest: &str) -> pb::Mount {
        pb::Mount {
            input,
            dest: dest.into(),
            output,
            mount_type: pb::MountType::Bind as i32,
            content_cache: pb::MountContentCache::Off as i32,
            ..Default::default()
        }
    }

    pub(crate) fn scratch_mount(&self, dest: &str) -> pb::Mount {
        pb::Mount {
            input: -1,
            dest: dest.into(),
            output: -1,
            mount_type: pb::MountType::Tmpfs as i32,
            tmpfs_opt: Some(pb::TmpfsOpt { size: 0 }),
            ..Default::default()
        }
    }

    /// The marshalled `pb.Definition`, as `buildctl build` reads it from stdin.
    pub(crate) fn to_bytes(&self) -> Vec<u8> {
        // Every op gets an entry, named or not: BuildKit's attestation processors reject a
        // definition with an op they find no metadata for ("op with unknown metas").
        let metadata = self
            .digests
            .iter()
            .map(|digest| {
                let description = self
                    .names
                    .get(digest)
                    .map(|name| BTreeMap::from([(CUSTOM_NAME.into(), name.clone())]))
                    .unwrap_or_default();
                let metadata = pb::OpMetadata {
                    description,
                    ..Default::default()
                };
                (digest.clone(), metadata)
            })
            .collect();
        pb::Definition {
            def: self.ops.iter().map(|op| op.encode_to_vec()).collect(),
            metadata,
            source: None,
        }
        .encode_to_vec()
    }
}

fn digest(bytes: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}

/// A definition as text, one op per line with its inputs as op numbers: for `--dry-run` and
/// for tests.
pub fn describe(definition: &[u8]) -> Result<String> {
    let definition = pb::Definition::decode(definition)?;
    let ops = definition
        .def
        .iter()
        .map(|bytes| Ok((digest(bytes), pb::Op::decode(&bytes[..])?)))
        .collect::<Result<Vec<_>>>()?;
    let number = |wanted: &str| {
        ops.iter()
            .position(|(digest, _)| digest == wanted)
            .map_or("?".to_string(), |i| i.to_string())
    };

    let mut out = String::new();
    for (i, (digest, op)) in ops.iter().enumerate() {
        let inputs = op
            .inputs
            .iter()
            .map(|input| format!("{}:{}", number(&input.digest), input.index))
            .collect::<Vec<_>>()
            .join(" ");
        let platform = op
            .platform
            .as_ref()
            .map(|p| format!("{}/{}", p.os, p.architecture))
            .unwrap_or_default();
        match &op.op {
            Some(pb::op::Op::Source(source)) => {
                out.push_str(&format!("{i} source {}", source.identifier));
                for (key, value) in &source.attrs {
                    out.push_str(&format!(" {key}={value}"));
                }
                out.push_str(&format!(" [{platform}]\n"));
            }
            Some(pb::op::Op::Exec(exec)) => {
                let name = definition
                    .metadata
                    .get(digest)
                    .and_then(|m| m.description.get(CUSTOM_NAME))
                    .map(String::as_str)
                    .unwrap_or_default();
                out.push_str(&format!("{i} exec {name:?} inputs: {inputs}\n"));
                if let Some(meta) = &exec.meta {
                    out.push_str(&format!("    args: {:?}\n", meta.args));
                    if !meta.env.is_empty() {
                        out.push_str(&format!("    env: {:?}\n", meta.env));
                    }
                }
                for mount in &exec.mounts {
                    out.push_str(&format!("    {}\n", describe_mount(mount)));
                }
            }
            Some(_) => out.push_str(&format!("{i} other {inputs}\n")),
            None => out.push_str(&format!("{i} result {inputs}\n")),
        }
    }
    Ok(out)
}

fn describe_mount(mount: &pb::Mount) -> String {
    let source = match pb::MountType::try_from(mount.mount_type) {
        Ok(pb::MountType::Cache) => {
            let id = mount.cache_opt.as_ref().map_or("", |c| c.id.as_str());
            format!("cache {id}")
        }
        Ok(pb::MountType::Tmpfs) => "tmpfs".into(),
        _ if mount.input < 0 => "empty".into(),
        _ => format!("input {}", mount.input),
    };
    let mut line = format!("{} <- {source}", mount.dest);
    if mount.readonly {
        line.push_str(" (read-only)");
    }
    if mount.output >= 0 {
        line.push_str(&format!(" -> output {}", mount.output));
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_parses_and_prints() {
        let amd64: Platform = "linux/amd64".parse().unwrap();
        assert_eq!(
            (amd64.os.as_str(), amd64.architecture.as_str()),
            ("linux", "amd64")
        );
        assert_eq!(amd64.to_string(), "linux/amd64");
        assert_eq!(
            "linux/arm/v7".parse::<Platform>().unwrap().to_string(),
            "linux/arm/v7"
        );
        for bad in ["", "linux", "linux/", "/amd64", "linux/arm/v7/x"] {
            assert!(bad.parse::<Platform>().is_err(), "{bad:?}");
        }
    }

    #[test]
    #[should_panic(expected = "not numbered in mount order")]
    fn a_step_whose_outputs_are_out_of_order_is_refused() {
        let mut builder = LLBBuilder::new("context", &"linux/amd64".parse().unwrap(), "x");
        let image = builder.create_image_source("example.com/image");
        // BuildKit would hand out / as output 0 and /out as output 1.
        let mounts = vec![
            builder.layer_mount(0, 1, "/"),
            builder.layer_mount(-1, 0, "/out"),
        ];
        builder.create_exec("step", &[(image, 0)], mounts, pb::Meta::default());
    }

    #[test]
    fn cache_ids_are_namespaced() {
        let builder = LLBBuilder::new("context", &"linux/amd64".parse().unwrap(), "team-a/myapp");
        let id = |path| builder.cache_mount("/x", path).cache_opt.unwrap().id;
        assert_eq!(id("target"), "team-a/myapp/target");
        assert_eq!(
            id("/app/node_modules/.cache"),
            "team-a/myapp/node_modules-.cache"
        );
        assert_eq!(id("/root/.npm"), "team-a/myapp/-root-.npm");
    }
}
