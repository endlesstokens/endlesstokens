// SPDX-License-Identifier: MIT

mod daily;

use std::path::PathBuf;

use daily::{daily_usage, format_daily_report, format_daily_report_json};
use eltk_core::{UsageRecord, price_record};
use eltk_store::UsageStore;
use serde_json::json;

use crate::{
    CliError, Command, OutputFormat,
    config::{LoadedConfig, load_config, resolve_store_path},
    totals::{CostTotals, ScanTotals, scan_totals_json},
};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct ReportOptions {
    daily: bool,
    output_format: OutputFormat,
    config_path: Option<PathBuf>,
    store_path: Option<PathBuf>,
    filters: ReportFilters,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct StoredUsageReport {
    path: PathBuf,
    filters: ReportFilters,
    record_count: usize,
    first_observed_at: Option<String>,
    last_observed_at: Option<String>,
    totals: ScanTotals,
    cost: CostTotals,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct ReportFilters {
    from: Option<String>,
    to: Option<String>,
    model: Option<String>,
}

pub(crate) fn parse_report_args(
    args: impl IntoIterator<Item = String>,
) -> Result<Command, CliError> {
    let mut daily = false;
    let mut output_format = OutputFormat::Text;
    let mut config_path = None;
    let mut store_path = None;
    let mut filters = ReportFilters::default();
    let mut args = args.into_iter();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => return Ok(Command::ReportHelp),
            "daily" => daily = true,
            "--json" => output_format = OutputFormat::Json,
            "--from" => {
                let Some(value) = args.next() else {
                    return Err(CliError::usage(
                        "missing value after --from\ntry 'eltk report --help'",
                    ));
                };
                filters.from = Some(value);
            }
            "--to" => {
                let Some(value) = args.next() else {
                    return Err(CliError::usage(
                        "missing value after --to\ntry 'eltk report --help'",
                    ));
                };
                filters.to = Some(value);
            }
            "--model" => {
                let Some(value) = args.next() else {
                    return Err(CliError::usage(
                        "missing value after --model\ntry 'eltk report --help'",
                    ));
                };
                filters.model = Some(value);
            }
            "--config" => {
                let Some(path) = args.next() else {
                    return Err(CliError::usage(
                        "missing path after --config\ntry 'eltk report --help'",
                    ));
                };
                config_path = Some(PathBuf::from(path));
            }
            "--store" => {
                let Some(path) = args.next() else {
                    return Err(CliError::usage(
                        "missing path after --store\ntry 'eltk report --help'",
                    ));
                };
                store_path = Some(PathBuf::from(path));
            }
            _ => {
                if let Some(path) = arg.strip_prefix("--config=") {
                    config_path = Some(PathBuf::from(path));
                } else if let Some(path) = arg.strip_prefix("--store=") {
                    store_path = Some(PathBuf::from(path));
                } else if let Some(value) = arg.strip_prefix("--from=") {
                    filters.from = Some(value.to_owned());
                } else if let Some(value) = arg.strip_prefix("--to=") {
                    filters.to = Some(value.to_owned());
                } else if let Some(value) = arg.strip_prefix("--model=") {
                    filters.model = Some(value.to_owned());
                } else {
                    return Err(CliError::usage(format!(
                        "unknown report argument: {arg}\ntry 'eltk report --help'"
                    )));
                }
            }
        }
    }

    validate_report_filters(&filters)?;

    Ok(Command::Report(ReportOptions {
        daily,
        output_format,
        config_path,
        store_path,
        filters,
    }))
}

fn validate_report_filters(filters: &ReportFilters) -> Result<(), CliError> {
    if let Some(from) = &filters.from {
        validate_report_time_filter("--from", from)?;
    }

    if let Some(to) = &filters.to {
        validate_report_time_filter("--to", to)?;
    }

    if let (Some(from), Some(to)) = (&filters.from, &filters.to) {
        let to_bound = report_to_upper_bound(to);
        if from.as_str() > to_bound.as_str() {
            return Err(CliError::usage(
                "--from must be earlier than or equal to --to\ntry 'eltk report --help'",
            ));
        }
    }

    Ok(())
}

fn validate_report_time_filter(flag: &str, value: &str) -> Result<(), CliError> {
    if is_date_only(value) || is_utc_second_timestamp(value) {
        return Ok(());
    }

    Err(CliError::usage(format!(
        "{flag} must be YYYY-MM-DD or YYYY-MM-DDTHH:MM:SSZ\ntry 'eltk report --help'"
    )))
}

pub(crate) fn run_report(options: ReportOptions) -> Result<String, CliError> {
    let loaded_config = load_config(options.config_path.as_deref())?;
    let path = resolve_report_store_path(&options, &loaded_config)?;
    if !path.exists() {
        return Err(CliError::runtime(format!(
            "store does not exist: {}\nrun 'eltk scan' first or set --store",
            path.display()
        )));
    }

    let store = UsageStore::open(&path)
        .map_err(|error| CliError::runtime(format!("failed to open store: {error}")))?;
    let records = store
        .list_usage_records()
        .map_err(|error| CliError::runtime(format!("failed to read store: {error}")))?;
    let mut records = filter_report_records(records, &options.filters);
    records.iter_mut().for_each(price_record);
    let report = StoredUsageReport::from_filtered_records(path, &records, options.filters);

    if options.daily {
        let days = daily_usage(records);
        return Ok(match options.output_format {
            OutputFormat::Text => format_daily_report(&report, &days),
            OutputFormat::Json => format_daily_report_json(&report, &days),
        });
    }

    Ok(match options.output_format {
        OutputFormat::Text => format_report(&report),
        OutputFormat::Json => format_report_json(&report),
    })
}

pub(crate) fn report_help_text() -> String {
    format!(
        "{program} report\n\nReport stored usage totals.\n\nUsage: {program} report [daily] [OPTIONS]\n\nArguments:\n  daily            Show usage and cost per UTC day\n\nOptions:\n      --config <PATH>  Read configuration from a TOML file\n      --store <PATH>   Read usage records from this SQLite database\n      --from <VALUE>   Include records observed at or after this date/timestamp\n      --to <VALUE>     Include records observed at or before this date/timestamp\n      --model <MODEL>  Include records for this model only\n      --json           Print machine-readable JSON\n  -h, --help           Print help",
        program = eltk_core::CLI_NAME
    )
}

fn resolve_report_store_path(
    options: &ReportOptions,
    loaded_config: &LoadedConfig,
) -> Result<PathBuf, CliError> {
    resolve_store_path(options.store_path.as_deref(), loaded_config)?.ok_or_else(|| {
        CliError::runtime("store is disabled in config; set --store or enable [store]")
    })
}

fn filter_report_records(records: Vec<UsageRecord>, filters: &ReportFilters) -> Vec<UsageRecord> {
    if filters.is_empty() {
        return records;
    }

    records
        .into_iter()
        .filter(|record| filters.matches(record))
        .collect()
}

impl StoredUsageReport {
    fn from_filtered_records(
        path: PathBuf,
        records: &[UsageRecord],
        filters: ReportFilters,
    ) -> Self {
        Self {
            path,
            filters,
            record_count: records.len(),
            first_observed_at: records
                .first()
                .map(|record| record.observed_at.as_str().to_owned()),
            last_observed_at: records
                .last()
                .map(|record| record.observed_at.as_str().to_owned()),
            totals: ScanTotals::from_records(records),
            cost: CostTotals::from_records(records),
        }
    }
}

fn format_report(report: &StoredUsageReport) -> String {
    format!(
        "EndlessTokens report\n\
         store path: {}\n\
         filters: {}\n\
         records: {}\n\
         first observed at: {}\n\
         last observed at: {}\n\
         total tokens: {}\n\
         bucket tokens: {}\n\
         input tokens: {}\n\
         output tokens: {}\n\
         cache read input tokens: {}\n\
         cache creation input tokens: {}\n\
         reasoning output tokens: {}\n\
         extra reported tokens: {}\n\
         server tool requests: {}\n\
         {}",
        report.path.display(),
        format_report_filters(&report.filters),
        report.record_count,
        optional_report_value(report.first_observed_at.as_deref()),
        optional_report_value(report.last_observed_at.as_deref()),
        report.totals.total_tokens,
        report.totals.bucket_tokens,
        report.totals.input_tokens,
        report.totals.output_tokens,
        report.totals.cache_read_input_tokens,
        report.totals.cache_creation_input_tokens,
        report.totals.reasoning_output_tokens,
        report.totals.extra_total_tokens,
        report.totals.server_tool_requests,
        report.cost,
    )
}

fn format_report_filters(filters: &ReportFilters) -> String {
    if filters.is_empty() {
        return "none".to_owned();
    }

    let mut parts = Vec::new();
    if let Some(from) = &filters.from {
        parts.push(format!("from {from}"));
    }
    if let Some(to) = &filters.to {
        parts.push(format!("to {to}"));
    }
    if let Some(model) = &filters.model {
        parts.push(format!("model {model}"));
    }

    parts.join("; ")
}

fn optional_report_value(value: Option<&str>) -> &str {
    value.unwrap_or("none")
}

fn format_report_json(report: &StoredUsageReport) -> String {
    let value = json!({
        "format": "eltk_report_v1",
        "store": report_store_json(report),
        "filters": report_filters_json(&report.filters),
        "records": report.record_count,
        "first_observed_at": report.first_observed_at,
        "last_observed_at": report.last_observed_at,
        "totals": scan_totals_json(report.totals),
        "cost": report.cost.json(),
    });

    serde_json::to_string_pretty(&value).expect("report json is serializable")
}

fn report_store_json(report: &StoredUsageReport) -> serde_json::Value {
    json!({
        "path": report.path.to_string_lossy(),
    })
}

fn report_filters_json(filters: &ReportFilters) -> serde_json::Value {
    json!({
        "from": filters.from.as_deref(),
        "to": filters.to.as_deref(),
        "model": filters.model.as_deref(),
    })
}

impl ReportFilters {
    fn is_empty(&self) -> bool {
        self.from.is_none() && self.to.is_none() && self.model.is_none()
    }

    fn matches(&self, record: &UsageRecord) -> bool {
        if let Some(from) = &self.from
            && record.observed_at.as_str() < from.as_str()
        {
            return false;
        }

        if let Some(to) = &self.to {
            let to_bound = report_to_upper_bound(to);
            if record.observed_at.as_str() > to_bound.as_str() {
                return false;
            }
        }

        if let Some(model) = &self.model
            && !record_matches_model(record, model)
        {
            return false;
        }

        true
    }
}

fn record_matches_model(record: &UsageRecord, model: &str) -> bool {
    record.actor.model_normalized.as_deref() == Some(model)
        || record.actor.model_raw.as_deref() == Some(model)
}

fn report_to_upper_bound(value: &str) -> String {
    if is_date_only(value) {
        format!("{value}~")
    } else {
        value.to_owned()
    }
}

fn is_date_only(value: &str) -> bool {
    parse_report_date(value).is_some()
}

fn is_utc_second_timestamp(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 20
        && bytes[10] == b'T'
        && bytes[13] == b':'
        && bytes[16] == b':'
        && bytes[19] == b'Z'
        && parse_report_date_bytes(&bytes[..10]).is_some()
        && parse_fixed_digits(&bytes[11..13]).is_some_and(|hour| hour <= 23)
        && parse_fixed_digits(&bytes[14..16]).is_some_and(|minute| minute <= 59)
        && parse_fixed_digits(&bytes[17..19]).is_some_and(|second| second <= 59)
}

fn parse_report_date(value: &str) -> Option<(u32, u32, u32)> {
    parse_report_date_bytes(value.as_bytes())
}

fn parse_report_date_bytes(bytes: &[u8]) -> Option<(u32, u32, u32)> {
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }

    let year = parse_fixed_digits(&bytes[0..4])?;
    let month = parse_fixed_digits(&bytes[5..7])?;
    let day = parse_fixed_digits(&bytes[8..10])?;
    if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
        return None;
    }

    Some((year, month, day))
}

fn parse_fixed_digits(bytes: &[u8]) -> Option<u32> {
    bytes.iter().try_fold(0_u32, |value, byte| {
        if !byte.is_ascii_digit() {
            return None;
        }

        Some(value * 10 + u32::from(byte - b'0'))
    })
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

fn is_leap_year(year: u32) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{parse_command, run, test_support::*};
    use eltk_core::{CostInfo, MeteredUsage, TokenUsage, UsdNanos};
    use std::fs;

    #[test]
    fn report_help_lists_store_options() {
        let help = report_help_text();

        assert!(help.contains("eltk report [daily]"));
        assert!(help.contains("--config <PATH>"));
        assert!(help.contains("--store <PATH>"));
        assert!(help.contains("--from <VALUE>"));
        assert!(help.contains("--to <VALUE>"));
        assert!(help.contains("--model <MODEL>"));
        assert!(help.contains("--json"));
    }

    #[test]
    fn parses_report_options() {
        let command = parse_command([
            "report".to_owned(),
            "--config=/tmp/eltk.toml".to_owned(),
            "--store".to_owned(),
            "/tmp/usage.db".to_owned(),
            "--from".to_owned(),
            "2026-06-13".to_owned(),
            "--to=2026-06-14T00:00:00Z".to_owned(),
            "--model".to_owned(),
            "claude-sonnet-4-20250514".to_owned(),
            "--json".to_owned(),
        ])
        .unwrap();

        assert_eq!(
            command,
            Command::Report(ReportOptions {
                daily: false,
                output_format: OutputFormat::Json,
                config_path: Some(PathBuf::from("/tmp/eltk.toml")),
                store_path: Some(PathBuf::from("/tmp/usage.db")),
                filters: ReportFilters {
                    from: Some("2026-06-13".to_owned()),
                    to: Some("2026-06-14T00:00:00Z".to_owned()),
                    model: Some("claude-sonnet-4-20250514".to_owned()),
                },
            })
        );
    }

    #[test]
    fn rejects_report_store_without_path() {
        let error = parse_command(["report".to_owned(), "--store".to_owned()]).unwrap_err();

        assert_eq!(error.exit_code, 2);
        assert!(error.message.contains("missing path after --store"));
    }

    #[test]
    fn rejects_report_filter_range_when_from_is_after_to() {
        let error = parse_command([
            "report".to_owned(),
            "--from".to_owned(),
            "2026-06-14".to_owned(),
            "--to".to_owned(),
            "2026-06-13".to_owned(),
        ])
        .unwrap_err();

        assert_eq!(error.exit_code, 2);
        assert!(error.message.contains("--from must be earlier"));
    }

    #[test]
    fn rejects_malformed_report_date_filters() {
        for (flag, value) in [
            ("--from", "2026-6-13"),
            ("--from", "2026-99-99"),
            ("--to", "2026-02-30"),
            ("--to", "2026-06-13T25:00:00Z"),
        ] {
            let error = parse_command(["report".to_owned(), flag.to_owned(), value.to_owned()])
                .unwrap_err();

            assert_eq!(error.exit_code, 2);
            assert!(error.message.contains(flag));
            assert!(error.message.contains("YYYY-MM-DD"));
        }
    }

    #[test]
    fn formats_report() {
        let report = StoredUsageReport::from_filtered_records(
            PathBuf::from("/tmp/usage.db"),
            &[
                test_record_at("2026-06-13T00:00:00Z"),
                test_record_with_message_at("msg-next", "req-next", "2026-06-13T01:00:00Z"),
            ],
            ReportFilters::default(),
        );

        let output = format_report(&report);

        assert!(output.contains("EndlessTokens report"));
        assert!(output.contains("store path: /tmp/usage.db"));
        assert!(output.contains("filters: none"));
        assert!(output.contains("records: 2"));
        assert!(output.contains("first observed at: 2026-06-13T00:00:00Z"));
        assert!(output.contains("last observed at: 2026-06-13T01:00:00Z"));
        assert!(output.contains("total tokens: 50"));
        assert!(output.contains("bucket tokens: 44"));
        assert!(output.contains("server tool requests: 6"));
    }

    #[test]
    fn formats_report_json() {
        let report = StoredUsageReport::from_filtered_records(
            PathBuf::from("/tmp/usage.db"),
            &[test_record()],
            ReportFilters::default(),
        );

        let output = format_report_json(&report);
        let value: serde_json::Value = serde_json::from_str(&output).unwrap();

        assert_eq!(value["format"], "eltk_report_v1");
        assert_eq!(value["store"]["path"], "/tmp/usage.db");
        assert_eq!(value["filters"]["from"], serde_json::Value::Null);
        assert_eq!(value["filters"]["to"], serde_json::Value::Null);
        assert_eq!(value["filters"]["model"], serde_json::Value::Null);
        assert_eq!(value["records"], 1);
        assert_eq!(value["first_observed_at"], "2026-06-13T00:00:00Z");
        assert_eq!(value["last_observed_at"], "2026-06-13T00:00:00Z");
        assert_eq!(value["totals"]["total_tokens"], 25);
    }

    #[test]
    fn report_store_option_reads_existing_records() {
        let temp = TestDir::new("report-store-option");
        let db_path = temp.path().join("usage.db");
        let mut store = UsageStore::open(&db_path).unwrap();
        store
            .upsert_usage_records(&[
                test_record_with_message_at("msg-later", "req-later", "2026-06-13T01:00:00Z"),
                test_record_with_message_at("msg-earlier", "req-earlier", "2026-06-13T00:00:00Z"),
            ])
            .unwrap();
        drop(store);

        let output = run([
            "report".to_owned(),
            "--store".to_owned(),
            db_path.to_string_lossy().into_owned(),
        ])
        .unwrap();

        assert!(output.contains("EndlessTokens report"));
        assert!(output.contains(&format!("store path: {}", db_path.display())));
        assert!(output.contains("records: 2"));
        assert!(output.contains("first observed at: 2026-06-13T00:00:00Z"));
        assert!(output.contains("last observed at: 2026-06-13T01:00:00Z"));
        assert!(output.contains("total tokens: 50"));
    }

    #[test]
    fn report_json_reads_existing_records() {
        let temp = TestDir::new("report-json");
        let db_path = temp.path().join("usage.db");
        let mut store = UsageStore::open(&db_path).unwrap();
        store.upsert_usage_record(&test_record()).unwrap();
        drop(store);

        let output = run([
            "report".to_owned(),
            "--store".to_owned(),
            db_path.to_string_lossy().into_owned(),
            "--json".to_owned(),
        ])
        .unwrap();
        let value: serde_json::Value = serde_json::from_str(&output).unwrap();

        assert_eq!(value["records"], 1);
        assert_eq!(value["totals"]["total_tokens"], 25);
    }

    #[test]
    fn report_reprices_stored_records_and_keeps_reported_cost() {
        let temp = TestDir::new("report-cost");
        let db_path = temp.path().join("usage.db");
        let at = "2026-06-13T00:00:00Z";
        let mut stale = test_record_with_message_at("msg-stale", "req-stale", at);
        stale.usage = MeteredUsage {
            tokens: TokenUsage {
                output_tokens: 1_000,
                ..TokenUsage::default()
            },
            ..MeteredUsage::default()
        };
        stale.cost = CostInfo::calculated(UsdNanos::new(1), "old", "old", None);
        let mut reported = test_record_with_message_at("msg-reported", "req-reported", at);
        reported.cost = CostInfo::reported(UsdNanos::new(2_000_000));
        let unknown =
            test_record_with_model_at("msg-unknown", "req-unknown", "claude-unreleased", at);
        let mut store = UsageStore::open(&db_path).unwrap();
        store
            .upsert_usage_records(&[stale, reported, unknown])
            .unwrap();
        drop(store);

        let args = [
            "report".to_owned(),
            "--store".to_owned(),
            db_path.to_string_lossy().into_owned(),
        ];
        let text = run(args.clone()).unwrap();
        let json = run(args.into_iter().chain(["--json".to_owned()])).unwrap();
        let json: serde_json::Value = serde_json::from_str(&json).unwrap();

        assert!(text.contains("total cost: $0.017000 (partial)\nrecords with unknown cost: 1"));
        assert_eq!(
            json["cost"],
            json!({"known_nanos_usd": 17_000_000, "unknown_records": 1})
        );
    }

    #[test]
    fn report_filters_records_by_date_and_model() {
        let temp = TestDir::new("report-filters");
        let db_path = temp.path().join("usage.db");
        let model = "claude-sonnet-4-20250514";
        let mut store = UsageStore::open(&db_path).unwrap();
        store
            .upsert_usage_records(&[
                test_record_with_model_at(
                    "msg-before",
                    "req-before",
                    "claude-haiku",
                    "2026-06-12T23:00:00Z",
                ),
                test_record_with_model_at("msg-match", "req-match", model, "2026-06-13T12:00:00Z"),
                test_record_with_model_at("msg-after", "req-after", model, "2026-06-14T00:00:00Z"),
            ])
            .unwrap();
        drop(store);

        let output = run([
            "report".to_owned(),
            "--store".to_owned(),
            db_path.to_string_lossy().into_owned(),
            "--from".to_owned(),
            "2026-06-13".to_owned(),
            "--to".to_owned(),
            "2026-06-13".to_owned(),
            "--model".to_owned(),
            model.to_owned(),
        ])
        .unwrap();

        assert!(output.contains(&format!(
            "filters: from 2026-06-13; to 2026-06-13; model {model}"
        )));
        assert!(output.contains("records: 1"));
        assert!(output.contains("first observed at: 2026-06-13T12:00:00Z"));
        assert!(output.contains("last observed at: 2026-06-13T12:00:00Z"));
        assert!(output.contains("total tokens: 25"));
    }

    #[test]
    fn report_json_includes_filters() {
        let report = StoredUsageReport::from_filtered_records(
            PathBuf::from("/tmp/usage.db"),
            &[test_record()],
            ReportFilters {
                from: Some("2026-06-13".to_owned()),
                to: Some("2026-06-13".to_owned()),
                model: Some("claude-sonnet-4-20250514".to_owned()),
            },
        );

        let output = format_report_json(&report);
        let value: serde_json::Value = serde_json::from_str(&output).unwrap();

        assert_eq!(value["filters"]["from"], "2026-06-13");
        assert_eq!(value["filters"]["to"], "2026-06-13");
        assert_eq!(value["filters"]["model"], "claude-sonnet-4-20250514");
    }

    #[test]
    fn report_config_path_reads_relative_store_path() {
        let temp = TestDir::new("report-config-store");
        let config_path = temp.path().join("config.toml");
        fs::write(&config_path, "[store]\npath = \"data/endlesstokens.db\"\n").unwrap();
        let db_path = temp.path().join("data/endlesstokens.db");
        fs::create_dir_all(db_path.parent().unwrap()).unwrap();
        let mut store = UsageStore::open(&db_path).unwrap();
        store.upsert_usage_record(&test_record()).unwrap();
        drop(store);

        let output = run([
            "report".to_owned(),
            "--config".to_owned(),
            config_path.to_string_lossy().into_owned(),
        ])
        .unwrap();

        assert!(output.contains(&format!("store path: {}", db_path.display())));
        assert!(output.contains("records: 1"));
    }

    #[test]
    fn report_does_not_create_missing_store() {
        let temp = TestDir::new("report-missing-store");
        let db_path = temp.path().join("missing.db");

        let error = run([
            "report".to_owned(),
            "--store".to_owned(),
            db_path.to_string_lossy().into_owned(),
        ])
        .unwrap_err();

        assert_eq!(error.exit_code, 1);
        assert!(error.message.contains("store does not exist"));
        assert!(!db_path.exists());
    }

    #[test]
    fn report_honors_disabled_store_config() {
        let temp = TestDir::new("report-disabled-store");
        let config_path = temp.path().join("config.toml");
        fs::write(&config_path, "[store]\nenabled = false\n").unwrap();

        let error = run([
            "report".to_owned(),
            "--config".to_owned(),
            config_path.to_string_lossy().into_owned(),
        ])
        .unwrap_err();

        assert_eq!(error.exit_code, 1);
        assert!(error.message.contains("store is disabled in config"));
    }
}
