# Troubleshooting

| Symptom | Look at |
| --- | --- |
| Controller in CrashLoopBackOff | `kubectl -n gitimage-system logs deploy/gitimage-controller --previous`: `IsolationUnavailable` names the failing mode; `kubectl -n gitimage-system logs job/gitimage-isolation-check-<hash>` |
| Pod stays `SchedulingGated` | `kubectl get gi <name>`: no image yet; `kubectl describe pod`: `GitImageNotFound` or build progress Events |
| `Failed` / `ResolveFailed` | wrong URL, ref, credentials or host key (`host key ... not in known_hosts`) |
| `Failed` / `PodCreationFailed` | the namespace's Pod Security level: label it `pod-security.kubernetes.io/enforce=privileged` (`baseline` with `rootfulInSandbox`) |
| `Failed` / `ReconcileError` | the message is the API server's answer to the controller (an invalid Job, a quota, missing RBAC); the controller log has the same error |
| `Failed` / `BuildFailed` | the message names the failed step and the last line it printed, then BuildKit's error; the whole log: `kubectl logs job/<name>-<sha7> -c buildkit` |
| `Failed` / `DetectFailed` | `builder: detect` could not plan the build: the message says whether nothing was found, a service must be chosen, or `plan` itself failed (`kubectl logs job/<name>-<sha7> -c plan`); see [Builds without a Dockerfile](../guide/detect.md#when-detection-fails) |
| `Failed` / `PushFailed` | controller logs (storage errors), then the build log |
| `Failed` / `OutOfSpace` | the build needs more than BuildKit's state volume: raise the GitImage's `spec.build.stateVolumeSize` or `build.stateVolume.persistent.size` (or `sizeLimit`/`block.size`); with `persistent` it already failed once more on an emptied volume |
| Annotated pod is created without a gate or digest | `kubectl get mutatingwebhookconfiguration gitimage -o yaml`: `caBundle` set? webhook pods ready? |
| Every build spends ~2 min in `load metadata for docker.io/...` | a registry mirror build pods cannot reach, often one behind an in-cluster ingress controller: [In-cluster registry mirrors](configuration.md#in-cluster-registry-mirrors) |
| Pull fails in s3 mode | `kubectl -n gitimage-system get ds gitimage-node`: NotReady means S3 is unreachable or `port 25050 in use on 127.0.0.1` |

Logs are JSON by default; `--set logFormat=text` for humans, `logLevel=info,gitimage=debug`
for more.
