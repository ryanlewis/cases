# Development

## Layout

| Path | Holds |
| --- | --- |
| `crates/core` (`cases-core`) | the pure core: event replay, transition rules and answer validation. No IO, no clock, no SQLite. |
| `crates/id` (`cases-id`) | case ids: the Sqids encoding of a case's numeric key. `no_std`, no dependencies. Ids are a permanent contract, and its tests pin them. |
| `crates/store-sqlite` (`cases-store-sqlite`) | the store in one SQLite file, with the actors table, archive and delete, and the poller that `wait` and the inbox use. |
| `crates/store-remote` (`cases-store-remote`) | the store protocol: the store routes over HTTP, as `RemoteStore`. A forwarded store uses it, over a pipe to a child process (`ssh://`, `exec:`) or over HTTP. |
| `crates/vectors` (`cases-vectors`) | the runner of the store vectors in `spec/vectors/store/`. Each store runs them in its tests. |
| `crates/cli` | the `cases` binary and the web inbox. The inbox is a Preact app in TypeScript; `build.rs` strips the types with oxc, so the build needs no node, and the result is embedded in the binary. |
| `spec/vectors/` | the core's contract as JSON vectors. Its `README.md` describes the format, and `CHANGES.md` records every change to a rule. |
| `crates/cli/STORIES.md` | maps each user story's acceptance criteria to the tests that prove them. |
| `docs/design/` | design notes. |

## Checks

```sh
cargo fmt --all
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
cargo deny check
cargo mutants -p cases-core -p cases-id -p cases-store-sqlite -p cases-store-remote
.github/scripts/semver-check.sh origin/main
.github/scripts/check-vector-changes.py origin/main
(cd crates/cli/src/commands/serve/web && npm ci --ignore-scripts && npx tsc --noEmit -p tsconfig.json && npm test)
```

Install the tools with `cargo install --locked cargo-deny cargo-mutants cargo-semver-checks`. CI runs all of the checks.

- `cargo deny check` checks advisories, licences and sources against `deny.toml`.
- `cargo mutants` changes the code of the core, the ids and the stores in small ways, and expects a test to fail each time. A pull request mutates only the code it changes; the full run is weekly, in shards, unless main has not changed since the last one that passed. Kill a survivor with a test, or exclude it in `.cargo/mutants.toml` with the reason.
- `semver-check.sh` compares the public APIs of `cases-core` and `cases-id` with the base. A breaking change fails until the pull request bumps that crate's version.
- `check-vector-changes.py` refuses a change to `spec/vectors/` without a line in `CHANGES.md` naming the vector by its description.
- The last line type-checks the inbox's TypeScript and runs its tests. npm is used only for this check, never for the build.
