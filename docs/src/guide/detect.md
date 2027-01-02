# Builds without a Dockerfile

With `builder: detect`, a repository needs no Dockerfile. GitImage reads its manifests
(`Cargo.toml`, `package.json`, `go.mod`, `pyproject.toml`...), decides how to build and run
it, and builds a distroless image from [Wolfi](https://github.com/wolfi-dev) packages.

**Experimental.** Detection covers the common shape of each stack, not every repository. A
Dockerfile always works; `builder: detect` is for the repositories where it is not worth
writing one.

```yaml
apiVersion: gitimage.dev/v1alpha1
kind: GitImage
metadata: { name: myapp, namespace: team-a }
spec:
  url: https://github.com/you/myapp.git
  build:
    builder: detect
```

`kubectl get gi myapp -o jsonpath='{.status.builds[0].detected}'` shows what was found, for
example `Rust/Cargo/Actix Web`. So does the status UI, next to each build.

## Try it on your machine first

The controller's binary plans a build without building it:

```sh
docker run --rm -v "$PWD:/src:ro" ghcr.io/diverofdark/gitimage plan --context-dir /src --dry-run
```

It prints what was detected (packages, build commands, the files copied into the image, the
entry point, the port) and the build graph. Nothing is written and nothing is built.

## What gets built

The build Job gets a second init container, `plan`, between `clone` and BuildKit. It reads the
checkout, holds no git credentials, and writes the build graph for BuildKit. The graph:

1. installs the build packages on `cgr.dev/chainguard/wolfi-base` and runs the build commands,
   with the repository at `/app` and cache mounts for the package manager's caches;
2. installs the runtime packages into an empty directory, with the few packages every image
   needs (a minimal Wolfi system, CA certificates, and the C and C++ runtimes);
3. copies the build's artifacts into that directory, which is the image.

The image starts from nothing, not from a base image: every file in it comes from a Wolfi
package or from the build. It has no package manager, and no shell unless the runtime needs
one. Its timestamps are the commit's, not the build's. It is pushed, cached, gated and rolled
out exactly like an image built from a Dockerfile.

The image runs as user and group 65532 (`nonroot`, home `/home/nonroot`), and what the build
copied into it belongs to that user, so the application can write next to itself. It passes
`runAsNonRoot: true`. An application that needs root (to write under `/var`, say) needs
`securityContext.runAsUser: 0` on the workload.

The image keeps apk's database of installed packages (`/usr/lib/apk/db/installed`) and the
SBOM file each Wolfi package ships, but no `apk` binary: a vulnerability scanner sees the
packages, and nothing in the image can add one.

## Settings

| Setting | With `builder: detect` |
| --- | --- |
| `build.context` | the directory detection looks at, and the build context |
| `build.detect.service` | which service to build when `context` holds several; see below |
| `build.args` | environment variables of the build commands, not build args |
| `build.secrets` | not supported yet: the GitImage fails with `InvalidSpec` |
| `build.dockerfile` | ignored |
| the chart's `build.platforms` | one platform; with several the GitImage fails with `InvalidSpec` |
| the chart's `build.labels` | image labels, as for a Dockerfile build |
| the chart's `build.extraOpts` | only the attestation options (`attest:sbom`, `attest:provenance`) apply; the rest are options of the Dockerfile frontend |

## Several services in one repository

A workspace or a monorepo holds several services, and a GitImage builds one image. Either
point `build.context` at the service's directory, or, when the service needs the whole
repository to build (a Cargo or pnpm workspace), name it:

```yaml
build:
  builder: detect
  detect: { service: api }
```

Without a choice the build fails with `DetectFailed` and the message lists the names:
`several services found (api, worker): choose one (spec.build.detect.service)`.

## When detection fails

| `Failed` reason | Meaning |
| --- | --- |
| `DetectFailed`, `nothing to build` | no manifest detection understands under `build.context` |
| `DetectFailed`, `several services found` | set `build.detect.service` |
| `DetectFailed`, anything else | `plan` could not run, for example it could not download the Wolfi package index; it was retried twice first |
| `BuildFailed` | detection chose commands that do not build this repository; the message is the failing step |

A failed build is not retried by itself. After changing the spec, rebuild the commit:
`kubectl annotate gi myapp gitimage.dev/rebuild=$(date +%s) --overwrite`. With
`builder: detect`, a rebuild runs the build commands again instead of reusing their cached
results.

If detection gets your repository wrong, write a Dockerfile; `gitimage plan --dry-run` shows
the commands to start from.

## SBOM and provenance

The chart's attestation options apply to these builds as they do to Dockerfile builds:

```yaml
build:
  extraOpts:
    "attest:sbom": ""
    "attest:provenance": "mode=max"
```

The image is then pushed as an index holding the image and an attestation manifest. The SBOM
lists the Wolfi packages; the provenance records the two base images with the digests they
resolved to, which is the only record of them: the build refers to both by `:latest`.

## Versions

Toolchains and runtimes are Wolfi packages (`nodejs-22`, `python-3.13`, `go-1.25`). Detection
reads the version the repository asks for (`.nvmrc`, `rust-toolchain.toml`, `go.mod`,
`.python-version`, `mise.toml`...) and picks the matching package. When Wolfi does not have
that version, the build uses another and says so in `detected`:
`Go/go mod (go-1.25 instead of go-1.18)`.

## What it needs from the network

Build pods must reach `packages.wolfi.dev` (the package index and the packages) and `cgr.dev`
(the image the build steps run in), on top of what the repository's own build downloads. That
is the default (`buildPolicy.egress.allowInternet: true`).

It works in every isolation mode with the default BuildKit state volume, including Kata nodes
whose virtiofs shares have no xattr support: the build graph neither merges layers nor asks
BuildKit to hash file contents, the two operations that need xattrs there.

## What detection knows

Detection has test repositories for these stacks: C and C++ (Make, CMake, Meson), Clojure,
Deno, .NET (C#, F#), Elixir, Go, Haskell, Java and Kotlin (Maven, Gradle), Node.js (npm, pnpm,
Yarn, and the common frameworks), PHP, Python (pip, Poetry, Pipenv, PDM, Conda), Ruby, Rust,
Scala and Zig. For each, a test pins what detection decides.

Deciding is not building. `hack/plan-smoke.sh` builds those repositories for real and runs
the images: on 2027-01-02, 85 of their 93 services built, started and answered. The 77
fixtures behind them are in `hack/plan-smoke.known-good`, and a weekly workflow builds them
again, because the packages and base images they are built from keep moving.

The eight that did not work show what to expect when a stack does not build:

| Fixture | Why |
| --- | --- |
| Elixir (2) | Wolfi has no `elixir` package any more; the plan fails and says so |
| Ruby with Sinatra (2) | detection picks the newest Ruby, which the pinned Sinatra does not load on |
| Rust with `openssl-sys` 0.9.111 | it does not build against the OpenSSL Wolfi ships |
| Zig (2) | the sources do not compile with the Zig version Wolfi ships |
| one member of a uv workspace | a library with nothing to run |

None of these is specific to one repository: a stack whose toolchain Wolfi drops, or a
dependency pinned behind the newest toolchain, fails the same way. Pin the toolchain version
in the repository (see [Versions](#versions)), or write a Dockerfile.
