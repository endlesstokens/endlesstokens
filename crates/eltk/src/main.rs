// SPDX-License-Identifier: MIT

use std::{
    env, fs,
    path::{Path, PathBuf},
    process,
};

use eltk_collector::{
    CollectorScanResult, collect_claude_records, collect_claude_records_into_store,
};
use eltk_core::{MeteredUsage, ScanConfig, UsageRecord};
use eltk_store::{StoreMutation, UsageStore};
use serde::Deserialize;
use serde_json::json;

fn main() {
    match run(env::args().skip(1)) {
        Ok(output) => println!("{output}"),
        Err(error) => {
            eprintln!("{}", error.message);
            process::exit(error.exit_code);
        }
    }
}

fn run(args: impl IntoIterator<Item = String>) -> Result<String, CliError> {
    match parse_command(args)? {
        Command::Help => Ok(help_text(env!("CARGO_PKG_VERSION"))),
        Command::Version => Ok(version_text(env!("CARGO_PKG_VERSION"))),
        Command::ReportHelp => Ok(report_help_text()),
        Command::Report(options) => run_report(options),
        Command::ScanHelp => Ok(scan_help_text()),
        Command::Scan(options) => run_scan(options),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Command {
    Help,
    Version,
    ReportHelp,
    Report(ReportOptions),
    ScanHelp,
    Scan(ScanOptions),
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct ReportOptions {
    output_format: OutputFormat,
    config_path: Option<PathBuf>,
    store_path: Option<PathBuf>,
    filters: ReportFilters,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct ScanOptions {
    roots: Vec<PathBuf>,
    include_excluded: bool,
    output_format: OutputFormat,
    config_path: Option<PathBuf>,
    store_path: Option<PathBuf>,
    no_store: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum OutputFormat {
    #[default]
    Text,
    Json,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
struct FileConfig {
    store: Option<FileStoreConfig>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
struct FileStoreConfig {
    enabled: Option<bool>,
    path: Option<PathBuf>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct LoadedConfig {
    config: FileConfig,
    path: Option<PathBuf>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum ResolvedStore {
    Enabled(PathBuf),
    Disabled,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum ScanStoreReport {
    Stored {
        path: PathBuf,
        mutation: StoreMutation,
    },
    Disabled,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct StoredUsageReport {
    path: PathBuf,
    filters: ReportFilters,
    record_count: usize,
    first_observed_at: Option<String>,
    last_observed_at: Option<String>,
    totals: ScanTotals,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct ReportFilters {
    from: Option<String>,
    to: Option<String>,
    model: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct CliError {
    message: String,
    exit_code: i32,
}

impl CliError {
    fn usage(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exit_code: 2,
        }
    }

    fn runtime(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exit_code: 1,
        }
    }
}

fn parse_command(args: impl IntoIterator<Item = String>) -> Result<Command, CliError> {
    let mut args = args.into_iter();

    let Some(arg) = args.next() else {
        return Ok(Command::Help);
    };

    match arg.as_str() {
        "--help" | "-h" => Ok(Command::Help),
        "--version" | "-V" | "version" => Ok(Command::Version),
        "report" => parse_report_args(args),
        "scan" => parse_scan_args(args),
        _ => Err(CliError::usage(format!(
            "unknown argument: {arg}\ntry 'eltk --help'"
        ))),
    }
}

fn parse_report_args(args: impl IntoIterator<Item = String>) -> Result<Command, CliError> {
    let mut output_format = OutputFormat::Text;
    let mut config_path = None;
    let mut store_path = None;
    let mut filters = ReportFilters::default();
    let mut args = args.into_iter();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => return Ok(Command::ReportHelp),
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
        output_format,
        config_path,
        store_path,
        filters,
    }))
}

fn parse_scan_args(args: impl IntoIterator<Item = String>) -> Result<Command, CliError> {
    let mut roots = Vec::new();
    let mut include_excluded = false;
    let mut output_format = OutputFormat::Text;
    let mut config_path = None;
    let mut store_path = None;
    let mut no_store = false;
    let mut args = args.into_iter();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => return Ok(Command::ScanHelp),
            "--include-excluded" => include_excluded = true,
            "--json" => output_format = OutputFormat::Json,
            "--no-store" => no_store = true,
            "--config" => {
                let Some(path) = args.next() else {
                    return Err(CliError::usage(
                        "missing path after --config\ntry 'eltk scan --help'",
                    ));
                };
                config_path = Some(PathBuf::from(path));
            }
            "--store" => {
                let Some(path) = args.next() else {
                    return Err(CliError::usage(
                        "missing path after --store\ntry 'eltk scan --help'",
                    ));
                };
                store_path = Some(PathBuf::from(path));
            }
            "--root" | "-r" => {
                let Some(root) = args.next() else {
                    return Err(CliError::usage(
                        "missing path after --root\ntry 'eltk scan --help'",
                    ));
                };
                roots.push(PathBuf::from(root));
            }
            _ => {
                if let Some(root) = arg.strip_prefix("--root=") {
                    roots.push(PathBuf::from(root));
                } else if let Some(path) = arg.strip_prefix("--config=") {
                    config_path = Some(PathBuf::from(path));
                } else if let Some(path) = arg.strip_prefix("--store=") {
                    store_path = Some(PathBuf::from(path));
                } else {
                    return Err(CliError::usage(format!(
                        "unknown scan argument: {arg}\ntry 'eltk scan --help'"
                    )));
                }
            }
        }
    }

    if no_store && store_path.is_some() {
        return Err(CliError::usage(
            "--store and --no-store cannot be used together\ntry 'eltk scan --help'",
        ));
    }

    Ok(Command::Scan(ScanOptions {
        roots,
        include_excluded,
        output_format,
        config_path,
        store_path,
        no_store,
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

fn run_scan(options: ScanOptions) -> Result<String, CliError> {
    let loaded_config = load_config(options.config_path.as_deref())?;
    let store = resolve_store(&options, &loaded_config)?;
    let config = ScanConfig {
        roots: options.roots,
    };

    let (result, store_report) = match store {
        ResolvedStore::Enabled(path) => {
            ensure_store_parent(&path)?;
            let mut store = UsageStore::open(&path)
                .map_err(|error| CliError::runtime(format!("failed to open store: {error}")))?;
            let result = collect_claude_records_into_store(&config, &mut store)
                .map_err(|error| CliError::runtime(format!("scan failed: {error}")))?;
            (
                result.scan,
                ScanStoreReport::Stored {
                    path,
                    mutation: result.store,
                },
            )
        }
        ResolvedStore::Disabled => {
            let result = collect_claude_records(&config)
                .map_err(|error| CliError::runtime(format!("scan failed: {error}")))?;
            (result, ScanStoreReport::Disabled)
        }
    };

    Ok(match options.output_format {
        OutputFormat::Text => format_scan_report(&result, options.include_excluded, &store_report),
        OutputFormat::Json => {
            format_scan_json_report(&result, options.include_excluded, &store_report)
        }
    })
}

fn run_report(options: ReportOptions) -> Result<String, CliError> {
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
    let records = filter_report_records(records, &options.filters);
    let report = StoredUsageReport::from_filtered_records(path, &records, options.filters);

    Ok(match options.output_format {
        OutputFormat::Text => format_report(&report),
        OutputFormat::Json => format_report_json(&report),
    })
}

fn version_text(version: &str) -> String {
    format!("{} {version}", eltk_core::CLI_NAME)
}

fn help_text(version: &str) -> String {
    format!(
        "{program} {version}\n\n{product} token usage tracker.\n\nUsage: {program} [OPTIONS] [COMMAND]\n\nCommands:\n  report        Report stored usage totals\n  scan          Scan Claude Code usage records\n  version       Print version\n\nOptions:\n  -V, --version Print version\n  -h, --help    Print help",
        program = eltk_core::CLI_NAME,
        product = eltk_core::PRODUCT_NAME
    )
}

fn report_help_text() -> String {
    format!(
        "{program} report\n\nReport stored usage totals.\n\nUsage: {program} report [OPTIONS]\n\nOptions:\n      --config <PATH>  Read configuration from a TOML file\n      --store <PATH>   Read usage records from this SQLite database\n      --from <VALUE>   Include records observed at or after this date/timestamp\n      --to <VALUE>     Include records observed at or before this date/timestamp\n      --model <MODEL>  Include records for this model only\n      --json           Print machine-readable JSON\n  -h, --help           Print help",
        program = eltk_core::CLI_NAME
    )
}

fn scan_help_text() -> String {
    format!(
        "{program} scan\n\nScan Claude Code usage records.\n\nUsage: {program} scan [OPTIONS]\n\nOptions:\n  -r, --root <PATH>    Scan a Claude config root or projects directory\n      --config <PATH>  Read configuration from a TOML file\n      --store <PATH>   Store scan records in this SQLite database\n      --no-store       Do not write scan records to SQLite\n      --include-excluded Include synthetic/API-error rows in displayed totals\n      --json           Print machine-readable JSON\n  -h, --help           Print help",
        program = eltk_core::CLI_NAME
    )
}

fn load_config(explicit_path: Option<&Path>) -> Result<LoadedConfig, CliError> {
    // The user's own config can point at their real usage history.
    if explicit_path.is_none() && cfg!(debug_assertions) {
        return Ok(LoadedConfig::default());
    }

    let Some(path) = explicit_path
        .map(Path::to_path_buf)
        .or_else(env_config_path)
        .or_else(default_config_path)
    else {
        return Ok(LoadedConfig::default());
    };

    if explicit_path.is_none() && env::var_os("ELTK_CONFIG").is_none() && !path.exists() {
        return Ok(LoadedConfig::default());
    }

    let content = fs::read_to_string(&path).map_err(|error| {
        CliError::runtime(format!("failed to read config {}: {error}", path.display()))
    })?;
    let config = toml::from_str(&content).map_err(|error| {
        CliError::runtime(format!(
            "failed to parse config {}: {error}",
            path.display()
        ))
    })?;

    Ok(LoadedConfig {
        config,
        path: Some(path),
    })
}

fn resolve_store(
    options: &ScanOptions,
    loaded_config: &LoadedConfig,
) -> Result<ResolvedStore, CliError> {
    if options.no_store {
        return Ok(ResolvedStore::Disabled);
    }

    resolve_store_path(options.store_path.as_deref(), loaded_config)
        .map(|path| path.map_or(ResolvedStore::Disabled, ResolvedStore::Enabled))
}

fn resolve_report_store_path(
    options: &ReportOptions,
    loaded_config: &LoadedConfig,
) -> Result<PathBuf, CliError> {
    resolve_store_path(options.store_path.as_deref(), loaded_config)?.ok_or_else(|| {
        CliError::runtime("store is disabled in config; set --store or enable [store]")
    })
}

fn resolve_store_path(
    explicit_path: Option<&Path>,
    loaded_config: &LoadedConfig,
) -> Result<Option<PathBuf>, CliError> {
    if let Some(path) = explicit_path {
        return Ok(Some(path.to_owned()));
    }

    let store_config = loaded_config.config.store.as_ref();
    if store_config.and_then(|store| store.enabled) == Some(false) {
        return Ok(None);
    }

    if let Some(path) = store_config.and_then(|store| store.path.as_ref()) {
        return Ok(Some(resolve_config_relative_path(
            path,
            loaded_config.path.as_deref(),
        )));
    }

    default_store_path().map(Some).ok_or_else(|| {
        CliError::runtime(
            "could not determine default store path; set --store, set [store].path, or use --no-store",
        )
    })
}

fn resolve_config_relative_path(path: &Path, config_path: Option<&Path>) -> PathBuf {
    if path.is_absolute() {
        return path.to_owned();
    }

    config_path
        .and_then(Path::parent)
        .map(|parent| parent.join(path))
        .unwrap_or_else(|| path.to_owned())
}

fn ensure_store_parent(path: &Path) -> Result<(), CliError> {
    let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    else {
        return Ok(());
    };

    fs::create_dir_all(parent).map_err(|error| {
        CliError::runtime(format!(
            "failed to create store directory {}: {error}",
            parent.display()
        ))
    })
}

fn env_config_path() -> Option<PathBuf> {
    env::var_os("ELTK_CONFIG").map(PathBuf::from)
}

fn default_config_path() -> Option<PathBuf> {
    config_home().map(|path| path.join("endlesstokens").join("config.toml"))
}

fn default_store_path() -> Option<PathBuf> {
    if cfg!(debug_assertions) {
        return Some(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/dev/endlesstokens.db"),
        );
    }

    data_home().map(|path| path.join("endlesstokens").join("endlesstokens.db"))
}

fn config_home() -> Option<PathBuf> {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
}

fn data_home() -> Option<PathBuf> {
    env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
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

fn format_scan_report(
    result: &CollectorScanResult,
    include_excluded: bool,
    store: &ScanStoreReport,
) -> String {
    let summary = ScanReportSummary::from_result(result, include_excluded);
    let mut output = format!(
        "Claude Code scan\n\
         sources discovered: {}\n\
         sources scanned: {}\n\
         records seen: {}\n\
         records emitted: {}\n\
         records after merge: {}\n\
         warnings: {}\n\
         total token scope: {}\n\
         total tokens: {}\n\
         bucket tokens: {}\n\
         input tokens: {}\n\
         output tokens: {}\n\
         cache read input tokens: {}\n\
         cache creation input tokens: {}\n\
         reasoning output tokens: {}\n\
         extra reported tokens: {}\n\
         server tool requests: {}\n\
         excluded records: {}\n\
         excluded total tokens: {}\n\
         excluded bucket tokens: {}\n\
         synthetic records: {}\n\
         synthetic total tokens: {}\n\
         api error records: {}\n\
         api error total tokens: {}\n\
         observed total tokens: {}\n\
         observed bucket tokens: {}\n\
         {}",
        result.stats.sources_discovered,
        result.stats.sources_scanned,
        result.stats.records_seen,
        result.stats.records_emitted,
        result.stats.records_after_merge,
        result.stats.warnings,
        summary.total_scope,
        summary.displayed.total_tokens,
        summary.displayed.bucket_tokens,
        summary.displayed.input_tokens,
        summary.displayed.output_tokens,
        summary.displayed.cache_read_input_tokens,
        summary.displayed.cache_creation_input_tokens,
        summary.displayed.reasoning_output_tokens,
        summary.displayed.extra_total_tokens,
        summary.displayed.server_tool_requests,
        result.stats.excluded_usage.records(),
        summary.excluded.total_tokens,
        summary.excluded.bucket_tokens,
        result.stats.excluded_usage.synthetic_records,
        summary.synthetic.total_tokens,
        result.stats.excluded_usage.api_error_records,
        summary.api_error.total_tokens,
        summary.observed.total_tokens,
        summary.observed.bucket_tokens,
        format_store_report(store)
    );

    if !result.source_errors.is_empty() {
        output.push_str("\nsource errors:");
        for error in &result.source_errors {
            output.push_str(&format!(
                "\n  {}: {}",
                error.source.path.display(),
                error.message
            ));
        }
    }

    output
}

fn format_scan_json_report(
    result: &CollectorScanResult,
    include_excluded: bool,
    store: &ScanStoreReport,
) -> String {
    let summary = ScanReportSummary::from_result(result, include_excluded);
    let source_errors = result
        .source_errors
        .iter()
        .map(|error| {
            json!({
                "source": error.source.path.to_string_lossy(),
                "message": error.message,
            })
        })
        .collect::<Vec<_>>();
    let report = json!({
        "format": "eltk_scan_v1",
        "agent": "claude_code",
        "include_excluded": include_excluded,
        "total_scope": summary.total_scope,
        "stats": {
            "sources_discovered": result.stats.sources_discovered,
            "sources_scanned": result.stats.sources_scanned,
            "records_seen": result.stats.records_seen,
            "records_emitted": result.stats.records_emitted,
            "records_after_merge": result.stats.records_after_merge,
            "warnings": result.stats.warnings,
            "excluded_records": result.stats.excluded_usage.records(),
            "synthetic_records": result.stats.excluded_usage.synthetic_records,
            "api_error_records": result.stats.excluded_usage.api_error_records,
        },
        "totals": {
            "displayed": scan_totals_json(summary.displayed),
            "included": scan_totals_json(summary.included),
            "excluded": scan_totals_json(summary.excluded),
            "synthetic": scan_totals_json(summary.synthetic),
            "api_error": scan_totals_json(summary.api_error),
            "observed": scan_totals_json(summary.observed),
        },
        "store": scan_store_json(store),
        "source_errors": source_errors,
    });

    serde_json::to_string_pretty(&report).expect("scan report json is serializable")
}

fn scan_totals_json(totals: ScanTotals) -> serde_json::Value {
    json!({
        "total_tokens": totals.total_tokens,
        "bucket_tokens": totals.bucket_tokens,
        "input_tokens": totals.input_tokens,
        "output_tokens": totals.output_tokens,
        "cache_read_input_tokens": totals.cache_read_input_tokens,
        "cache_creation_input_tokens": totals.cache_creation_input_tokens,
        "reasoning_output_tokens": totals.reasoning_output_tokens,
        "extra_reported_tokens": totals.extra_total_tokens,
        "server_tool_requests": totals.server_tool_requests,
    })
}

fn format_store_report(store: &ScanStoreReport) -> String {
    match store {
        ScanStoreReport::Stored { path, mutation } => format!(
            "store: enabled\n\
             store path: {}\n\
             store inserted records: {}\n\
             store updated records: {}",
            path.display(),
            mutation.inserted,
            mutation.updated
        ),
        ScanStoreReport::Disabled => "store: disabled".to_owned(),
    }
}

fn scan_store_json(store: &ScanStoreReport) -> serde_json::Value {
    match store {
        ScanStoreReport::Stored { path, mutation } => json!({
            "enabled": true,
            "path": path.to_string_lossy(),
            "inserted_records": mutation.inserted,
            "updated_records": mutation.updated,
        }),
        ScanStoreReport::Disabled => json!({
            "enabled": false,
        }),
    }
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
         server tool requests: {}",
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
        "store": {
            "path": report.path.to_string_lossy(),
        },
        "filters": {
            "from": report.filters.from.as_deref(),
            "to": report.filters.to.as_deref(),
            "model": report.filters.model.as_deref(),
        },
        "records": report.record_count,
        "first_observed_at": report.first_observed_at,
        "last_observed_at": report.last_observed_at,
        "totals": scan_totals_json(report.totals),
    });

    serde_json::to_string_pretty(&value).expect("report json is serializable")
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ScanReportSummary {
    included: ScanTotals,
    excluded: ScanTotals,
    synthetic: ScanTotals,
    api_error: ScanTotals,
    observed: ScanTotals,
    displayed: ScanTotals,
    total_scope: &'static str,
}

impl ScanReportSummary {
    fn from_result(result: &CollectorScanResult, include_excluded: bool) -> Self {
        let included = ScanTotals::from_result(result);
        let synthetic =
            ScanTotals::from_metered_usage(&result.stats.excluded_usage.synthetic_usage);
        let api_error =
            ScanTotals::from_metered_usage(&result.stats.excluded_usage.api_error_usage);
        let excluded = synthetic.saturating_add(&api_error);
        let observed = included.saturating_add(&excluded);
        let displayed = if include_excluded { observed } else { included };
        let total_scope = if include_excluded {
            "included + excluded rows"
        } else {
            "included records"
        };

        Self {
            included,
            excluded,
            synthetic,
            api_error,
            observed,
            displayed,
            total_scope,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct ScanTotals {
    total_tokens: u64,
    bucket_tokens: u64,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_input_tokens: u64,
    cache_creation_input_tokens: u64,
    reasoning_output_tokens: u64,
    extra_total_tokens: u64,
    server_tool_requests: u64,
}

impl ScanTotals {
    fn from_records(records: &[UsageRecord]) -> Self {
        let mut totals = Self::default();

        for record in records {
            totals.saturating_add_usage(&record.usage);
        }

        totals
    }

    fn from_result(result: &CollectorScanResult) -> Self {
        Self::from_records(&result.records)
    }

    fn from_metered_usage(usage: &MeteredUsage) -> Self {
        let mut totals = Self::default();
        totals.saturating_add_usage(usage);
        totals
    }

    fn saturating_add(&self, other: &Self) -> Self {
        Self {
            total_tokens: self.total_tokens.saturating_add(other.total_tokens),
            bucket_tokens: self.bucket_tokens.saturating_add(other.bucket_tokens),
            input_tokens: self.input_tokens.saturating_add(other.input_tokens),
            output_tokens: self.output_tokens.saturating_add(other.output_tokens),
            cache_read_input_tokens: self
                .cache_read_input_tokens
                .saturating_add(other.cache_read_input_tokens),
            cache_creation_input_tokens: self
                .cache_creation_input_tokens
                .saturating_add(other.cache_creation_input_tokens),
            reasoning_output_tokens: self
                .reasoning_output_tokens
                .saturating_add(other.reasoning_output_tokens),
            extra_total_tokens: self
                .extra_total_tokens
                .saturating_add(other.extra_total_tokens),
            server_tool_requests: self
                .server_tool_requests
                .saturating_add(other.server_tool_requests),
        }
    }

    fn saturating_add_usage(&mut self, usage: &MeteredUsage) {
        self.total_tokens = self.total_tokens.saturating_add(usage.known_total_tokens());
        self.bucket_tokens = self
            .bucket_tokens
            .saturating_add(usage.bucket_total_tokens());
        self.input_tokens = self.input_tokens.saturating_add(usage.tokens.input_tokens);
        self.output_tokens = self
            .output_tokens
            .saturating_add(usage.tokens.output_tokens);
        self.cache_read_input_tokens = self
            .cache_read_input_tokens
            .saturating_add(usage.tokens.cache_read_input_tokens);
        self.cache_creation_input_tokens = self
            .cache_creation_input_tokens
            .saturating_add(usage.tokens.cache_creation_input_tokens);
        self.reasoning_output_tokens = self
            .reasoning_output_tokens
            .saturating_add(usage.tokens.reasoning_output_tokens);
        self.extra_total_tokens = self
            .extra_total_tokens
            .saturating_add(usage.extra_total_tokens);
        self.server_tool_requests = self
            .server_tool_requests
            .saturating_add(usage.server_tools.total_requests());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eltk_collector::{CollectScanStats, CollectSourceError};
    use eltk_core::{
        CostInfo, DedupIdentity, MeteredUsage, RecordQuality, ScanExcludedUsageStats,
        ServerToolUsage, SourceKind, SourceProvenance, Timestamp, TokenUsage, UsageActor,
        UsageContext, UsageRecord, UsageRecordParts, UsageSource,
    };
    use std::{
        collections::BTreeMap,
        fs,
        path::Path,
        process,
        time::{SystemTime, UNIX_EPOCH},
    };

    #[test]
    fn formats_version_text() {
        assert_eq!(version_text("0.0.0"), "eltk 0.0.0");
    }

    #[test]
    fn help_lists_supported_flags() {
        let help = help_text("0.0.0");
        assert!(help.starts_with("eltk 0.0.0"));
        assert!(help.contains("report"));
        assert!(help.contains("scan"));
        assert!(help.contains("version"));
        assert!(help.contains("-V, --version"));
        assert!(help.contains("-h, --help"));
    }

    #[test]
    fn report_help_lists_store_options() {
        let help = report_help_text();

        assert!(help.contains("eltk report"));
        assert!(help.contains("--config <PATH>"));
        assert!(help.contains("--store <PATH>"));
        assert!(help.contains("--from <VALUE>"));
        assert!(help.contains("--to <VALUE>"));
        assert!(help.contains("--model <MODEL>"));
        assert!(help.contains("--json"));
    }

    #[test]
    fn scan_help_lists_root_option() {
        let help = scan_help_text();

        assert!(help.contains("eltk scan"));
        assert!(help.contains("-r, --root <PATH>"));
        assert!(help.contains("--config <PATH>"));
        assert!(help.contains("--store <PATH>"));
        assert!(help.contains("--no-store"));
        assert!(help.contains("--include-excluded"));
        assert!(help.contains("--json"));
    }

    #[test]
    fn parses_scan_roots() {
        let command = parse_command([
            "scan".to_owned(),
            "--root".to_owned(),
            "/tmp/claude-a".to_owned(),
            "-r".to_owned(),
            "/tmp/claude-b".to_owned(),
            "--root=/tmp/claude-c".to_owned(),
        ])
        .unwrap();

        assert_eq!(
            command,
            Command::Scan(ScanOptions {
                roots: vec![
                    PathBuf::from("/tmp/claude-a"),
                    PathBuf::from("/tmp/claude-b"),
                    PathBuf::from("/tmp/claude-c"),
                ],
                include_excluded: false,
                output_format: OutputFormat::Text,
                config_path: None,
                store_path: None,
                no_store: false,
            })
        );
    }

    #[test]
    fn parses_scan_include_excluded() {
        let command = parse_command(["scan".to_owned(), "--include-excluded".to_owned()]).unwrap();

        assert_eq!(
            command,
            Command::Scan(ScanOptions {
                roots: Vec::new(),
                include_excluded: true,
                output_format: OutputFormat::Text,
                config_path: None,
                store_path: None,
                no_store: false,
            })
        );
    }

    #[test]
    fn parses_scan_json_output() {
        let command = parse_command(["scan".to_owned(), "--json".to_owned()]).unwrap();

        assert_eq!(
            command,
            Command::Scan(ScanOptions {
                roots: Vec::new(),
                include_excluded: false,
                output_format: OutputFormat::Json,
                config_path: None,
                store_path: None,
                no_store: false,
            })
        );
    }

    #[test]
    fn parses_scan_storage_options() {
        let command = parse_command([
            "scan".to_owned(),
            "--config".to_owned(),
            "/tmp/eltk.toml".to_owned(),
            "--store=/tmp/usage.db".to_owned(),
            "--no-store".to_owned(),
        ])
        .unwrap_err();

        assert_eq!(command.exit_code, 2);
        assert!(command.message.contains("--store and --no-store"));

        let command = parse_command([
            "scan".to_owned(),
            "--config=/tmp/eltk.toml".to_owned(),
            "--store".to_owned(),
            "/tmp/usage.db".to_owned(),
        ])
        .unwrap();

        assert_eq!(
            command,
            Command::Scan(ScanOptions {
                roots: Vec::new(),
                include_excluded: false,
                output_format: OutputFormat::Text,
                config_path: Some(PathBuf::from("/tmp/eltk.toml")),
                store_path: Some(PathBuf::from("/tmp/usage.db")),
                no_store: false,
            })
        );

        let command = parse_command(["scan".to_owned(), "--no-store".to_owned()]).unwrap();

        assert_eq!(
            command,
            Command::Scan(ScanOptions {
                roots: Vec::new(),
                include_excluded: false,
                output_format: OutputFormat::Text,
                config_path: None,
                store_path: None,
                no_store: true,
            })
        );
    }

    #[test]
    fn rejects_scan_root_without_path() {
        let error = parse_command(["scan".to_owned(), "--root".to_owned()]).unwrap_err();

        assert_eq!(error.exit_code, 2);
        assert!(error.message.contains("missing path after --root"));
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
    fn formats_scan_report_with_totals_and_source_errors() {
        let result = CollectorScanResult {
            sources: vec![UsageSource::new(SourceKind::ClaudeCodeJsonl, "ok.jsonl")],
            records: vec![test_record()],
            source_errors: vec![CollectSourceError {
                source: UsageSource::new(SourceKind::ClaudeCodeJsonl, "bad.jsonl"),
                message: "permission denied".to_owned(),
            }],
            stats: CollectScanStats {
                sources_discovered: 2,
                sources_scanned: 2,
                records_seen: 4,
                records_emitted: 1,
                records_after_merge: 1,
                warnings: 1,
                excluded_usage: ScanExcludedUsageStats {
                    synthetic_records: 1,
                    synthetic_usage: MeteredUsage {
                        tokens: TokenUsage {
                            input_tokens: 2,
                            output_tokens: 3,
                            ..TokenUsage::default()
                        },
                        ..MeteredUsage::default()
                    },
                    api_error_records: 1,
                    api_error_usage: MeteredUsage {
                        tokens: TokenUsage {
                            input_tokens: 4,
                            output_tokens: 5,
                            ..TokenUsage::default()
                        },
                        ..MeteredUsage::default()
                    },
                },
            },
        };

        let report = format_scan_report(&result, false, &ScanStoreReport::Disabled);

        assert!(report.contains("sources discovered: 2"));
        assert!(report.contains("records after merge: 1"));
        assert!(report.contains("warnings: 1"));
        assert!(report.contains("total token scope: included records"));
        assert!(report.contains("total tokens: 25"));
        assert!(report.contains("bucket tokens: 22"));
        assert!(report.contains("input tokens: 10"));
        assert!(report.contains("output tokens: 5"));
        assert!(report.contains("cache read input tokens: 3"));
        assert!(report.contains("cache creation input tokens: 4"));
        assert!(report.contains("reasoning output tokens: 2"));
        assert!(report.contains("extra reported tokens: 1"));
        assert!(report.contains("server tool requests: 3"));
        assert!(report.contains("excluded records: 2"));
        assert!(report.contains("excluded total tokens: 14"));
        assert!(report.contains("excluded bucket tokens: 14"));
        assert!(report.contains("synthetic records: 1"));
        assert!(report.contains("synthetic total tokens: 5"));
        assert!(report.contains("api error records: 1"));
        assert!(report.contains("api error total tokens: 9"));
        assert!(report.contains("observed total tokens: 39"));
        assert!(report.contains("observed bucket tokens: 36"));
        assert!(report.contains("store: disabled"));
        assert!(report.contains("source errors:\n  bad.jsonl: permission denied"));
    }

    #[test]
    fn format_scan_report_can_include_excluded_usage_in_displayed_totals() {
        let result = CollectorScanResult {
            records: vec![test_record()],
            stats: CollectScanStats {
                excluded_usage: ScanExcludedUsageStats {
                    api_error_records: 1,
                    api_error_usage: MeteredUsage {
                        tokens: TokenUsage {
                            input_tokens: 4,
                            output_tokens: 5,
                            ..TokenUsage::default()
                        },
                        ..MeteredUsage::default()
                    },
                    ..ScanExcludedUsageStats::default()
                },
                ..CollectScanStats::default()
            },
            ..CollectorScanResult::default()
        };

        let report = format_scan_report(&result, true, &ScanStoreReport::Disabled);

        assert!(report.contains("total token scope: included + excluded rows"));
        assert!(report.contains("total tokens: 34"));
        assert!(report.contains("bucket tokens: 31"));
        assert!(report.contains("input tokens: 14"));
        assert!(report.contains("output tokens: 10"));
    }

    #[test]
    fn formats_scan_json_report() {
        let result = CollectorScanResult {
            sources: vec![UsageSource::new(SourceKind::ClaudeCodeJsonl, "ok.jsonl")],
            records: vec![test_record()],
            source_errors: vec![CollectSourceError {
                source: UsageSource::new(SourceKind::ClaudeCodeJsonl, "bad.jsonl"),
                message: "permission denied".to_owned(),
            }],
            stats: CollectScanStats {
                sources_discovered: 2,
                sources_scanned: 2,
                records_seen: 4,
                records_emitted: 1,
                records_after_merge: 1,
                warnings: 1,
                excluded_usage: ScanExcludedUsageStats {
                    synthetic_records: 1,
                    synthetic_usage: MeteredUsage {
                        tokens: TokenUsage {
                            input_tokens: 2,
                            output_tokens: 3,
                            ..TokenUsage::default()
                        },
                        ..MeteredUsage::default()
                    },
                    api_error_records: 1,
                    api_error_usage: MeteredUsage {
                        tokens: TokenUsage {
                            input_tokens: 4,
                            output_tokens: 5,
                            ..TokenUsage::default()
                        },
                        ..MeteredUsage::default()
                    },
                },
            },
        };

        let report = format_scan_json_report(&result, false, &ScanStoreReport::Disabled);
        let value: serde_json::Value = serde_json::from_str(&report).unwrap();

        assert_eq!(value["format"], "eltk_scan_v1");
        assert_eq!(value["agent"], "claude_code");
        assert_eq!(value["include_excluded"], false);
        assert_eq!(value["total_scope"], "included records");
        assert_eq!(value["stats"]["records_after_merge"], 1);
        assert_eq!(value["stats"]["excluded_records"], 2);
        assert_eq!(value["totals"]["displayed"]["total_tokens"], 25);
        assert_eq!(value["totals"]["displayed"]["bucket_tokens"], 22);
        assert_eq!(value["totals"]["observed"]["total_tokens"], 39);
        assert_eq!(value["totals"]["observed"]["bucket_tokens"], 36);
        assert_eq!(value["totals"]["synthetic"]["total_tokens"], 5);
        assert_eq!(value["totals"]["api_error"]["total_tokens"], 9);
        assert_eq!(value["store"]["enabled"], false);
        assert_eq!(value["source_errors"][0]["source"], "bad.jsonl");
        assert_eq!(value["source_errors"][0]["message"], "permission denied");
    }

    #[test]
    fn formats_scan_json_report_with_enabled_store() {
        let store = ScanStoreReport::Stored {
            path: PathBuf::from("/tmp/usage.db"),
            mutation: StoreMutation {
                inserted: 2,
                updated: 1,
            },
        };

        let report = format_scan_json_report(&CollectorScanResult::default(), false, &store);
        let value: serde_json::Value = serde_json::from_str(&report).unwrap();

        assert_eq!(value["store"]["enabled"], true);
        assert_eq!(value["store"]["path"], "/tmp/usage.db");
        assert_eq!(value["store"]["inserted_records"], 2);
        assert_eq!(value["store"]["updated_records"], 1);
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
    fn scan_json_matches_default_golden_fixture() {
        let output = run_scan_json_fixture(false);
        let expected = read_json_fixture("scan-json/expected-default.json");

        assert_eq!(output, expected);
    }

    #[test]
    fn scan_json_matches_include_excluded_golden_fixture() {
        let output = run_scan_json_fixture(true);
        let expected = read_json_fixture("scan-json/expected-include-excluded.json");

        assert_eq!(output, expected);
    }

    #[cfg(unix)]
    #[test]
    fn formats_scan_json_report_with_non_utf8_source_error_path() {
        use std::{ffi::OsString, os::unix::ffi::OsStringExt};

        let path = PathBuf::from(OsString::from_vec(b"bad-\xFF.jsonl".to_vec()));
        let result = CollectorScanResult {
            source_errors: vec![CollectSourceError {
                source: UsageSource::new(SourceKind::ClaudeCodeJsonl, path),
                message: "permission denied".to_owned(),
            }],
            ..CollectorScanResult::default()
        };

        let report = format_scan_json_report(&result, false, &ScanStoreReport::Disabled);
        let value: serde_json::Value = serde_json::from_str(&report).unwrap();

        assert_eq!(value["source_errors"][0]["source"], "bad-\u{FFFD}.jsonl");
        assert_eq!(value["source_errors"][0]["message"], "permission denied");
    }

    #[test]
    fn scan_store_option_persists_records() {
        let temp = TestDir::new("scan-store-option");
        let db_path = temp.path().join("usage.db");
        let output = run([
            "scan".to_owned(),
            "--root".to_owned(),
            fixture_path("scan-json/claude")
                .to_string_lossy()
                .into_owned(),
            "--store".to_owned(),
            db_path.to_string_lossy().into_owned(),
        ])
        .unwrap();

        assert!(output.contains("store: enabled"));
        assert!(output.contains(&format!("store path: {}", db_path.display())));
        assert!(output.contains("store inserted records: 2"));
        assert!(output.contains("store updated records: 0"));
        assert!(db_path.exists());
    }

    #[test]
    fn scan_config_path_enables_relative_store_path_by_default() {
        let temp = TestDir::new("scan-config-store");
        let config_path = temp.path().join("config.toml");
        fs::write(&config_path, "[store]\npath = \"data/endlesstokens.db\"\n").unwrap();
        let db_path = temp.path().join("data/endlesstokens.db");

        let output = run([
            "scan".to_owned(),
            "--root".to_owned(),
            fixture_path("scan-json/claude")
                .to_string_lossy()
                .into_owned(),
            "--config".to_owned(),
            config_path.to_string_lossy().into_owned(),
        ])
        .unwrap();

        assert!(output.contains("store: enabled"));
        assert!(output.contains(&format!("store path: {}", db_path.display())));
        assert!(db_path.exists());
    }

    #[test]
    fn scan_config_can_disable_storage() {
        let temp = TestDir::new("scan-config-no-store");
        let config_path = temp.path().join("config.toml");
        let db_path = temp.path().join("usage.db");
        fs::write(
            &config_path,
            "[store]\nenabled = false\npath = \"usage.db\"\n",
        )
        .unwrap();

        let output = run([
            "scan".to_owned(),
            "--root".to_owned(),
            fixture_path("scan-json/claude")
                .to_string_lossy()
                .into_owned(),
            "--config".to_owned(),
            config_path.to_string_lossy().into_owned(),
        ])
        .unwrap();

        assert!(output.contains("store: disabled"));
        assert!(!db_path.exists());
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

    #[test]
    fn scan_totals_saturate_on_overflow() {
        let result = CollectorScanResult {
            records: vec![
                test_record_with_usage(TokenUsage {
                    input_tokens: u64::MAX,
                    output_tokens: 1,
                    ..TokenUsage::default()
                }),
                test_record_with_usage(TokenUsage {
                    input_tokens: 1,
                    output_tokens: 1,
                    ..TokenUsage::default()
                }),
            ],
            ..CollectorScanResult::default()
        };

        let totals = ScanTotals::from_result(&result);

        assert_eq!(totals.total_tokens, u64::MAX);
        assert_eq!(totals.input_tokens, u64::MAX);
        assert_eq!(totals.output_tokens, 2);
    }

    fn run_scan_json_fixture(include_excluded: bool) -> serde_json::Value {
        let root = fixture_path("scan-json/claude");
        let mut args = vec![
            "scan".to_owned(),
            "--root".to_owned(),
            root.to_string_lossy().into_owned(),
            "--json".to_owned(),
            "--no-store".to_owned(),
        ];
        if include_excluded {
            args.push("--include-excluded".to_owned());
        }

        let output = run(args).unwrap();
        serde_json::from_str(&output).unwrap()
    }

    fn read_json_fixture(relative_path: &str) -> serde_json::Value {
        let path = fixture_path(relative_path);
        let content = std::fs::read_to_string(path).unwrap();
        serde_json::from_str(&content).unwrap()
    }

    fn fixture_path(relative_path: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join(relative_path)
    }

    struct TestDir {
        path: PathBuf,
    }

    impl TestDir {
        fn new(name: &str) -> Self {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or_default();
            let path = env::temp_dir().join(format!("eltk-{name}-{}-{unique}", process::id()));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn test_record() -> UsageRecord {
        test_record_at("2026-06-13T00:00:00Z")
    }

    fn test_record_at(observed_at: &str) -> UsageRecord {
        test_record_with_message_at("msg-test", "req-test", observed_at)
    }

    fn test_record_with_message_at(
        message_id: &str,
        request_id: &str,
        observed_at: &str,
    ) -> UsageRecord {
        test_record_with_model_at(
            message_id,
            request_id,
            "claude-sonnet-4-20250514",
            observed_at,
        )
    }

    fn test_record_with_model_at(
        message_id: &str,
        request_id: &str,
        model: &str,
        observed_at: &str,
    ) -> UsageRecord {
        test_record_with_usage_and_message(
            TokenUsage {
                input_tokens: 10,
                output_tokens: 5,
                cache_read_input_tokens: 3,
                cache_creation_input_tokens: 4,
                reasoning_output_tokens: 2,
                ..TokenUsage::default()
            },
            message_id,
            request_id,
            model,
            observed_at,
        )
    }

    fn test_record_with_usage(tokens: TokenUsage) -> UsageRecord {
        test_record_with_usage_and_message(
            tokens,
            "msg-test",
            "req-test",
            "claude-sonnet-4-20250514",
            "2026-06-13T00:00:00Z",
        )
    }

    fn test_record_with_usage_and_message(
        tokens: TokenUsage,
        message_id: &str,
        request_id: &str,
        model: &str,
        observed_at: &str,
    ) -> UsageRecord {
        let mut other_tools = BTreeMap::new();
        other_tools.insert("mcp_tool_requests".to_owned(), 2);

        UsageRecord::from_parts(UsageRecordParts {
            dedup: DedupIdentity::claude_message_request(message_id, request_id),
            observed_at: Timestamp::from(observed_at),
            source: SourceProvenance::new(
                SourceKind::ClaudeCodeJsonl,
                "source-path-hash",
                "claude-jsonl-v1",
                Timestamp::from("2026-06-13T00:00:01Z"),
            ),
            actor: UsageActor::claude_code(model),
            context: UsageContext {
                message_id: Some(message_id.to_owned()),
                request_id: Some(request_id.to_owned()),
                ..UsageContext::default()
            },
            usage: MeteredUsage {
                tokens,
                server_tools: ServerToolUsage {
                    web_search_requests: 1,
                    other: other_tools,
                },
                extra_total_tokens: 1,
                ..MeteredUsage::default()
            },
            cost: CostInfo::unknown(),
            quality: RecordQuality::default(),
        })
    }
}
