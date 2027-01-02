//! Storage GC (PRD F6): hourly mark and sweep per GitImage. Keeps the 5 newest builds, every
//! digest a pod runs, and the build cache; deletes the rest. Blobs get a 1 h grace period so a
//! push that has not written its manifest yet is never swept.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use gitimage_api::GitImage;
use gitimage_oci::{Digest, Reference, Repo, Storage};
use k8s_openapi::api::batch::v1::Job;
use k8s_openapi::api::core::v1::Pod;
use kube::ResourceExt;
use kube::api::{Api, ListParams};

use crate::context::Ctx;

pub const KEEP_BUILDS: usize = 5;
const BLOB_GRACE_SECS: i64 = 3600;
pub const CACHE_TAG: &str = "buildcache";

/// Digests referenced by a manifest or index body (children manifests, config, layers).
pub fn referenced(body: &[u8]) -> Vec<Digest> {
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut push = |d: &serde_json::Value| {
        if let Some(s) = d.get("digest").and_then(|s| s.as_str())
            && let Ok(d) = Digest::parse(s)
        {
            out.push(d);
        }
    };
    if let Some(c) = v.get("config") {
        push(c);
    }
    for key in ["layers", "manifests", "blobs"] {
        if let Some(arr) = v.get(key).and_then(|a| a.as_array()) {
            arr.iter().for_each(&mut push);
        }
    }
    if let Some(s) = v.get("subject") {
        push(s);
    }
    out
}

/// Revisions among `candidates` that status has no build record for yet.
pub fn unrecorded(
    status: &gitimage_api::GitImageStatus,
    candidates: impl Iterator<Item = String>,
) -> Vec<String> {
    candidates.filter(|r| status.record(r).is_none()).collect()
}

/// Revisions whose tag may be pushed but not recorded yet: the newest commit, and each build
/// Job (revision, finished at in unix seconds or `None` while running, attempt) whose result
/// status does not hold yet and that is still running or finished no earlier than the newest
/// record. A Job that finished before the newest record is an old build whose record status
/// already dropped (status keeps `KEEP_BUILDS` records, Jobs live an hour), so it gets the
/// keep-newest rule like any other old build.
///
/// A rebuild of a recorded commit pushes a new image under the commit's tag while status still
/// holds the earlier record, so "has a record" is not enough: the record must come from this
/// Job's attempt or a later one.
pub fn in_flight(
    status: &gitimage_api::GitImageStatus,
    jobs: impl Iterator<Item = (String, Option<i64>, u32)>,
) -> Vec<String> {
    let newest = status
        .builds
        .iter()
        .filter_map(|b| chrono::DateTime::parse_from_rfc3339(&b.finished_at).ok())
        .map(|t| t.timestamp())
        .max();
    let mut revisions: Vec<String> = jobs
        .filter(|(_, finished, _)| match (finished, newest) {
            (Some(f), Some(n)) => *f >= n,
            _ => true,
        })
        .filter(|(revision, _, attempt)| job_unrecorded(status, revision, *attempt))
        .map(|(revision, _, _)| revision)
        .collect();
    revisions.extend(unrecorded(
        status,
        status.latest_revision.clone().into_iter(),
    ));
    revisions
}

/// Whether the result of a revision's build Job with this attempt is not in status yet: the
/// revision has no record, or its record came from an earlier attempt. A record without an
/// attempt predates attempt tracking and stands for the first attempt only.
fn job_unrecorded(status: &gitimage_api::GitImageStatus, revision: &str, attempt: u32) -> bool {
    match status.record(revision) {
        None => true,
        Some(r) => match r.attempt {
            Some(recorded) => recorded < attempt,
            None => attempt > 0,
        },
    }
}

/// When a Job completed or failed, in unix seconds. `None` while it runs (or if the API server
/// gave no time), which `in_flight` treats as running.
fn job_finished_at(job: &Job) -> Option<i64> {
    let st = job.status.as_ref()?;
    if let Some(t) = &st.completion_time {
        return Some(t.0.as_second());
    }
    st.conditions
        .iter()
        .flatten()
        .find(|c| (c.type_ == "Complete" || c.type_ == "Failed") && c.status == "True")
        .and_then(|c| c.last_transition_time.as_ref())
        .map(|t| t.0.as_second())
}

/// Digests of `<pull_host>/<ns>/<name>@sha256:...` images that pods currently run.
pub fn digests_in_use(pods: &[Pod], prefix: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    for p in pods {
        let spec_images = p.spec.iter().flat_map(|s| {
            s.containers
                .iter()
                .chain(s.init_containers.iter().flatten())
                .filter_map(|c| c.image.clone())
        });
        let status_images = p.status.iter().flat_map(|s| {
            s.container_statuses
                .iter()
                .flatten()
                .chain(s.init_container_statuses.iter().flatten())
                .map(|c| c.image_id.clone())
        });
        for img in spec_images.chain(status_images) {
            if let Some((repo, digest)) = img.split_once('@')
                && repo.ends_with(prefix)
            {
                out.insert(digest.to_string());
            }
        }
    }
    out
}

/// Marks everything reachable from `roots`.
async fn mark(
    storage: &dyn Storage,
    repo: &Repo,
    roots: &[Digest],
) -> (HashSet<Digest>, HashSet<Digest>) {
    let mut manifests = HashSet::new();
    let mut blobs = HashSet::new();
    let mut todo: Vec<Digest> = roots.to_vec();
    while let Some(d) = todo.pop() {
        if !manifests.insert(d.clone()) {
            continue;
        }
        match storage
            .get_manifest(repo, &Reference::Digest(d.clone()))
            .await
        {
            Ok(Some(m)) => {
                for child in referenced(&m.body) {
                    // A child is a manifest if the store knows it as one, else a blob.
                    match storage
                        .head_manifest(repo, &Reference::Digest(child.clone()))
                        .await
                    {
                        Ok(Some(_)) => todo.push(child),
                        _ => {
                            blobs.insert(child);
                        }
                    }
                }
            }
            _ => {
                manifests.remove(&d);
                blobs.insert(d);
            }
        }
    }
    (manifests, blobs)
}

/// One GC pass over one GitImage. Returns how many objects were deleted.
pub async fn collect(ctx: &Ctx, gi: &GitImage, pods: &[Pod]) -> anyhow::Result<u64> {
    let ns = gi.namespace().unwrap_or_default();
    let name = gi.name_any();
    let repo = Repo::new(&ns, &name);
    let storage = ctx.storage.as_ref();
    let index = storage.list(&repo).await?;
    let status = gi.status.clone().unwrap_or_default();

    let mut roots: Vec<Digest> = status
        .builds
        .iter()
        .filter_map(|b| b.digest.as_deref())
        .filter_map(|d| Digest::parse(d).ok())
        .take(KEEP_BUILDS)
        .collect();
    let prefix = format!("/{ns}/{name}");
    for d in digests_in_use(pods, &prefix) {
        if let Ok(d) = Digest::parse(&d) {
            roots.push(d);
        }
    }
    // Revisions in flight: their tag may be pushed and not yet recorded (see `in_flight`).
    // Once recorded, the keep-newest-5 rule applies.
    let jobs: Api<Job> = Api::namespaced(ctx.client.clone(), &ns);
    let lp = ListParams::default().labels(&format!("{}={}", gitimage_api::keys::NAME_LABEL, name));
    let job_revisions: Vec<(String, Option<i64>, u32)> = jobs
        .list(&lp)
        .await?
        .items
        .iter()
        .filter_map(|j| {
            let revision = j
                .metadata
                .labels
                .as_ref()?
                .get(gitimage_api::keys::REVISION_LABEL)?
                .clone();
            let attempt = j
                .annotations()
                .get(gitimage_api::keys::ATTEMPT_ANNOTATION)
                .and_then(|a| a.parse().ok())
                .unwrap_or(0);
            Some((revision, job_finished_at(j), attempt))
        })
        .collect();
    let in_flight = in_flight(&status, job_revisions.into_iter());
    let kept_tags: HashSet<String> = status
        .builds
        .iter()
        .filter(|b| b.digest.is_some())
        .take(KEEP_BUILDS)
        .map(|b| b.revision.clone())
        .chain([CACHE_TAG.to_string()])
        .chain(in_flight)
        .collect();
    for (tag, d) in &index.tags {
        if kept_tags.contains(tag) {
            roots.push(d.clone());
        }
    }
    let (live_manifests, live_blobs) = mark(storage, &repo, &roots).await;

    let mut deleted = 0;
    for (tag, d) in &index.tags {
        if !kept_tags.contains(tag) && !live_manifests.contains(d) {
            storage.delete_tag(&repo, tag).await?;
            deleted += 1;
        }
    }
    for d in &index.manifests {
        if !live_manifests.contains(d) {
            storage.delete_manifest(&repo, d).await?;
            deleted += 1;
        }
    }
    if storage.deletes_blobs() {
        let now = chrono::Utc::now().timestamp();
        for (d, modified) in &index.blobs {
            if !live_blobs.contains(d) && now - modified > BLOB_GRACE_SECS {
                storage.delete_blob(&repo, d).await?;
                deleted += 1;
            }
        }
    }
    if deleted > 0 {
        tracing::info!(namespace = %ns, name = %name, deleted, "storage GC");
    }
    Ok(deleted)
}

/// Runs a GC pass over every GitImage every hour, while this replica leads.
pub async fn run(ctx: Arc<Ctx>) {
    // GITIMAGE_GC_INTERVAL (e.g. `20s`) exists for the e2e suite; production uses 1 h.
    let every = std::env::var("GITIMAGE_GC_INTERVAL")
        .ok()
        .and_then(|v| humantime::parse_duration(&v).ok())
        .unwrap_or(Duration::from_secs(3600));
    let mut tick = tokio::time::interval(every);
    loop {
        tick.tick().await;
        let pods: Api<Pod> = Api::all(ctx.client.clone());
        let pods = match pods.list(&ListParams::default()).await {
            Ok(l) => l.items,
            Err(e) => {
                tracing::warn!(error = %e, "GC: pod list failed; skipping this pass");
                continue;
            }
        };
        for gi in ctx.gitimages.state() {
            match collect(&ctx, &gi, &pods).await {
                Ok(n) => {
                    ctx.metrics.gc_deleted.inc_by(n);
                }
                Err(e) => {
                    tracing::warn!(name = gi.name_any(), error = %e, "GC failed");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    #[test]
    fn references_in_manifest_and_index() {
        let m = format!(r#"{{"config":{{"digest":"{A}"}},"layers":[{{"digest":"{B}"}}]}}"#);
        assert_eq!(referenced(m.as_bytes()).len(), 2);
        let i = format!(r#"{{"manifests":[{{"digest":"{A}"}}]}}"#);
        assert_eq!(referenced(i.as_bytes()), vec![Digest::parse(A).unwrap()]);
    }

    #[test]
    fn only_unrecorded_revisions_are_in_flight() {
        let status = gitimage_api::GitImageStatus {
            builds: vec![gitimage_api::BuildRecord {
                revision: "old".into(),
                outcome: gitimage_api::BuildOutcome::Built,
                digest: Some(A.into()),
                context_tree: None,
                source_revision: None,
                reason: None,
                message: None,
                detected: None,
                attempt: None,
                finished_at: "t".into(),
            }],
            ..Default::default()
        };
        let got = unrecorded(&status, ["old".to_string(), "new".to_string()].into_iter());
        assert_eq!(got, vec!["new".to_string()]);
    }

    #[test]
    fn jobs_older_than_the_newest_record_are_not_in_flight() {
        let rec = |revision: &str, finished_at: &str| gitimage_api::BuildRecord {
            revision: revision.into(),
            outcome: gitimage_api::BuildOutcome::Built,
            digest: Some(A.into()),
            context_tree: None,
            source_revision: None,
            reason: None,
            message: None,
            detected: None,
            attempt: None,
            finished_at: finished_at.into(),
        };
        let status = gitimage_api::GitImageStatus {
            builds: vec![
                rec("kept-new", "2026-11-07T00:10:00Z"),
                rec("kept-old", "2026-11-07T00:05:00Z"),
            ],
            latest_revision: Some("head".into()),
            ..Default::default()
        };
        let newest = chrono::DateTime::parse_from_rfc3339("2026-11-07T00:10:00Z")
            .unwrap()
            .timestamp();
        let jobs = [
            // Record already dropped from status; its Job lingers until its TTL.
            ("dropped".to_string(), Some(newest - 300), 0),
            // Finished, not recorded yet.
            ("just-finished".to_string(), Some(newest + 5), 0),
            ("running".to_string(), None, 0),
            // Recorded: the keep-newest rule decides.
            ("kept-new".to_string(), Some(newest - 1), 0),
        ];
        let got = in_flight(&status, jobs.into_iter());
        assert_eq!(got, vec!["just-finished", "running", "head"]);
    }

    #[test]
    fn a_rebuild_of_a_recorded_commit_is_in_flight_until_its_attempt_is_recorded() {
        let rec = |outcome, digest: Option<&str>, attempt| gitimage_api::BuildRecord {
            revision: "abc".into(),
            outcome,
            digest: digest.map(Into::into),
            context_tree: None,
            source_revision: None,
            reason: None,
            message: None,
            detected: None,
            attempt,
            finished_at: "2026-11-07T00:10:00Z".into(),
        };
        let newest = chrono::DateTime::parse_from_rfc3339("2026-11-07T00:10:00Z")
            .unwrap()
            .timestamp();
        let status_with = |record| gitimage_api::GitImageStatus {
            builds: vec![record],
            latest_revision: Some("abc".into()),
            ..Default::default()
        };
        let failed = status_with(rec(gitimage_api::BuildOutcome::Failed, None, Some(0)));
        let built = status_with(rec(gitimage_api::BuildOutcome::Built, Some(A), Some(0)));
        let legacy = status_with(rec(gitimage_api::BuildOutcome::Built, Some(A), None));
        for status in [&failed, &built, &legacy] {
            // The rebuild (attempt 1) is running, then finished but not recorded yet.
            for finished in [None, Some(newest + 5)] {
                let jobs = [("abc".to_string(), finished, 1)];
                assert_eq!(
                    in_flight(status, jobs.into_iter()),
                    vec!["abc"],
                    "{status:?}"
                );
            }
            // The first build (attempt 0) is recorded.
            let jobs = [("abc".to_string(), Some(newest - 1), 0)];
            assert!(in_flight(status, jobs.into_iter()).is_empty(), "{status:?}");
        }
        // Once the rebuild's own record is in status, it is no longer in flight.
        let rebuilt = status_with(rec(gitimage_api::BuildOutcome::Built, Some(B), Some(1)));
        let jobs = [("abc".to_string(), Some(newest), 1)];
        assert!(in_flight(&rebuilt, jobs.into_iter()).is_empty());
    }

    #[test]
    fn in_use_from_spec_and_status() {
        let pod: Pod = serde_saphyr::from_str(&format!(
            r#"
spec: {{ containers: [ {{ name: web, image: "localhost:25050/team-a/myapp@{A}" }} ] }}
status: {{ containerStatuses: [ {{ name: web, image: x, imageID: "localhost:25050/team-a/myapp@{B}", ready: true, restartCount: 0 }} ] }}
"#
        ))
        .unwrap();
        let used = digests_in_use(&[pod], "/team-a/myapp");
        assert!(used.contains(A) && used.contains(B));
        assert!(digests_in_use(&[], "/team-a/myapp").is_empty());
    }
}
