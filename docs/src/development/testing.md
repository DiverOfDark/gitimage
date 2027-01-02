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

## Building fixtures for real

`hack/plan-smoke.sh` builds fixtures the way a build Job does without a Dockerfile:
`gitimage plan`, then the chart's BuildKit image with stock `buildctl` through the Job's shell
wrapper, pushing to a throwaway registry. Each image must start and answer on the port
detection found. It needs docker, jq, curl and the internet, so `cargo test` does not run it.

```sh
./hack/plan-smoke.sh                     # rust-cargo node-npm python-pip, about 3 minutes
./hack/plan-smoke.sh go-mod java-maven   # any fixture directory name
```
