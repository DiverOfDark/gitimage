# Testing

```sh
cargo test --workspace                 # unit, storage, router, snapshot tests
./hack/oci-conformance.sh              # OCI distribution-spec conformance
./hack/check-chart-config.sh           # chart renders configs the controller accepts
./hack/e2e/run.sh s3 gvisor            # kind e2e: registry|s3 x privileged|gvisor|kata-qemu|sysbox
KEEP=1 ./hack/e2e/run.sh registry privileged   # keep the cluster for debugging
E2E_PERSISTENT=1 ./hack/e2e/run.sh registry gvisor   # with build.stateVolume.persistent
```

The e2e environment is a kind cluster with its own kubeconfig (`hack/.kubeconfig`) plus a
registry, SeaweedFS (S3) and Gitea as containers on the `kind` network. The suite drives Gitea
through its API and covers: commit to running digest, rollouts, tags, monorepo reuse, hooks,
build secrets, private repos over ssh with host-key checks and over https with a private CA
(`caBundle`, through an nginx in front of Gitea), the cross-tenant guard and `sharedWith`, failed builds
and rebuilds (of failed and of built commits), GC, and `IsolationUnavailable`.

## Detection fixtures

`cargo test --workspace` also runs detection over the sample repositories in
`crates/peelbox-pipeline/tests/fixtures/` and compares each result with the fixture's
`universalbuild.json`. They run against a frozen Wolfi package index, with no network.

```sh
cargo test -p peelbox-pipeline --test static_e2e -- rust-cargo   # one fixture
PEELBOX_UPDATE_SNAPSHOTS=1 cargo test -p peelbox-pipeline --test static_e2e   # rewrite snapshots
./hack/update-wolfi-test-index.sh      # refresh the frozen index, then rewrite the snapshots
```

A second, larger set is the example repositories of railpack and nixpacks: 254 snapshots in
`crates/peelbox-pipeline/tests/compat-snapshots/`. The examples are not in this repository, so
those tests exist only after fetching them:

```sh
./hack/fetch-compat-fixtures.sh        # into target/external/, at the pinned commits
cargo test -p peelbox-pipeline --test static_e2e -- compat
```

## Building fixtures for real

`hack/plan-smoke.sh` builds fixtures the way a build Job does with `builder: detect`:
`gitimage plan`, then the chart's BuildKit image with stock `buildctl` through the Job's shell
wrapper, pushing to a throwaway registry. It then runs each image and checks it: the text in
the fixture's `expected_output.txt` (the image runs to completion) or `expected_log.txt` (it
keeps running), otherwise an HTTP answer on the port detection found. It needs docker, jq,
curl and the internet, so `cargo test` does not run it.

```sh
./hack/plan-smoke.sh                     # rust-cargo node-npm python-pip, about 3 minutes
./hack/plan-smoke.sh go-mod java-maven   # any fixture directory name
./hack/plan-smoke.sh ~/src/my-app        # or any directory
./hack/plan-smoke.sh railpack/go-mod     # a fetched railpack or nixpacks example
./hack/plan-smoke.sh --known-good        # the list in hack/plan-smoke.known-good
./hack/plan-smoke.sh --all               # every fixture; hours
```

Results are in `target/plan-smoke/results.tsv`, with each build's and run's log next to it.

## The weekly fixtures workflow

`.github/workflows/fixtures.yml` runs both of the above every Monday and on demand: the compat
snapshots, and `hack/plan-smoke.sh --known-good`. It is separate from the pipeline because it
depends on things outside this repository: two other projects' examples, and `:latest` base
images and Wolfi packages that change under a fixed commit. A fixture that detection builds
correctly belongs in `hack/plan-smoke.known-good`; the workflow then fails when it stops
building.

To run it by hand:

- **On a pull request**, add a label: `run:compat` runs every compat snapshot against the
  pull request, `run:fixtures` builds and runs the known-good list. To run again, remove the
  label and add it back. Only people who can label pull requests can start it, and a pull
  request from a fork runs on GitHub's runners.
- **On any branch**, use Actions > fixtures > Run workflow, or
  `gh workflow run fixtures.yml --ref <branch> -f run=compat`. `run` is `both`, `compat` or
  `build`; `fixtures` takes other `hack/plan-smoke.sh` arguments (`--all`, `--compat`, fixture
  names). GitHub offers this only for a workflow that is already on the default branch.
