//! End-to-end against a throwaway Gitea container (`hack/gitea-fixture.sh`): ssh (ed25519,
//! ecdsa, rsa identities; plain and hashed known_hosts) and https, `list_refs`,
//! `clone_commit`, the skip path, the host API and `run_clone_cli`.
//!
//! `cargo test -p gitimage-git -- --ignored gitea` (needs podman or docker, rootless is fine,
//! plus `git`, `openssl`, `ssh-keygen`, `ssh-keyscan` and `curl` on the host; skips without a
//! container runtime).
//!
//! Gitea serves https with a throwaway CA (gix never sends credentials over plain http), which
//! the https half trusts through a `CaBundle` only: without it, the same calls fail.

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::host_api::HostApi;
use crate::{CaBundle, CloneArgs, CloneRequest, Credentials, GitClient, GixClient, run_clone_cli};

struct Fixture {
    /// The container is removed on drop.
    dir: tempfile::TempDir,
    env: HashMap<String, String>,
}

fn read_env(path: &Path) -> HashMap<String, String> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

impl Fixture {
    fn script() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../hack/gitea-fixture.sh")
    }

    fn up() -> Option<Self> {
        let have = |b: &str| {
            Command::new("sh")
                .args(["-c", &format!("command -v {b}")])
                .output()
                .is_ok_and(|o| o.status.success())
        };
        if !have("podman") && !have("docker") {
            eprintln!("SKIP: no podman or docker");
            return None;
        }
        let dir = tempfile::tempdir().unwrap();
        let out = Command::new(Self::script())
            .args(["up", dir.path().to_str().unwrap()])
            .output()
            .unwrap();
        let env = dir.path().join("env");
        let mut f = Self {
            env: HashMap::new(),
            dir,
        };
        assert!(
            out.status.success(),
            "fixture: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        f.env = read_env(&env);
        Some(f)
    }

    fn get(&self, k: &str) -> &str {
        &self.env[k]
    }

    fn ssh_url(&self) -> String {
        format!(
            "ssh://git@127.0.0.1:{}/{}.git",
            self.get("SSH_PORT"),
            self.get("REPO")
        )
    }

    fn https_url(&self) -> String {
        format!("{}/{}.git", self.get("HTTP"), self.get("REPO"))
    }

    fn ssh_creds(&self, key: &str, known_hosts: &str) -> Credentials {
        Credentials::Ssh {
            identity: std::fs::read_to_string(key).unwrap(),
            known_hosts: std::fs::read_to_string(self.get(known_hosts)).unwrap(),
        }
    }

    fn https_creds(&self) -> Credentials {
        Credentials::Https {
            username: self.get("USER").into(),
            password: self.get("PASSWORD").into(),
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = Command::new(Self::script())
            .args(["down", self.dir.path().to_str().unwrap()])
            .status();
    }
}

fn assert_checkout(dest: &Path) {
    assert!(!dest.join(".git").exists(), "no git metadata");
    assert_eq!(
        std::fs::read_to_string(dest.join("README.md")).unwrap(),
        "hello\n"
    );
    // first commit's content, not the tip's
    assert_eq!(
        std::fs::read_to_string(dest.join("docs/index.md")).unwrap(),
        "docs\n"
    );
    let run = dest.join("services/api/bin/run.sh");
    assert_ne!(
        std::fs::metadata(&run).unwrap().permissions().mode() & 0o111,
        0
    );
    let docs = std::fs::metadata(dest.join("README.md"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(docs & 0o111, 0);
    assert_eq!(
        std::fs::read_link(dest.join("services/api/run")).unwrap(),
        Path::new("bin/run.sh")
    );
}

#[tokio::test]
#[ignore]
async fn gitea_end_to_end() {
    let Some(fx) = Fixture::up() else { return };
    let client = GixClient;
    let sha = fx.get("SHA").to_owned();
    let tip = fx.get("TIP").to_owned();
    let context_tree = fx.get("CONTEXT_TREE").to_owned();
    let keys: Vec<String> = fx.get("KEYS").split(' ').map(str::to_owned).collect();
    let none = CaBundle::default();

    // ls-refs over ssh with every identity type, plain and hashed known_hosts
    for key in &keys {
        for kh in ["KNOWN_HOSTS", "KNOWN_HOSTS_HASHED"] {
            let refs = client
                .list_refs(&fx.ssh_url(), &fx.ssh_creds(key, kh), &none, "main")
                .await
                .unwrap_or_else(|e| panic!("ssh ls-refs with {key} / {kh}: {e}"));
            let r = crate::resolve(&refs, "main").unwrap();
            assert_eq!(r.sha, tip, "{key} {kh}");
        }
    }
    // (scp-like URLs can't carry a port; their parsing is unit-tested.)

    // host key checks: unknown host and mismatched key are rejected
    let ed = &keys[0];
    let ssh_with_known = |known_hosts: String| Credentials::Ssh {
        identity: std::fs::read_to_string(ed).unwrap(),
        known_hosts,
    };
    let host_key = std::fs::read_to_string(fx.get("KNOWN_HOSTS")).unwrap();
    let host_key = host_key.lines().find(|l| !l.starts_with('#')).unwrap();
    let (_, key) = host_key.split_once(' ').unwrap();
    // the right key, but for another host / port
    for other in [format!("github.com {key}"), format!("127.0.0.1 {key}")] {
        let err = client
            .list_refs(&fx.ssh_url(), &ssh_with_known(other), &none, "main")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("not in known_hosts"), "{err}");
    }
    // the right host, another key of the same type (a user key posing as host key)
    let rsa_pub = std::fs::read_to_string(format!("{}.pub", keys[2])).unwrap();
    let err = client
        .list_refs(
            &fx.ssh_url(),
            &ssh_with_known(format!("[127.0.0.1]:{} {rsa_pub}", fx.get("SSH_PORT"))),
            &none,
            "main",
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("does not match known_hosts"),
        "{err}"
    );
    // an identity the server does not know
    let stranger = tempfile::tempdir().unwrap();
    let stranger_key = stranger.path().join("id");
    assert!(
        Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(&stranger_key)
            .status()
            .unwrap()
            .success()
    );
    let err = client
        .list_refs(
            &fx.ssh_url(),
            &fx.ssh_creds(stranger_key.to_str().unwrap(), "KNOWN_HOSTS"),
            &none,
            "main",
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("rejected the identity"), "{err}");

    // clone over ssh (rsa identity): a non-tip commit, nested context
    let work = tempfile::tempdir().unwrap();
    check_clones(
        &fx,
        &fx.ssh_url(),
        &fx.ssh_creds(&keys[2], "KNOWN_HOSTS"),
        &none,
        work.path(),
    )
    .await;

    // the init container entry point, credentials from a mounted-secret directory
    let secret = work.path().join("secret");
    std::fs::create_dir(&secret).unwrap();
    std::fs::copy(&keys[1], secret.join("identity")).unwrap();
    std::fs::copy(fx.get("KNOWN_HOSTS"), secret.join("known_hosts")).unwrap();
    let log = work.path().join("termination-log");
    let meta = work.path().join("meta");
    std::fs::create_dir(&meta).unwrap();
    let args = CloneArgs {
        url: fx.ssh_url(),
        sha: sha.clone(),
        dest: work.path().join("cli"),
        context: "services/api".into(),
        skip_if_tree: None,
        credentials_dir: Some(secret.clone()),
        ca_bundle: None,
        meta_dir: Some(meta.clone()),
        termination_log: log.clone(),
    };
    assert_eq!(run_clone_cli(args.clone()).await.unwrap(), 0);
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        format!("cloned {context_tree}")
    );
    assert_eq!(
        std::fs::read_to_string(meta.join(gitimage_api::keys::META_COMMIT_TIME)).unwrap(),
        format!("{}\n", fx.get("COMMIT_TIME"))
    );
    assert_checkout(&args.dest);
    let code = run_clone_cli(CloneArgs {
        dest: work.path().join("cli2"),
        skip_if_tree: Some(context_tree.clone()),
        ..args
    })
    .await
    .unwrap();
    assert_eq!(code, gitimage_api::keys::CLONE_EXIT_UNCHANGED);
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        format!("unchanged {context_tree}")
    );

    https_half(&fx, work.path()).await;
}

/// The https half: the fixture's CA is trusted through a `CaBundle`, and only through it.
async fn https_half(fx: &Fixture, work: &Path) {
    let client = GixClient;
    let ca = CaBundle::from_file(Path::new(fx.get("CA"))).unwrap();
    let none = CaBundle::default();
    let url = fx.https_url();

    // without the bundle the server's certificate is unknown
    let err = client
        .list_refs(&url, &fx.https_creds(), &none, "main")
        .await
        .unwrap_err();
    assert!(
        err.to_string().to_lowercase().contains("certificate"),
        "{err}"
    );
    let err = client
        .clone_commit(CloneRequest {
            url: url.clone(),
            creds: fx.https_creds(),
            ca: none.clone(),
            sha: fx.get("SHA").into(),
            dest: work.join("untrusted"),
            context: ".".into(),
            skip_if_tree: None,
        })
        .await
        .unwrap_err();
    assert!(
        err.to_string().to_lowercase().contains("certificate"),
        "{err}"
    );

    let refs = client
        .list_refs(&url, &fx.https_creds(), &ca, "main")
        .await
        .unwrap();
    assert_eq!(crate::resolve(&refs, "main").unwrap().sha, fx.get("TIP"));
    // wrong password is an error, not an empty result
    let bad = Credentials::Https {
        username: fx.get("USER").into(),
        password: "wrong".into(),
    };
    assert!(client.list_refs(&url, &bad, &ca, "main").await.is_err());

    check_clones(fx, &url, &fx.https_creds(), &ca, &work.join("https")).await;

    // the init container entry point, the bundle and the password from mounted files
    let secret = work.join("https-secret");
    std::fs::create_dir(&secret).unwrap();
    std::fs::write(secret.join("username"), fx.get("USER")).unwrap();
    std::fs::write(secret.join("password"), fx.get("PASSWORD")).unwrap();
    let args = CloneArgs {
        url: url.clone(),
        sha: fx.get("SHA").into(),
        dest: work.join("https-cli"),
        context: "services/api".into(),
        skip_if_tree: None,
        credentials_dir: Some(secret),
        ca_bundle: Some(PathBuf::from(fx.get("CA"))),
        meta_dir: None,
        termination_log: work.join("https-termination-log"),
    };
    assert_eq!(run_clone_cli(args.clone()).await.unwrap(), 0);
    assert_checkout(&args.dest);
    assert!(
        run_clone_cli(CloneArgs {
            dest: work.join("https-cli-untrusted"),
            ca_bundle: None,
            ..args
        })
        .await
        .is_err()
    );

    // host API (Gitea), token auth
    let api = HostApi::new(
        ca.apply(HostApi::client_builder()).build().unwrap(),
        "https://unused.invalid",
        false,
    );
    let token = Credentials::Https {
        username: fx.get("USER").into(),
        password: fx.get("TOKEN").into(),
    };
    let sha = fx.get("SHA");
    assert_eq!(
        api.context_tree(&url, &token, sha, "services/api").await,
        Ok(Some(fx.get("CONTEXT_TREE").to_owned()))
    );
    assert_eq!(
        api.context_tree(&url, &token, sha, ".").await,
        Ok(Some(fx.get("ROOT_TREE").to_owned()))
    );
    // private repo without a token: unavailable, not a wrong answer
    assert!(
        api.context_tree(&url, &Credentials::None, sha, ".")
            .await
            .is_err()
    );
    // the controller's entry point picks the client that trusts the bundle
    assert_eq!(
        client
            .context_tree_via_host(&url, &token, &ca, sha, ".")
            .await
            .unwrap(),
        Some(fx.get("ROOT_TREE").to_owned())
    );
    assert_eq!(
        client
            .context_tree_via_host(&url, &token, &none, sha, ".")
            .await
            .unwrap(),
        None
    );
}

/// Clone with a nested context (checked out), the skip path, the root context and a
/// missing context.
async fn check_clones(fx: &Fixture, url: &str, creds: &Credentials, ca: &CaBundle, work: &Path) {
    let client = GixClient;
    let context_tree = fx.get("CONTEXT_TREE").to_owned();
    let req = CloneRequest {
        url: url.to_owned(),
        creds: creds.clone(),
        ca: ca.clone(),
        sha: fx.get("SHA").into(),
        dest: work.join("clone"),
        context: "services/api".into(),
        skip_if_tree: Some("0000000000000000000000000000000000000000".into()),
    };
    let out = client
        .clone_commit(req.clone())
        .await
        .unwrap_or_else(|e| panic!("clone {url}: {e}"));
    assert_eq!(out.context_tree, context_tree, "{url}");
    assert!(!out.unchanged);
    assert_checkout(&req.dest);

    let skip_dest = work.join("skip");
    let out = client
        .clone_commit(CloneRequest {
            dest: skip_dest.clone(),
            skip_if_tree: Some(context_tree.clone()),
            ..req.clone()
        })
        .await
        .unwrap();
    assert!(out.unchanged);
    assert_eq!(std::fs::read_dir(&skip_dest).unwrap().count(), 0);

    let root = client
        .clone_commit(CloneRequest {
            dest: work.join("root"),
            context: ".".into(),
            skip_if_tree: Some(fx.get("ROOT_TREE").into()),
            ..req.clone()
        })
        .await
        .unwrap();
    assert_eq!(root.context_tree, fx.get("ROOT_TREE"));
    assert!(root.unchanged);

    let err = client
        .clone_commit(CloneRequest {
            dest: work.join("missing"),
            context: "services/nope".into(),
            ..req
        })
        .await
        .unwrap_err();
    assert!(err.to_string().contains("services/nope"), "{err}");
    assert!(!work.join("missing/.git").exists());
}
