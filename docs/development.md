# Development

EndlessTokens uses a Rust workspace and a pinned `mise` toolchain. The workspace
currently tests against Rust 1.95.

## Setup

```sh
mise trust
mise install
```

In sandboxed automation where interactive trust is not appropriate, set
`MISE_TRUSTED_CONFIG_PATHS=$PWD` for the command being run.

## Common Commands

```sh
cargo run -p eltk -- --version
cargo check --all-targets
cargo test --all-targets
cargo clippy --all-targets -- -D warnings
cargo fmt --all -- --check
```

Prefer the `mise` tasks for normal development because they pin the tool
versions used by local CI:

```sh
mise run check
mise run test
mise run ci
```

## Development Database

Development runs never touch your real usage history. Each checkout keeps its
own database at `target/dev/endlesstokens.db`, so worktrees do not share data and
`cargo clean` removes it.

- Debug builds ignore `ELTK_CONFIG` and your personal config file.
- `cargo run --release` uses `dev/config.toml`, which `.cargo/config.toml`
  selects. `config set` in such a run edits that tracked file.
- `config set` in a debug build changes nothing unless you pass `--config`.

An explicit `--store` or `--config` still wins. `target/release/eltk` started
without Cargo behaves like an installed copy and writes to your real database.

## Task Reference

| Task | Purpose |
| --- | --- |
| `fmt` | Check Rust formatting |
| `check` | Run fast Rust type checks |
| `clippy` | Run Rust lints with warnings denied |
| `test` | Run all Rust tests |
| `coverage` | Run tests with a coverage summary |
| `workflow-lint` | Lint GitHub Actions workflows when present |
| `notices` | Check third-party notices against Cargo.lock |
| `audit` | Scan Rust dependencies for security advisories |
| `secret-scan` | Scan committed history for leaked secrets |
| `security-scan` | Scan the filesystem for high-severity findings |
| `build` | Build the release binary |
| `ci` | Run the main local CI task graph |

The `audit` and `security-scan` tasks use ignored caches under `target/`.
Refreshing those databases requires network access.

## Worktrees

Give each worktree one branch, one pull request, and one stated scope. Keep the
main checkout on `main`, and run `mise trust` there once so new worktrees can
reuse the approval.

[Paseo](https://github.com/getpaseo/paseo) is optional. It reads `paseo.json`,
sets up new worktrees, and offers `check`, `test`, and `ci` scripts. Without it:

```sh
git fetch origin
git worktree add -b feat/store-example ../eltk-store-example origin/main
cd ../eltk-store-example
scripts/setup-worktree.sh
```

The setup script reuses the `mise trust` approval only when `mise.toml` matches
the main checkout. The Paseo `ci` script runs in one worktree at a time.

Paseo runs the setup command from the branch it checks out. Review a pull
request from a fork before opening it in a worktree.

## Continuous Integration

GitHub Actions runs `mise run ci` on pull requests and pushes to `main`.
Dependabot opens weekly grouped updates for GitHub Actions and Cargo
dependencies.

## Local Artifacts

Do not commit `target/`, `.anvilkit/`, scanner caches, local databases, real
agent transcripts, or one-off review notes. Keep committed fixtures sanitized
and deterministic.
