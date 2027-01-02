# Architecture

One Rust binary (`gitimage`) with subcommands `controller`, `webhook`, `node`, `clone`, `plan`,
`crdgen`, `check-config`, built on kube-rs, axum, gix and russh. No `git` or `ssh` binary, no
OpenSSL.

| Crate | Role |
| --- | --- |
| `gitimage-api` | CRD types, annotation keys, the strict `Config` |
| `gitimage-git` | ref resolution, gix fetch and checkout, russh ssh transport with known_hosts checks, host tree APIs |
| `gitimage-oci` | OCI distribution routes (push endpoint and node server), S3 / registry / memory storage, push tokens |
| `gitimage-controller` | reconciler state machine, Job builder, gate releaser, roller, hooks, GC, isolation check, TLS bootstrap, status UI API (`ui/`, with the web app from the top-level `ui/` embedded by `build.rs`) |
| `gitimage-webhook` | pure `mutate(pod) -> patch`, guard, axum handler |
| `gitimage-node` | localhost-only read-only OCI server |
| `gitimage-tls` | CA and certificates, hot-reloading TLS listeners |
| `gitimage-plan` | `gitimage plan`: detection on a checked-out context, the LLB definition and image config for BuildKit |

Builds without a Dockerfile come from peelbox, which keeps its own crate names:

| Crate | Role |
| --- | --- |
| `peelbox-core` | `UniversalBuild`: what detection decides about one service (packages, commands, caches, artifacts, entry point, ports) |
| `peelbox-wolfi` | the Wolfi package index: which packages and versions exist |
| `peelbox-detect` | static detection: manifest parsers and framework detectors, a repository to one `UniversalBuild` per service |
| `peelbox-pipeline` | `DetectionService`: detection, then validation of its result against the index |
| `peelbox-llb` | the BuildKit LLB graph of a distroless Wolfi image for a `UniversalBuild` |

`gitimage plan` turns a checked-out repository into an LLB definition, which stock
`buildctl build` reads from stdin with no frontend, and an image config, which travels as the
`containerimage.config` attribute of `--output`. For a GitImage with `builder: detect` the
Job builder adds it as the `plan` init container after `clone`, and wraps BuildKit's command
so that `buildctl` gets both (`planned_build_wrapper` in `job.rs`). `gitimage plan
--context-dir . --dry-run` prints what it would build.
[The plan](https://github.com/DiverOfDark/gitimage/blob/main/docs/plans/peelbox-integration.md)
lists what is still to do.

`peelbox-llb/src/pb.rs` is BuildKit's `ops.proto` compiled to Rust and
checked in: `hack/gen-llb-proto.sh <buildkit tag>` regenerates it, with no `protoc`.

The design documents (PRD and implementation design) record the decisions and trade-offs.
