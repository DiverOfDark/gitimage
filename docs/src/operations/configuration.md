# Helm values

| Value | Default | Meaning |
| --- | --- | --- |
| `buildPolicy.isolation.mode` | required | `runtimeClass`, `userns` or `privileged` |
| `buildPolicy.isolation.runtimeClassName` | | RuntimeClass for `runtimeClass` mode |
| `buildPolicy.isolation.allowPrivileged` | `false` | must be `true` for `privileged` |
| `buildPolicy.isolation.privilegedInSandbox` | `false` | rootful BuildKit inside the sandbox (Kata) |
| `buildPolicy.isolation.rootfulInSandbox` | `false` | rootful BuildKit, unprivileged, `hostUsers: false` (Sysbox); runtimeClass only, excludes `privilegedInSandbox` |
| `buildPolicy.egress.allowInternet` | `true` | build pods may reach the internet |
| `buildPolicy.egress.denyClusterCIDRs` | `true` | except `network.clusterCIDRs` |
| `buildPolicy.egress.extraRules` | `[]` | NetworkPolicy egress rules added for build pods, each with `to`; see [In-cluster registry mirrors](#in-cluster-registry-mirrors) |
| `network.clusterCIDRs` | `[]` | pod and service CIDRs, IPv4 and IPv6 |
| `storage.type` | `registry` | `registry` or `s3` |
| `storage.registry.url`, `.pushSecret`, `.pullSecret`, `.insecure` | | registry mode |
| `storage.s3.bucket`, `.endpoint`, `.region`, `.secret`, `.readOnlySecret`, `.pathStyle` | | s3 mode |
| `build.image` / `build.rootfulImage` | `moby/buildkit:v0.34.2-rootless` / `moby/buildkit:v0.34.2` | BuildKit images |
| `build.activeDeadline` | `1h` | per build |
| `build.platforms` | `[linux/amd64]` | more than one builds a multi-arch index |
| `build.cache` | `max` | `max`, `min` or `off` |
| `build.labels`, `build.extraOpts`, `build.defaultResources` | | applied to every build |
| `build.stateVolume.medium`, `.sizeLimit` | `""` | emptyDir for BuildKit's state; `Memory` = tmpfs |
| `build.stateVolume.block` | unset | `{storageClassName, size, fsType: ext4\|ext3, formatImage}`: raw block ephemeral PVC per build, formatted and mounted in the pod (Kata on Talos) |
| `build.stateVolume.labels`, `.annotations` | `{}` | extra metadata on the state PVCs (`block` or `persistent`), e.g. `velero.io/exclude-from-backup: "true"` |
| `build.stateVolume.persistent` | unset | `{size, storageClassName, minFreeSpace}`: one PVC per GitImage kept between builds; see [Persistent build cache](#persistent-build-cache) |
| `build.buildkitdConfig` | `""` | appended to the build pods' `buildkitd.toml` (registry mirrors, private registries) |
| `hooks.baseURL`, `hooks.ingress.*` | | push hooks |
| `ui.enabled`, `ui.baseURL`, `ui.auth.*`, `ui.ingress.*` | `false` | [status UI](ui.md) on port 8082; `ui.auth.mode` is `none` or `oidc` |
| `controller.replicas`, `webhook.replicas` | `2` | |
| `controller.extraEnv` | `[]` | extra env for the controller |
| `controller.pinTemplateImage` | `false` | also write the built image into workload templates, for scanners ([Workloads](../guide/workloads.md#image-scanners)) |
| `webhook.crossTenantNamespaces` | `[]` | namespaces whose pods may use any namespace's GitImage images (image scanners) |
| `node.port`, `node.healthPort` | `25050`, `25051` | gitimage-node host ports |
| `podMonitor.enabled` | `false` | Prometheus Operator PodMonitor |
| `logFormat`, `logLevel` | `json`, `info,kube=warn` | |
| `extraObjects` | `[]` | extra manifests installed with the release |

## Persistent build cache

By default every build starts BuildKit on an empty state volume and gets its cache from the
registry (`build.cache`): a step that misses the cache first downloads every layer below it,
and `RUN --mount=type=cache` (cargo, npm, ccache) always starts empty. With
`build.stateVolume.persistent` each GitImage gets a PVC, `<name>-buildkit`, that its builds
reuse:

```yaml
build:
  stateVolume:
    persistent:
      size: 20Gi
      storageClassName: local-path   # default class if unset
      minFreeSpace: 25%              # free space each build starts with (default)
```

- **Cache.** Cache hits are local, nothing is downloaded, and cache mounts keep their contents.
  Keep `build.cache` on: it fills a new PVC (first build, after a reset or a settings change).
- **Space.** Before each build, BuildKit prunes its least recently used cache until at most 80%
  of `size` is used and enough is free for the build: `minFreeSpace` (a quantity such as
  `8Gi`, or a percentage of `size`; default `25%`), or 1.25 times the most any of the last five
  builds grew the state by, if that is more. The build log says what was pruned, by kind
  (cache mounts, layers, base images, build contexts). A volume with under 5% free after the
  prune (BuildKit could not start on it, or files it does not track fill it) is emptied: it
  holds only a cache. Then `fstrim` hands the free space back to thin-provisioned storage
  (Ceph RBD, LVM thin), which otherwise keeps what pruning freed allocated; it needs rootful
  BuildKit, and the build log says when it could not. BuildKit's own garbage collection keeps
  to the same limits.
- **Size per GitImage.** `spec.build.stateVolumeSize` (e.g. `40Gi`) replaces `size` for one
  GitImage: a smaller default for most apps, more for the one big build. A percentage
  `minFreeSpace` follows it; a fixed one must stay below 90% of it, or the GitImage is
  `Failed` with reason `InvalidSpec`. Changing it recreates the PVC, emptying the cache.
- **Out of space.** A build that fills the volume anyway is retried once on an emptied volume
  (Event `OutOfSpace`); if that fails too, the build needs more than `size`, and the GitImage
  is `Failed` with reason `OutOfSpace` saying so. The status UI shows the volume's use, what
  was pruned, and how much recent builds needed. On storage that does not enforce the size,
  such as `local-path`, free space is that of the node's filesystem.
- **One build at a time.** The PVC is `ReadWriteOnce` and BuildKit locks its state dir, so with
  `onNewCommit: cancel` the next build starts once the cancelled build's pod is gone (status:
  `waiting for the cancelled build of <sha> to stop`).
- **Placement.** Builds of a GitImage run where its PVC can be attached: its zone, or its node
  with `local-path`. Network block storage adds a few seconds of attach time per build.
- **Reset.** `kubectl delete pvc <name>-buildkit`; the controller creates a new one for the next
  build. It also recreates the PVC itself when the isolation layout (rootful or rootless),
  `size`, `storageClassName` or `block.fsType` change, with a `StateVolumeRecreated` Event.
- **Block mode.** With `block` too, the PVC is `volumeMode: Block`, sized by `persistent`, and
  formatted only when it holds no filesystem; `e2fsck -p` repairs it after a killed build. Give
  `block` only `fsType`/`formatImage` then: `block: { fsType: ext4 }`.
- **Backups.** The PVCs hold only a cache. Keep them out of backups with
  `build.stateVolume.labels` (Velero: `velero.io/exclude-from-backup: "true"`) or
  `.annotations` (k8up: `k8up.io/backup: "false"`); PVCs that already exist get them on their
  next build. A PVC restored anyway points at the old GitImage's UID: the controller replaces
  it rather than reuse it.
- **Security.** A commit can leave files in the state that later builds of the **same**
  GitImage use, as it already can through the registry cache; other GitImages never see it.
  Reset the PVC after building an untrusted commit.

Not combinable with `medium` or `sizeLimit`. The PVC is deleted with its GitImage.

## In-cluster registry mirrors

Build pods may reach the internet but not `network.clusterCIDRs`. A mirror in
`build.buildkitdConfig` served by an ingress controller in the same cluster resolves to its
LoadBalancer IP, which the CNI translates to the controller's pod IPs, so the build policy
drops the connection. BuildKit then waits on the mirror for about two minutes per base image
(`[internal] load metadata for docker.io/...`) and falls back to the upstream registry, rate
limits included. Allow the ingress controller's pods:

```yaml
buildPolicy:
  egress:
    extraRules:
      - to:
          - namespaceSelector: { matchLabels: { kubernetes.io/metadata.name: traefik } }
            podSelector: { matchLabels: { app.kubernetes.io/name: traefik } }
        ports: [{ port: 8443, protocol: TCP }]   # the pods' port, not the Service's
```

The rules are added to the build pods' NetworkPolicy as written; each needs `to`, and unknown
fields fail the config. Build pods can then reach every host that ingress controller serves.

## extraObjects

Anything else the install needs, as maps or templated strings (`tpl` is applied):

```yaml
extraObjects:
  - apiVersion: objectbucket.io/v1alpha1
    kind: ObjectBucketClaim
    metadata: { name: gitimage, namespace: "{{ .Release.Namespace }}" }
    spec: { bucketName: gitimage, storageClassName: ceph-bucket }
  - |
    apiVersion: v1
    kind: ConfigMap
    metadata:
      name: notes
      labels: {{- include "gitimage.labels" . | nindent 8 }}
    data: { pushHost: {{ include "gitimage.pushHost" . }} }
```

The chart writes `gitimage-config` from these values; `gitimage check-config --config <file>`
validates a rendered config with the controller's strict parser.
