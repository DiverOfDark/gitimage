//! Annotation, label and scheduling-gate keys. Every component reads these constants;
//! none of them spell the strings themselves.

/// Build Job annotation: the Job's attempt number (0 for the first build of a commit).
pub const ATTEMPT_ANNOTATION: &str = "gitimage.dev/attempt";

/// Prefix of the pod-template annotation `gitimage.dev/image.<container>: <gitimage>`.
pub const IMAGE_ANNOTATION_PREFIX: &str = "gitimage.dev/image.";
/// Prefix of the pod-template annotation `gitimage.dev/revision.<container>: <sha>`,
/// written by the workload roller with server-side apply.
pub const REVISION_ANNOTATION_PREFIX: &str = "gitimage.dev/revision.";
/// Prefix of the pod-template annotation `gitimage.dev/digest.<container>: sha256:...`, written
/// by the workload roller next to the revision, so a rebuild of the same commit rolls too.
pub const DIGEST_ANNOTATION_PREFIX: &str = "gitimage.dev/digest.";
/// `gitimage.dev/rollout: manual` on a workload opts it out of automatic rollouts.
pub const ROLLOUT_ANNOTATION: &str = "gitimage.dev/rollout";
/// Any change of `gitimage.dev/rebuild` on a GitImage rebuilds the current commit, whatever its
/// last outcome (built, reused or failed). The rebuild never reuses an earlier image, its value
/// reaches the Dockerfile as [`ARG_REBUILD`], and the previous image stays current until the
/// rebuild succeeds. A rebuild Job carries the value it was started for under the same key.
pub const REBUILD_ANNOTATION: &str = "gitimage.dev/rebuild";
/// Written by the hooks receiver on every replica; the leader turns it into a reconcile.
pub const HOOK_AT_ANNOTATION: &str = "gitimage.dev/hook-at";

/// Label the webhook puts on gated pods so the gate releaser can watch with a selector.
pub const GATED_LABEL: &str = "gitimage.dev/gated";
/// Label on build Jobs and their pods.
pub const ROLE_LABEL: &str = "gitimage.dev/role";
pub const ROLE_BUILD: &str = "build";
/// Label carrying the owning GitImage's name on build Jobs.
pub const NAME_LABEL: &str = "gitimage.dev/name";
/// Label carrying the commit sha on build Jobs.
pub const REVISION_LABEL: &str = "gitimage.dev/revision";

/// Scheduling gate held until every annotated container has a digest.
pub const SCHEDULING_GATE: &str = "gitimage.dev/build";

/// Field manager for every server-side apply the controller does.
pub const FIELD_MANAGER: &str = "gitimage-controller";

/// Exit code of `gitimage clone` when the context tree is unchanged (F7 fallback).
pub const CLONE_EXIT_UNCHANGED: i32 = 3;

/// File in the clone's `--meta-dir` holding the commit's committer time (unix seconds).
pub const META_COMMIT_TIME: &str = "commit-time";

/// Exit code of `gitimage plan` when detection finds nothing it can build.
pub const PLAN_EXIT_NOTHING_DETECTED: i32 = 4;
/// Exit code of `gitimage plan` when detection finds several services and none is chosen, or
/// the chosen one is not among them.
pub const PLAN_EXIT_SERVICE_NEEDED: i32 = 5;

/// File in the meta dir holding the LLB definition `gitimage plan` wrote; `buildctl build`
/// reads it from stdin.
pub const META_LLB: &str = "llb.pb";
/// File in the meta dir holding one line of `--output` attributes `gitimage plan` wrote: the
/// image config, and the commit time as the image's timestamps.
pub const META_OUTPUT_ATTRS: &str = "output-attrs";
/// File in the meta dir holding what `gitimage plan` detected, as JSON.
pub const META_PLAN: &str = "plan.json";

/// Build arg set to the full commit sha on every build.
pub const ARG_REVISION: &str = "GITIMAGE_REVISION";
/// Build arg set to the commit's committer time (unix seconds) on every build.
pub const ARG_COMMIT_TIME: &str = "GITIMAGE_COMMIT_TIME";
/// Build arg set to the GitImage's `gitimage.dev/rebuild` value (empty without one) on every
/// build. A Dockerfile that declares it misses the layer cache from there on each rebuild.
pub const ARG_REBUILD: &str = "GITIMAGE_REBUILD";

/// Returns the container name if `key` is a `gitimage.dev/image.<container>` annotation.
pub fn image_annotation_container(key: &str) -> Option<&str> {
    key.strip_prefix(IMAGE_ANNOTATION_PREFIX)
        .filter(|c| !c.is_empty())
}

/// `gitimage.dev/revision.<container>`
pub fn revision_annotation(container: &str) -> String {
    format!("{REVISION_ANNOTATION_PREFIX}{container}")
}

/// `gitimage.dev/digest.<container>`
pub fn digest_annotation(container: &str) -> String {
    format!("{DIGEST_ANNOTATION_PREFIX}{container}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_image_annotation() {
        assert_eq!(
            image_annotation_container("gitimage.dev/image.web"),
            Some("web")
        );
        assert_eq!(image_annotation_container("gitimage.dev/image."), None);
        assert_eq!(
            image_annotation_container("gitimage.dev/revision.web"),
            None
        );
    }

    #[test]
    fn builds_revision_annotation() {
        assert_eq!(revision_annotation("web"), "gitimage.dev/revision.web");
        assert_eq!(digest_annotation("web"), "gitimage.dev/digest.web");
    }
}
