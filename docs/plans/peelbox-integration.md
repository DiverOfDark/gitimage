# Plan: builds without a Dockerfile (peelbox into gitimage)

Status: agreed on 2027-01-02, built as stacked pull requests, one per phase. Source: peelbox
`5beadef` (v0.6.0).

## Goal

A GitImage with `spec.build.builder: Detect` builds a repository that has no Dockerfile.
Detection picks the stack, peelbox's LLB generator describes a distroless Wolfi image, and the
existing BuildKit pod builds and pushes it. Dockerfile builds do not change.

Not in the first version: multi-platform images, build secrets, peelbox's gRPC client, a
BuildKit frontend image, automatic fallback when a Dockerfile is missing.

## Decisions

Agreed on 2027-01-02.

1. **Build toolchains.** Wolfi packages only, not official language images for the build
   stage: interpreted languages need the Wolfi runtime anyway. When the repository asks for a
   version the index does not list, the substitution is reported, never silent.
2. **API shape.** `spec.build.builder: dockerfile | detect` plus `spec.build.detect.service`
   (lowercase, like `onNewCommit: wait | cancel`).
3. **Crate names.** Keep `peelbox-*` inside `crates/`, so the builder keeps its identity and
   can ship on its own later.
4. **Import method.** Plain copy with the peelbox sha in the commit message, not a history
   import.
5. **The peelbox repository, CLI and gRPC client.** Untouched until phase 3 is done; decided
   then.

## What comes over

| peelbox part | Lines | Fate |
| --- | --- | --- |
| `core` (`UniversalBuild` schema) | 1.0k | import |
| `wolfi` (package index) | 0.4k | import, fetch reworked |
| `detect` (45 manifest parsers) | 20.6k | import |
| `pipeline` (service, validation) | 0.6k | import |
| `buildkit/src/llb` (builder, strategy) | 0.9k | import as `peelbox-llb` |
| `buildkit` (gRPC client) | 5.1k | not imported |
| `cli` | 4.1k | not imported; the static test harness is ported |
| fixtures and compat snapshots | 90 + 254 | import |

## Build flow in Detect mode

```
init  clone     unchanged                    -> /workspace, meta/commit-time
init  plan      new, gitimage image          -> meta/llb.pb, meta/output-attrs, meta/plan.json
main  buildkit  buildctl, LLB on stdin       -> image pushed to the controller endpoint
```

`plan` is its own init container because it parses untrusted repository content. It gets the
workspace read-only and no git credentials, which `clone` has mounted.

The `buildkit` container keeps its image and launcher. Its arguments change:

- dropped: `--frontend`, `--local=dockerfile`, every `--opt=`
- kept: `--local=context`, the push `--output`, `--import-cache`, `--export-cache`,
  `--progress=rawjson`
- the wrapper reads `meta/output-attrs`, appends it to `--output`, and redirects stdin from
  `meta/llb.pb`, the same pattern as `commit_time_wrapper` in
  [job.rs](../../crates/gitimage-controller/src/job.rs)

What each Dockerfile-mode input becomes:

| Input | Dockerfile mode | Detect mode, first version |
| --- | --- | --- |
| revision, source and configured labels | `--opt=label:` | image config `Labels`, passed to `plan` |
| `spec.build.args` | build args | build-stage environment variables |
| `GITIMAGE_REBUILD` | build arg | build environment variable when set, so it busts the cache |
| commit time | build arg | image `created` and `source-date-epoch` |
| `spec.build.secrets` | `--secret` | rejected with `InvalidSpec` |
| `build.platforms` | `--opt=platform` | exactly one platform, otherwise the build fails with a clear reason |
| `build.extraOpts` | `--opt` | ignored |
| cache mode | import and export | unchanged |

## Phases

First usable result, a pod running from a repository with no Dockerfile in kind, comes after
phase 3: about 4 to 6 working days. The whole plan is about 7 to 11. These are estimates.

### Phase 1: import and clean (1 to 1.5 days)

1. Copy the four crates and `llb/` into `crates/peelbox-*`. Apache-2.0, edition 2024,
   workspace lints, workspace dependency versions.
2. Remove what gitimage's policy rejects: `openssl-sys` (use the workspace's rustls
   `reqwest`), `bincode` (delete the binary index cache), the stale lockfile entries.
3. Wolfi index: parsing stays in the crate and stays synchronous; fetching moves to the
   caller; the architecture becomes a parameter instead of the hardcoded `x86_64`.
4. `peelbox-llb` depends on `prost` only. Take `ops.proto` from BuildKit v0.35.2, check the
   generated Rust in, add `hack/gen-llb-proto.sh`. No `protoc` in CI or in the Docker build.
5. Port the static fixture tests to run under `cargo test --workspace`. Replace the 11.5 MB
   APKINDEX test tarball with a names-only snapshot. Delete the leftover LLM references.

Done when: `cargo fmt`, `cargo clippy -D warnings`, `cargo test --workspace` and
`cargo deny check` are green, including the imported unit tests and the fixture tests.

### Phase 2: `gitimage plan` and the buildctl spike (1 to 2 days)

1. New subcommand `gitimage plan`: detect, validate, pick the service, generate LLB, write
   `llb.pb`, `output-attrs` and `plan.json`. `--dry-run` prints the plan for local use.
2. Exit codes, in the style of `CLONE_EXIT_UNCHANGED`: one for "nothing detected", one for
   "several services, none chosen" with the names in the message.
3. Generator changes: platform from an argument; cache-mount namespace is
   `<namespace>/<gitimage>`; context excludes reduced to `.git/`; labels and `created` in the
   image config.
4. Spike before touching the Job: plan three fixtures (Rust, Node, Python) and feed
   `moby/buildkit:v0.35.2-rootless` by hand through `buildctl-daemonless.sh`.

The spike must show that stdin reaches `buildctl` through the launcher, that
`containerimage.config` is honoured with `push=true`, that v0.35.2 accepts the definition, and
that each container starts and answers on its port.

Done when: three images built by stock `buildctl` run. If the image config is not honoured,
stop: a frontend image becomes the plan instead.

### Phase 3: controller wiring (2 to 3 days)

1. API: `builder` and `detect.service` on `BuildSpec`; regenerate the CRD and the chart.
2. Job: add the `plan` init container and the Detect-mode arguments and wrapper. Snapshot
   tests for both modes; the Dockerfile-mode snapshots must not change.
3. Reconciler: map the `plan` exit codes to a new `DetectFailed` reason; reject unsupported
   combinations with `InvalidSpec`.
4. Status and UI: record the detected stack on the build record, show it in the build view,
   emit an Event for version substitutions.
5. e2e: a repository with no Dockerfile in the kind flow, on privileged and gVisor at least.
   Docs: a guide page, the spec reference, the crate table, the security page, the README.

Done when: the kind e2e is green with the new case.

### Phase 4: container regression suite (1 to 2 days)

1. Port peelbox's container harness to drive `gitimage plan` and `buildctl` against a
   BuildKit container, run the image, and probe its port and health endpoint.
2. Start with the ten fixtures peelbox already tested this way.
3. Run it as ignored tests plus a scheduled CI job, together with the railpack and nixpacks
   compat snapshots. Not on every pull request: it is slow and needs the network.

Done when: the ten fixtures build, start and answer in CI.

### Phase 5: image hardening (2 to 3 days)

This is where the LLB generator earns its place. The suite from phase 4 is the safety net.

1. Run as non-root: `User: 65532:65532`, artifacts owned by that user.
2. Keep the apk installed-packages database so scanners and the SBOM see the Wolfi packages.
   Delete only the apk binary. The "no apk traces" test becomes "no apk binary".
3. Pin `wolfi-base` and `glibc-dynamic` by digest at plan time; record them in `plan.json`.
4. Attestations: pass `attest:sbom` and `attest:provenance` as options, and add a test that
   the attestation manifest exists.
5. Quote paths in the artifact copy script.

Done when: a scanner lists the Wolfi packages of a built image, the image runs under
`runAsNonRoot: true`, and the phase 4 fixtures still pass.

### Later, not scheduled

- Build secrets as LLB secret mounts.
- A fetch step followed by a compile step with no network.
- Mirrors and configurable base images for clusters without internet egress.
- A frontend image, which brings multi-platform builds and works with `docker buildx`.
- The standalone `peelbox` CLI and the fate of the gRPC client.

## Risks

1. **The buildctl path.** It worked in peelbox's CI in January 2026 on an older BuildKit and
   without the launcher script. Phase 2's spike settles it before any controller work.
2. **Detection upkeep.** Every repository that fails to build becomes a gitimage issue.
   Detect is opt-in per GitImage, and the docs name the stacks covered by container tests as
   supported and the rest as best effort.
3. **Isolation modes.** The graph uses merge operations and scratch mounts. They are untested
   under the native snapshotter that some gVisor releases need; hence gVisor in phase 3.
4. **Network.** Every Detect build downloads the 11.5 MB package index and pulls from
   `cgr.dev`. It needs internet egress or explicit rules for `packages.wolfi.dev` and `cgr.dev`.
5. **Wolfi versions.** The index still lists old streams (`nodejs-16`, `rust-1.69` and
   `openjdk-8` in the April 2026 snapshot), so most pinned versions resolve. Whether those old
   packages still get fixes is not checked.

## Verified and assumed

Verified on 2027-01-02:

- The four detection crates pass 355 unit tests on rustc 1.99, with 2 clippy warnings.
- `inventory::submit!` compiles under `unsafe_code = "forbid"` on edition 2024.
- gitimage's `deny.toml` on the four crates gives 16 errors: the `openssl-sys` ban,
  `bincode`, ten stale-lockfile advisories, four missing license fields.
- peelbox's CI piped LLB into `buildctl` with the image config as an output attribute
  (commits `8ca3f0e`, `9202579`, `8c7190c`).
- peelbox's image config sets no `User`; `amd64` is hardcoded in three places; no test checks
  that an attestation exists.

Verified in phase 2 with `hack/plan-smoke.sh` (Rust, Node and Python fixtures on
`moby/buildkit:v0.35.2-rootless`):

- Stdin passes through `buildctl-daemonless.sh`, and v0.35.2 accepts the definition.
- The image config attribute is honoured on a pushed image: entry point, working directory,
  labels, exposed ports and `created`.
- The three images start and answer HTTP.

Found in phase 4 (every fixture built and run, 2027-01-02): 85 of 93 services work. The
eight that do not fail for reasons outside detection's logic: a package Wolfi dropped
(Elixir), dependencies pinned behind the newest toolchain (Ruby, Rust with an old
`openssl-sys`, Zig), and a workspace member with nothing to run.

Found in phase 5:

- Running as non-root broke seven fixtures that worked as root. The image's user had no
  passwd entry, so `HOME` was `/` and npm could not create its cache; and Yarn's entry point
  ran `corepack enable`, which links into `/usr/bin`. Both are fixed, and the full run then
  matched the run as root.
- Attestation options do take effect without a frontend, once the definition carries
  metadata for every op. The push becomes an index with an attestation manifest.
- Scanners did not need the apk database: Trivy and BuildKit's SBOM scanner already listed the
  packages from the SBOM file each Wolfi package ships (`/var/lib/db/sbom`). Keeping the
  database makes it agree with them; it was not the fix this plan took it for.
- The build image is not pinned at plan time (phase 5, item 3). Resolving a tag from the
  `plan` container needs a second registry client that bypasses BuildKit's mirror settings,
  and BuildKit resolves the same tag seconds later anyway. The provenance attestation records
  the digest it resolved to.

Found by the e2e matrix, which changed the graph three times:

- **Sysbox** cannot mount a read-only snapshot with several layers (an overlay with no upper
  directory). Every mount of an input is now writable and has an output, as the root of a
  Dockerfile `RUN` is.
- **Kata**, with BuildKit's state on an `emptyDir` (a virtiofs share without xattrs), fails
  whatever lists xattrs. BuildKit's content hash of a mounted input does, so the graph turns
  content-based caching off for its mounts. Its merge of layers does too, so the image is no
  longer a layer of packages merged onto Chainguard's `glibc-dynamic`: the runtime root is
  built from Wolfi packages alone, including the five that image holds. There is no base
  image under it any more, and the apk database names every package in it.
- BuildKit numbers a step's outputs in the order of its mounts, whatever number a mount
  carries. Getting that wrong exported the build's root as the image; building three
  fixtures caught it before it was pushed, and the builder now refuses a step numbered
  otherwise.

With those changes the detect e2e cases pass on a local kind cluster under privileged,
gVisor, Sysbox and Kata isolation with registry storage.

Still not run locally: S3 storage, and Kata on S3.
