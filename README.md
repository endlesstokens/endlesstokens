# EndlessTokens

Your token usage, forever.

## Development

See [docs/development.md](docs/development.md) for the full local setup.

Run the initial CLI smoke check:

```sh
cargo run -p eltk -- --version
```

Scan Claude Code usage:

```sh
cargo run -p eltk -- scan --root /path/to/claude
```

Report totals from the configured SQLite store:

```sh
cargo run -p eltk -- report
```

By default, `scan` persists merged usage records to a local SQLite database at
`$XDG_DATA_HOME/endlesstokens/endlesstokens.db`, or
`~/.local/share/endlesstokens/endlesstokens.db` when `XDG_DATA_HOME` is not set.
The `cargo run` commands above use a separate
[development database](docs/development.md#development-database) instead.
Use `--store <PATH>` to choose a database for a scan, `--no-store` for a
read-only scan, or `--config <PATH>` to read `[store]` settings from TOML.
Use `report --store <PATH>` or `report --config <PATH>` to read totals from a
specific store. `report --from <DATE> --to <DATE> --model <MODEL>` narrows the
stored rows before totals are calculated. `report` does not create a missing
database.

`report daily` shows usage and cost per UTC day and takes the same options. See
[docs/report-daily.md](docs/report-daily.md) for the output rules and JSON format.

`config` shows the store path and scan sources in use. `config set store <PATH>`
and `config set sources <PATH>...` change them in the config file and keep its
other content and comments. Development builds need `--config <PATH>` to change a
file. `scan --root` and `CLAUDE_CONFIG_DIR` take priority over configured sources.

Repeated scans into the same database read only the lines added since the last
scan, and their totals cover only those lines. A transcript that was replaced,
truncated, or changed near the last read position is read again in full. Use
`report` for stored totals.

Each database gets a random machine ID when it is created, or when an older
database is upgraded. `machine` prints it:

```sh
cargo run -p eltk -- machine
```

Stored records keep the ID of the machine that recorded them, so usage from
several computers can be told apart later. The ID contains nothing about the
computer and does not affect how duplicates are found. It lives in the database:
deleting the database creates a new ID on the next scan, and copying the database
to another computer copies the ID too.

Write every stored record to a file, or load such a file into a database:

```sh
cargo run -p eltk -- export backup.jsonl
cargo run -p eltk -- import backup.jsonl
```

`export` never overwrites a file. Its output contains working directories, git
branches, and file paths. Importing a file again changes nothing, and a damaged
file is rejected before anything is written. See
[docs/export-format.md](docs/export-format.md) for the format and import rules.

By default, `scan` excludes synthetic and API-error rows from displayed totals
and reports their token buckets separately. Use `--include-excluded` when you
want displayed totals to include those observed rows, such as subscription
auditing where all local token activity matters. Use `--json` for
machine-readable scan output. See [docs/scan-json.md](docs/scan-json.md) for
the JSON output contract.

`scan` and `report` also show total cost, calculated offline from a price table
built into `eltk`. Each record uses the Anthropic API list price in effect on
its date. Records that cannot be priced count as unknown rather than $0, and the
total is marked partial. See [Cost](docs/scan-json.md#cost) for the rules.

Run the workspace checks:

```sh
cargo check --all-targets
cargo test --all-targets
```

Run the full local CI task:

```sh
mise run ci
```

An example configuration lives in [config.example.toml](config.example.toml).

See [CONTRIBUTING.md](CONTRIBUTING.md) for contribution guidance and
[SECURITY.md](SECURITY.md) for vulnerability reporting.

## Prior Art

See [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md) for related projects and
credits.

## Commit Messages

Use Conventional Commit-style subjects:

```text
<type>: <imperative summary>
```

Common prefixes:

- `feat`: user-facing features
- `fix`: bug fixes
- `docs`: documentation and repo guidance
- `ci`: CI and release automation
- `build`: build system, packaging, and dependency tooling
- `deps`: dependency updates
- `docker`: Docker image and base image updates
- `test`: tests and test infrastructure
- `refactor`: behavior-preserving code changes
- `chore`: repository maintenance
- `perf`: performance improvements

## License

EndlessTokens is licensed under the MIT License. See [LICENSE](LICENSE).
