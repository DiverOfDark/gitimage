# Detection fixtures

Each directory here is a small repository. `tests/static_e2e.rs` runs detection on every one
and compares the result with the fixture's `universalbuild.json`.

| Directory | Holds |
| --- | --- |
| `single-language/` | one service, one build system |
| `monorepo/` | workspaces and repositories with several services |
| `edge-cases/` | repositories detection must refuse, or does not handle yet |

A fixture with no `universalbuild.json` must detect nothing (`empty-repo`, `no-manifest`).
`multiple-manifests`, `nested-projects` and `vendor-heavy` are not run: detection does not
handle them yet.

The snapshots name package versions from the frozen Wolfi index in
`crates/peelbox-wolfi/testdata/`, so the tests need no network.

## Adding a fixture

1. Add the directory with the files detection needs: manifests, lockfiles, entry points.
2. Create its `universalbuild.json` as `[]`.
3. Run `PEELBOX_UPDATE_SNAPSHOTS=1 cargo test -p peelbox-pipeline --test static_e2e`.
4. Read the snapshot it wrote. It is the expected result from now on, so it must be right.
