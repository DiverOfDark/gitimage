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
