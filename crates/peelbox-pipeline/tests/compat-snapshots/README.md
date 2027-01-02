# Compat snapshots

What detection decides for the example repositories of two other builders,
[railpack](https://github.com/railwayapp/railpack) and
[nixpacks](https://github.com/railwayapp/nixpacks). They are a second, larger set of
repositories to hold detection to: written by other people, for other tools.

```
compat-snapshots/
├── railpack/<example>/universalbuild.json
└── nixpacks/<example>/universalbuild.json
```

Each `universalbuild.json` is this project's own detection result for that example, kept
because it was checked to be right. An example with no directory here is one detection does
not handle. `expected_output.txt` and `expected_log.txt` say what the built image prints, for
`hack/plan-smoke.sh`.

The examples themselves are not in this repository. Both projects are MIT-licensed;
`hack/fetch-compat-fixtures.sh` fetches their `examples/` directories, at the commits pinned
in `../compat-sources.toml`, into `target/external/`.

```sh
./hack/fetch-compat-fixtures.sh
cargo test -p peelbox-pipeline --test static_e2e -- compat     # detection against the snapshots
PEELBOX_UPDATE_SNAPSHOTS=1 cargo test -p peelbox-pipeline --test static_e2e -- compat
```

Without the fetched examples the compat tests are not there: `cargo test --workspace` runs
only the fixtures in `../fixtures/`. A snapshot holding `[]` marks an example detection finds
nothing in; its test is ignored.
