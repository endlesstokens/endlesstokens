# Export Format

`eltk export <PATH>` writes every stored record to a new file, and
`eltk import <PATH>` loads that file into any EndlessTokens database.

```sh
cargo run -p eltk -- export backup.jsonl
cargo run -p eltk -- import backup.jsonl --store /path/to/other.db
```

Exports contain working directories, git branches, project names, and transcript
file paths. They do not contain prompts or responses. Review a file before you
share it. On Unix, only your user can read a new export.

## File Layout

The file is UTF-8 JSON Lines. Each line, including the last, ends with a line
feed. The first line is the header:

```json
{"format":"endlesstokens-export","version":1,"records":5,"checksum":"e9900c2f2fa6d8dff3e58a5941a6a9ac"}
```

| Field | Meaning |
| --- | --- |
| `format` | Always `endlesstokens-export` |
| `version` | Format version, currently `1` |
| `records` | Number of lines after the header |
| `checksum` | 128-bit FNV-1a hash of every byte after the header's line feed, as 32 lowercase hex digits |

The checksum detects accidental damage. It does not protect against deliberate
changes.

Every other line is one record with two fields:

| Field | Meaning |
| --- | --- |
| `machine_id` | ID of the machine that recorded the usage |
| `usage_record` | The stored record |

`usage_record` contains:

| Field | Meaning |
| --- | --- |
| `id` | Record ID, derived from `dedup` |
| `dedup` | Fields that identify the record: `scope`, `agent`, `provider`, `stable_key` |
| `observed_at` | UTC time of the usage |
| `source` | Transcript path, position, parser version, and the time it was read |
| `actor` | Agent, provider, and model |
| `context` | Session, message, and request IDs, `cwd`, project, git branch, and flags |
| `usage` | Token counts and server tool requests |
| `cost` | Stored cost in billionths of a US dollar, and how it was found |
| `quality` | Confidence levels and warnings |

Unknown values are `null`. An unknown cost is `null`, never `0`. Values with a
fixed set of choices are strings such as `"calculated"`. A choice that carries
data is an object with one key, such as `{"other":"example"}`.

[export-v1.jsonl](../crates/eltk-store/tests/fixtures/export-v1.jsonl) is a
complete example with every field and choice.

The export leaves out scan positions and the times when database rows were
created or updated.

## Import Rules

- `eltk` checks the whole file before it opens or creates the database. It
  rejects a damaged file, an unknown field, or a version it does not support.
- All changes are saved together. If the import fails, no record changes.
- New records keep the machine ID from the file. A record that is already stored
  keeps its stored machine ID. The database's own machine ID never changes.
- Duplicates follow the same rules as a scan. Importing a file again changes
  nothing.
- If the stored and imported copies of a record came from different parser
  versions, the imported copy is used only when it came from the version in this
  build of `eltk`. An old backup cannot replace newer results.

## Moving to Another Database

A new database has its own machine ID, even on the same computer. After you
import a backup into it, old records keep the old ID and new scans use the new
one. To keep the ID, copy the database file while `eltk` is not running instead
of using export and import.
