// SPDX-License-Identifier: MIT

use eltk_core::UsageRecord;
use serde_json::json;

use super::{
    StoredUsageReport, format_report_filters, is_date_only, report_filters_json, report_store_json,
};
use crate::totals::{CostTotals, ScanTotals, scan_totals_json};

const UNKNOWN_DATE: &str = "unknown";

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct DailyUsage {
    /// `None` when the stored timestamps do not start with a date.
    date: Option<String>,
    record_count: usize,
    totals: ScanTotals,
    cost: CostTotals,
}

pub(super) fn daily_usage(mut records: Vec<UsageRecord>) -> Vec<DailyUsage> {
    records.sort_by_cached_key(|record| {
        let date = utc_date(record).map(str::to_owned);
        (date.is_none(), date)
    });

    records
        .chunk_by(|a, b| utc_date(a) == utc_date(b))
        .map(|day| DailyUsage {
            date: utc_date(&day[0]).map(str::to_owned),
            record_count: day.len(),
            totals: ScanTotals::from_records(day),
            cost: CostTotals::from_records(day),
        })
        .collect()
}

fn utc_date(record: &UsageRecord) -> Option<&str> {
    record
        .observed_at
        .as_str()
        .get(..10)
        .filter(|date| is_date_only(date))
}

pub(super) fn format_daily_report(report: &StoredUsageReport, days: &[DailyUsage]) -> String {
    let header = [
        "date",
        "records",
        "input",
        "output",
        "cache read",
        "cache write",
        "total tokens",
        "cost",
    ]
    .map(str::to_owned);
    let mut rows = vec![header];
    rows.extend(days.iter().map(|day| {
        table_row(
            day.date.as_deref().unwrap_or(UNKNOWN_DATE),
            day.record_count,
            &day.totals,
            &day.cost,
        )
    }));
    rows.push(table_row(
        "total",
        report.record_count,
        &report.totals,
        &report.cost,
    ));

    format!(
        "EndlessTokens daily report\n\
         store path: {}\n\
         filters: {}\n\
         days: UTC\n\n\
         {}\n\n\
         records with unknown cost: {}",
        report.path.display(),
        format_report_filters(&report.filters),
        format_table(&rows),
        report.cost.unknown_records,
    )
}

fn table_row(label: &str, records: usize, totals: &ScanTotals, cost: &CostTotals) -> [String; 8] {
    [
        label.to_owned(),
        records.to_string(),
        totals.input_tokens.to_string(),
        totals.output_tokens.to_string(),
        totals.cache_read_input_tokens.to_string(),
        totals.cache_creation_input_tokens.to_string(),
        totals.total_tokens.to_string(),
        cost.amount_text(),
    ]
}

fn format_table(rows: &[[String; 8]]) -> String {
    let widths: [usize; 8] =
        std::array::from_fn(|column| rows.iter().map(|row| row[column].len()).max().unwrap_or(0));

    rows.iter()
        .map(|row| {
            let [date, numbers @ .., cost] = row;
            let mut line = format!("{date:<width$}", width = widths[0]);
            for (value, width) in numbers.iter().zip(&widths[1..]) {
                line.push_str(&format!("  {value:>width$}"));
            }
            format!("{line}  {cost}")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn format_daily_report_json(report: &StoredUsageReport, days: &[DailyUsage]) -> String {
    let days = days
        .iter()
        .map(|day| {
            json!({
                "date": day.date,
                "records": day.record_count,
                "totals": scan_totals_json(day.totals),
                "cost": day.cost.json(),
            })
        })
        .collect::<Vec<_>>();
    let value = json!({
        "format": "eltk_report_daily_v1",
        "timezone": "UTC",
        "store": report_store_json(report),
        "filters": report_filters_json(&report.filters),
        "days": days,
        "records": report.record_count,
        "totals": scan_totals_json(report.totals),
        "cost": report.cost.json(),
    });

    serde_json::to_string_pretty(&value).expect("daily report json is serializable")
}

#[cfg(test)]
mod tests {
    use crate::{run, test_support::*};
    use eltk_core::{CostInfo, UsageRecord, UsdNanos};
    use eltk_store::UsageStore;
    use serde_json::{Value, json};

    fn record(id: &str, observed_at: &str, cost_nanos: Option<i64>) -> UsageRecord {
        let mut record = test_record_with_model_at(id, id, "claude-unreleased", observed_at);
        if let Some(nanos) = cost_nanos {
            record.cost = CostInfo::reported(UsdNanos::new(nanos));
        }
        record
    }

    fn run_daily(records: &[UsageRecord], extra_args: &[&str]) -> String {
        let temp = TestDir::new("report-daily");
        let db_path = temp.path().join("usage.db");
        let mut store = UsageStore::open(&db_path).unwrap();
        store.upsert_usage_records(records).unwrap();
        drop(store);

        let path = db_path.to_string_lossy().into_owned();
        let args = ["report", "daily", "--store", &path];
        run(args.iter().chain(extra_args).map(|arg| (*arg).to_owned()))
            .unwrap()
            .replace(&path, "/tmp/usage.db")
    }

    fn run_daily_json(records: &[UsageRecord], extra_args: &[&str]) -> Value {
        let args = [extra_args, &["--json"]].concat();
        serde_json::from_str(&run_daily(records, &args)).unwrap()
    }

    fn dates(report: &Value) -> Vec<&Value> {
        report["days"]
            .as_array()
            .unwrap()
            .iter()
            .map(|day| &day["date"])
            .collect()
    }

    fn mixed_records() -> Vec<UsageRecord> {
        vec![
            record("malformed-low", "", Some(1_000_000)),
            record("malformed-high", "yesterday", None),
            record("known", "2026-06-13T23:59:59.999Z", Some(2_000_000)),
            record("next-day", "2026-06-14T00:00:00Z", Some(3_000_000)),
            record("next-day-unknown", "2026-06-14T12:00:00Z", None),
            record("unknown", "2026-06-16T00:00:00Z", None),
        ]
    }

    #[test]
    fn daily_text_lists_days_then_unknown_dates_then_total() {
        assert_eq!(
            run_daily(&mixed_records(), &[]),
            "\
EndlessTokens daily report
store path: /tmp/usage.db
filters: none
days: UTC

date        records  input  output  cache read  cache write  total tokens  cost
2026-06-13        1     10       5           3            4            25  $0.002000
2026-06-14        2     20      10           6            8            50  $0.003000 (partial)
2026-06-16        1     10       5           3            4            25  unknown
unknown           2     20      10           6            8            50  $0.001000 (partial)
total             6     60      30          18           24           150  $0.006000 (partial)

records with unknown cost: 3"
        );
    }

    #[test]
    fn daily_json_has_documented_shape() {
        let records = [record("known", "2026-06-13T12:00:00Z", Some(2_000_000))];
        let totals = json!({
            "total_tokens": 25,
            "bucket_tokens": 22,
            "input_tokens": 10,
            "output_tokens": 5,
            "cache_read_input_tokens": 3,
            "cache_creation_input_tokens": 4,
            "reasoning_output_tokens": 2,
            "extra_reported_tokens": 1,
            "server_tool_requests": 3,
        });
        let cost = json!({"known_nanos_usd": 2_000_000, "unknown_records": 0});

        assert_eq!(
            run_daily_json(&records, &["--from", "2026-06-13"]),
            json!({
                "format": "eltk_report_daily_v1",
                "timezone": "UTC",
                "store": {"path": "/tmp/usage.db"},
                "filters": {"from": "2026-06-13", "to": null, "model": null},
                "days": [{
                    "date": "2026-06-13",
                    "records": 1,
                    "totals": totals,
                    "cost": cost,
                }],
                "records": 1,
                "totals": totals,
                "cost": cost,
            })
        );
    }

    #[test]
    fn daily_rows_add_up_to_the_total() {
        let report = run_daily_json(&mixed_records(), &[]);
        let days = report["days"].as_array().unwrap();
        let sum = |pointer: &str| -> u64 {
            days.iter()
                .map(|day| day.pointer(pointer).unwrap().as_u64().unwrap_or(0))
                .sum()
        };

        assert_eq!(
            dates(&report),
            [
                &json!("2026-06-13"),
                &json!("2026-06-14"),
                &json!("2026-06-16"),
                &Value::Null
            ]
        );
        for pointer in [
            "/records",
            "/totals/total_tokens",
            "/cost/known_nanos_usd",
            "/cost/unknown_records",
        ] {
            assert_eq!(
                Some(sum(pointer)),
                report.pointer(pointer).unwrap().as_u64()
            );
        }
        assert_eq!(days[2]["cost"]["known_nanos_usd"], Value::Null);
    }

    #[test]
    fn daily_filters_limit_days_and_total() {
        let report = run_daily_json(
            &mixed_records(),
            &["--from", "2026-06-14", "--to", "2026-06-14"],
        );

        assert_eq!(dates(&report), [&json!("2026-06-14")]);
        assert_eq!(report["records"], 2);
    }

    #[test]
    fn daily_report_without_matching_records_is_empty() {
        let args = ["--from", "2027-01-01", "--to", "2027-01-02"];

        let text = run_daily(&mixed_records(), &args);
        let report = run_daily_json(&mixed_records(), &args);

        assert!(text.contains("cost\ntotal"));
        assert_eq!(report["days"], json!([]));
        assert_eq!(report["records"], 0);
        assert_eq!(report["cost"]["known_nanos_usd"], 0);
    }
}
