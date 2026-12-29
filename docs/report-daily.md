# Daily Report

`eltk report daily` shows stored usage and cost per day. It takes the same
options as `eltk report`.

```sh
cargo run -p eltk -- report daily --from 2026-06-01 --to 2026-06-30
```

## Days

- Days are UTC, like `--from`, `--to`, and price dates. Evening usage in the
  Americas can therefore appear under the next day.
- Days are listed oldest first. Days without records are omitted.
- Records whose timestamp does not start with a valid date are grouped last,
  under `unknown`.
- A record that had no timestamp in its transcript is stored with the time it
  was scanned, so it counts toward that day. Its cost is unknown unless the
  source reported one.

In text output, `total tokens` includes reasoning and extra reported tokens, so
it can exceed the sum of the token columns beside it.

## JSON Output

`eltk report daily --json` emits this shape. The current format version is
`eltk_report_daily_v1`.

```json
{
  "format": "eltk_report_daily_v1",
  "timezone": "UTC",
  "store": { "path": "/path/to/endlesstokens.db" },
  "filters": { "from": "2026-06-01", "to": null, "model": null },
  "days": [
    {
      "date": "2026-06-13",
      "records": 1,
      "totals": {},
      "cost": {}
    }
  ],
  "records": 1,
  "totals": {},
  "cost": {}
}
```

| Field | Meaning |
| --- | --- |
| `format` | JSON contract identifier. Consumers should check this before parsing. |
| `timezone` | Time zone of the `days` dates. Currently always `UTC`. |
| `store` | Path of the SQLite database that was read. |
| `filters` | Values of `--from`, `--to`, and `--model`, or `null` when not set. |
| `days` | One object per day, or an empty array when no records match. |
| `days[].date` | `YYYY-MM-DD`, or `null` for records without a valid date. |
| `records` | Number of stored records in the day or the whole report. |
| `totals` | Token totals. See [the field list](scan-json.md#totals). |
| `cost` | Known cost and unknown-cost count. See [Cost](scan-json.md#cost). |

The top-level `records`, `totals`, and `cost` cover every day in the report.
