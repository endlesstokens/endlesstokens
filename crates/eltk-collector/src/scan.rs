// SPDX-License-Identifier: MIT

use eltk_adapters::{CLAUDE_CODE_PARSER_VERSION, ClaudeCodeAdapter};
use std::{collections::BTreeMap, error::Error, fmt, path::PathBuf};

use eltk_core::{
    AdapterError, AdapterResult, AgentId, ScanConfig, ScanExcludedUsageStats, ScanSourceStats,
    SourceCursor, UsageAdapter, UsageRecord, UsageSource, price_record,
};
use eltk_store::{ExportedRecord, StoreError, StoreMutation, StoreResult, UsageStore};

use crate::dedup::merge_claude_records;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CollectorScanResult {
    pub sources: Vec<UsageSource>,
    pub records: Vec<UsageRecord>,
    pub source_errors: Vec<CollectSourceError>,
    pub cursors: BTreeMap<PathBuf, SourceCursor>,
    pub stats: CollectScanStats,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CollectorStoreResult {
    pub scan: CollectorScanResult,
    pub store: StoreMutation,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CollectSourceError {
    pub source: UsageSource,
    pub message: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct CollectScanStats {
    pub sources_discovered: u64,
    pub sources_scanned: u64,
    pub sources_resumed: u64,
    pub records_seen: u64,
    pub records_emitted: u64,
    pub records_after_merge: u64,
    pub warnings: u64,
    pub excluded_usage: ScanExcludedUsageStats,
}

impl CollectScanStats {
    fn add_source_stats(&mut self, source_stats: ScanSourceStats) {
        self.sources_scanned += 1;
        self.records_seen += source_stats.records_seen;
        self.records_emitted += source_stats.records_emitted;
        self.warnings += source_stats.warnings;
        self.excluded_usage
            .saturating_add_assign(&source_stats.excluded_usage);
    }
}

pub fn collect_claude_records(config: &ScanConfig) -> AdapterResult<CollectorScanResult> {
    let adapter = ClaudeCodeAdapter::new();
    collect_records_with_adapter(&adapter, config, merge_claude_records)
}

pub fn collect_claude_records_into_store(
    config: &ScanConfig,
    store: &mut UsageStore,
) -> CollectorResult<CollectorStoreResult> {
    let adapter = ClaudeCodeAdapter::new();
    let sources = adapter.discover(config)?;
    let mut cursors = BTreeMap::new();
    for source in &sources {
        if let Some(cursor) = store.source_cursor(&adapter.id(), &source.path)? {
            cursors.insert(source.path.clone(), cursor);
        }
    }
    let scan = collect_sources(&adapter, sources, &cursors, merge_claude_records);
    let store = store_collected_records(&scan, store)?;

    Ok(CollectorStoreResult { scan, store })
}

pub fn store_collected_records(
    result: &CollectorScanResult,
    store: &mut UsageStore,
) -> StoreResult<StoreMutation> {
    store.merge_usage_records(
        &AgentId::claude_code(),
        &result.records,
        &result.cursors,
        merge_claude_records,
    )
}

pub fn import_records_into_store(
    records: &[ExportedRecord],
    store: &mut UsageStore,
) -> StoreResult<StoreMutation> {
    store.import_usage_records(records, CLAUDE_CODE_PARSER_VERSION, merge_claude_records)
}

pub type CollectorResult<T> = Result<T, CollectorError>;

#[derive(Debug)]
pub enum CollectorError {
    Adapter(AdapterError),
    Store(StoreError),
}

impl fmt::Display for CollectorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Adapter(error) => write!(f, "adapter error: {error}"),
            Self::Store(error) => write!(f, "store error: {error}"),
        }
    }
}

impl Error for CollectorError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Adapter(error) => Some(error),
            Self::Store(error) => Some(error),
        }
    }
}

impl From<AdapterError> for CollectorError {
    fn from(error: AdapterError) -> Self {
        Self::Adapter(error)
    }
}

impl From<StoreError> for CollectorError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

fn collect_records_with_adapter<A, M>(
    adapter: &A,
    config: &ScanConfig,
    merge_records: M,
) -> AdapterResult<CollectorScanResult>
where
    A: UsageAdapter,
    M: FnOnce(Vec<UsageRecord>) -> Vec<UsageRecord>,
{
    let sources = adapter.discover(config)?;
    Ok(collect_sources(
        adapter,
        sources,
        &BTreeMap::new(),
        merge_records,
    ))
}

fn collect_sources<A, M>(
    adapter: &A,
    sources: Vec<UsageSource>,
    previous_cursors: &BTreeMap<PathBuf, SourceCursor>,
    merge_records: M,
) -> CollectorScanResult
where
    A: UsageAdapter,
    M: FnOnce(Vec<UsageRecord>) -> Vec<UsageRecord>,
{
    let mut stats = CollectScanStats {
        sources_discovered: sources.len() as u64,
        ..CollectScanStats::default()
    };
    let mut records = Vec::new();
    let mut source_errors = Vec::new();
    let mut cursors = BTreeMap::new();

    for source in &sources {
        let previous_cursor = previous_cursors.get(&source.path);
        match adapter.resume_source(source, previous_cursor, &mut records) {
            Ok(scan) => {
                stats.add_source_stats(scan.stats);
                stats.sources_resumed += u64::from(scan.resumed);
                if let Some(cursor) = scan.cursor {
                    cursors.insert(source.path.clone(), cursor);
                }
            }
            Err(error) => {
                stats.sources_scanned += 1;
                stats.warnings += 1;
                source_errors.push(CollectSourceError {
                    source: source.clone(),
                    message: error.to_string(),
                });
            }
        }
    }

    records = merge_records(records);
    records.iter_mut().for_each(price_record);
    stats.records_after_merge = records.len() as u64;

    CollectorScanResult {
        sources,
        records,
        source_errors,
        cursors,
        stats,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eltk_core::{
        AdapterError, CostInfo, PRICING_VERSION, SourceKind, UsageRecordSink, UsdNanos,
    };
    use eltk_store::{StoreMutation, UsageStore};
    use std::{
        fs,
        path::{Path, PathBuf},
        process,
        time::{SystemTime, UNIX_EPOCH},
    };

    #[test]
    fn stores_calculated_costs_for_merged_records() {
        let root = TestRoot::new("calculated-costs");
        root.write_jsonl(
            "projects/example/session.jsonl",
            [
                streamed_record("msg-1", "req-1", 10, 1),
                streamed_record("msg-1", "req-1", 25, 2),
            ]
            .join("\n"),
        );
        let mut store = UsageStore::open(root.path().join("usage.db")).unwrap();

        collect_claude_records_into_store(
            &ScanConfig {
                roots: vec![root.path().to_owned()],
            },
            &mut store,
        )
        .unwrap();

        let records = store.list_usage_records().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(
            records[0].cost,
            CostInfo::calculated(
                UsdNanos::new(25 * 3_000),
                "claude-sonnet-4-20250514",
                PRICING_VERSION,
                Some("2025-05-22".into()),
            )
        );
    }

    #[test]
    fn collects_and_merges_claude_records_from_configured_root() {
        let root = TestRoot::new("collects-and-merges");
        root.write_jsonl(
            "projects/example/session.jsonl",
            [
                streamed_record("msg-1", "req-1", 10, 1),
                streamed_record("msg-1", "req-1", 25, 2),
                streamed_record("msg-1", "req-1", 20, 3),
                sidechain_record("msg-1", "req-sidechain", 50, 4),
                streamed_record("msg-2", "req-2", 7, 5),
            ]
            .join("\n"),
        );

        let result = collect_claude_records(&ScanConfig {
            roots: vec![root.path().to_owned()],
        })
        .unwrap();

        assert_eq!(result.stats.sources_discovered, 1);
        assert_eq!(result.stats.sources_scanned, 1);
        assert_eq!(result.stats.records_seen, 5);
        assert_eq!(result.stats.records_emitted, 5);
        assert_eq!(result.stats.records_after_merge, 2);
        assert_eq!(result.records.len(), 2);
        assert_eq!(
            result
                .records
                .iter()
                .find(|record| record.context.message_id.as_deref() == Some("msg-1"))
                .unwrap()
                .usage
                .known_total_tokens(),
            25
        );
        assert!(result.records.iter().any(|record| {
            record.context.message_id.as_deref() == Some("msg-2")
                && record.usage.known_total_tokens() == 7
        }));
    }

    #[test]
    fn aggregates_scan_stats_across_sources() {
        let root = TestRoot::new("aggregates-stats");
        root.write_jsonl(
            "projects/example/a.jsonl",
            [
                streamed_record("msg-a", "req-a", 10, 1),
                user_record(),
                synthetic_record(2, 2),
            ]
            .join("\n"),
        );
        root.write_jsonl(
            "projects/example/b.jsonl",
            [
                streamed_record("msg-b", "req-b", 20, 1),
                api_error_record(3, 2),
            ]
            .join("\n"),
        );

        let result = collect_claude_records(&ScanConfig {
            roots: vec![root.path().to_owned()],
        })
        .unwrap();

        assert_eq!(result.stats.sources_discovered, 2);
        assert_eq!(result.stats.sources_scanned, 2);
        assert_eq!(result.stats.records_seen, 5);
        assert_eq!(result.stats.records_emitted, 2);
        assert_eq!(result.stats.records_after_merge, 2);
        assert_eq!(result.stats.excluded_usage.synthetic_records, 1);
        assert_eq!(
            result
                .stats
                .excluded_usage
                .synthetic_usage
                .tokens
                .input_tokens,
            2
        );
        assert_eq!(result.stats.excluded_usage.api_error_records, 1);
        assert_eq!(
            result
                .stats
                .excluded_usage
                .api_error_usage
                .tokens
                .input_tokens,
            3
        );
        assert_eq!(result.records.len(), 2);
    }

    #[test]
    fn stores_collected_claude_records() {
        let root = TestRoot::new("stores-collected");
        root.write_jsonl(
            "projects/example/session.jsonl",
            [
                streamed_record("msg-1", "req-1", 10, 1),
                streamed_record("msg-1", "req-1", 25, 2),
                streamed_record("msg-2", "req-2", 7, 3),
            ]
            .join("\n"),
        );
        let mut store = UsageStore::open_memory().unwrap();

        let result = collect_claude_records_into_store(
            &ScanConfig {
                roots: vec![root.path().to_owned()],
            },
            &mut store,
        )
        .unwrap();

        assert_eq!(result.scan.stats.records_seen, 3);
        assert_eq!(result.scan.stats.records_after_merge, 2);
        assert_eq!(
            result.store,
            StoreMutation {
                inserted: 2,
                updated: 0,
                removed: 0,
            }
        );
        assert_eq!(store.usage_record_count().unwrap(), 2);
        assert_eq!(store.list_usage_records().unwrap(), result.scan.records);
    }

    #[test]
    fn repeated_collect_into_store_reads_only_unfinished_lines() {
        let root = TestRoot::new("stores-updates");
        root.write_jsonl(
            "projects/example/session.jsonl",
            [
                streamed_record("msg-1", "req-1", 10, 1),
                streamed_record("msg-2", "req-2", 7, 2),
            ]
            .join("\n"),
        );
        let config = ScanConfig {
            roots: vec![root.path().to_owned()],
        };
        let mut store = UsageStore::open_memory().unwrap();

        let first = collect_claude_records_into_store(&config, &mut store).unwrap();
        let second = collect_claude_records_into_store(&config, &mut store).unwrap();

        assert_eq!(
            first.store,
            StoreMutation {
                inserted: 2,
                updated: 0,
                removed: 0,
            }
        );
        assert_eq!(
            second.store,
            StoreMutation {
                inserted: 0,
                updated: 0,
                removed: 0,
            }
        );
        assert_eq!(second.scan.stats.sources_resumed, 1);
        assert_eq!(second.scan.stats.records_seen, 1);
        assert_eq!(store.list_usage_records().unwrap(), first.scan.records);
    }

    #[test]
    fn appended_lines_merge_with_stored_records() {
        let root = TestRoot::new("cursor-append");
        let session = "projects/example/session.jsonl";
        let config = ScanConfig {
            roots: vec![root.path().to_owned()],
        };
        let mut store = UsageStore::open_memory().unwrap();
        root.write_jsonl(
            session,
            [
                streamed_record("msg-1", "req-1", 10, 1),
                streamed_record("msg-2", "req-2", 50, 2),
                String::new(),
            ]
            .join("\n"),
        );
        collect_claude_records_into_store(&config, &mut store).unwrap();

        root.append_jsonl(
            session,
            &[
                streamed_record("msg-1", "req-1", 25, 3),
                streamed_record("msg-2", "req-2", 5, 4),
                streamed_record("msg-3", "req-3", 7, 5),
                String::new(),
            ]
            .join("\n"),
        );
        let result = collect_claude_records_into_store(&config, &mut store).unwrap();

        assert_eq!(result.scan.stats.records_seen, 3);
        assert_eq!(
            result.store,
            StoreMutation {
                inserted: 1,
                updated: 1,
                removed: 0,
            }
        );
        assert_eq!(
            stored_totals(&store),
            [
                ("req-1".to_owned(), 25),
                ("req-2".to_owned(), 50),
                ("req-3".to_owned(), 7)
            ]
        );
    }

    #[test]
    fn replays_in_later_scans_are_not_counted_twice() {
        let root = TestRoot::new("cursor-replays");
        let config = ScanConfig {
            roots: vec![root.path().to_owned()],
        };
        let mut store = UsageStore::open_memory().unwrap();
        root.write_jsonl(
            "projects/example/first.jsonl",
            [
                streamed_record("msg-1", "req-parent-1", 10, 1),
                sidechain_record("msg-2", "req-side-2", 20, 2),
                String::new(),
            ]
            .join("\n"),
        );
        collect_claude_records_into_store(&config, &mut store).unwrap();

        root.write_jsonl(
            "projects/example/second.jsonl",
            [
                sidechain_record("msg-1", "req-side-1", 10, 3),
                streamed_record("msg-2", "req-parent-2", 20, 4),
                String::new(),
            ]
            .join("\n"),
        );
        let result = collect_claude_records_into_store(&config, &mut store).unwrap();

        assert_eq!(
            result.store,
            StoreMutation {
                inserted: 1,
                updated: 0,
                removed: 1,
            }
        );
        assert_eq!(
            stored_totals(&store),
            [
                ("req-parent-1".to_owned(), 10),
                ("req-parent-2".to_owned(), 20)
            ]
        );
    }

    #[test]
    fn records_outlive_their_deleted_source() {
        let root = TestRoot::new("cursor-deleted");
        let config = ScanConfig {
            roots: vec![root.path().to_owned()],
        };
        let mut store = UsageStore::open_memory().unwrap();
        root.write_jsonl(
            "projects/example/session.jsonl",
            streamed_record("msg-1", "req-1", 10, 1),
        );
        collect_claude_records_into_store(&config, &mut store).unwrap();
        fs::remove_file(root.path().join("projects/example/session.jsonl")).unwrap();

        let result = collect_claude_records_into_store(&config, &mut store).unwrap();

        assert_eq!(result.store, StoreMutation::default());
        assert_eq!(stored_totals(&store), [("req-1".to_owned(), 10)]);
    }

    #[test]
    fn stores_existing_scan_result() {
        let mut store = UsageStore::open_memory().unwrap();
        let result = CollectorScanResult {
            records: vec![test_record("msg-ok", "req-ok", 1)],
            stats: CollectScanStats {
                records_after_merge: 1,
                ..CollectScanStats::default()
            },
            ..CollectorScanResult::default()
        };

        let mutation = store_collected_records(&result, &mut store).unwrap();

        assert_eq!(
            mutation,
            StoreMutation {
                inserted: 1,
                updated: 0,
                removed: 0,
            }
        );
        assert_eq!(store.list_usage_records().unwrap(), result.records);
    }

    #[test]
    fn keeps_records_from_other_sources_when_one_source_fails() {
        let adapter = FakeAdapter {
            sources: vec![
                UsageSource::new(SourceKind::ClaudeCodeJsonl, "ok.jsonl"),
                UsageSource::new(SourceKind::ClaudeCodeJsonl, "bad.jsonl"),
            ],
        };

        let result =
            collect_records_with_adapter(&adapter, &ScanConfig::default(), |records| records)
                .unwrap();

        assert_eq!(result.records.len(), 1);
        assert_eq!(
            result.records[0].context.message_id.as_deref(),
            Some("msg-ok")
        );
        assert_eq!(result.stats.sources_discovered, 2);
        assert_eq!(result.stats.sources_scanned, 2);
        assert_eq!(result.stats.records_seen, 1);
        assert_eq!(result.stats.records_emitted, 1);
        assert_eq!(result.stats.records_after_merge, 1);
        assert_eq!(result.stats.warnings, 1);
        assert_eq!(result.source_errors.len(), 1);
        assert!(result.source_errors[0].source.path.ends_with("bad.jsonl"));
        assert_eq!(result.source_errors[0].message, "failed source");
        assert!(result.cursors.is_empty());
    }

    #[derive(Clone, Debug)]
    struct FakeAdapter {
        sources: Vec<UsageSource>,
    }

    impl UsageAdapter for FakeAdapter {
        fn id(&self) -> eltk_core::AgentId {
            eltk_core::AgentId::claude_code()
        }

        fn discover(&self, _config: &ScanConfig) -> AdapterResult<Vec<UsageSource>> {
            Ok(self.sources.clone())
        }

        fn scan_source(
            &self,
            source: &UsageSource,
            sink: &mut dyn UsageRecordSink,
        ) -> AdapterResult<ScanSourceStats> {
            if source.path.ends_with("bad.jsonl") {
                return Err(AdapterError::new("failed source"));
            }

            sink.push(test_record("msg-ok", "req-ok", 1));
            Ok(ScanSourceStats {
                records_seen: 1,
                records_emitted: 1,
                warnings: 0,
                ..ScanSourceStats::default()
            })
        }
    }

    struct TestRoot {
        path: PathBuf,
    }

    impl TestRoot {
        fn new(name: &str) -> Self {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or_default();
            let path = std::env::temp_dir()
                .join(format!("eltk-collector-{name}-{}-{unique}", process::id()));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }

        fn write_jsonl(&self, relative_path: &str, content: String) {
            let path = self.path.join(relative_path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }

        fn append_jsonl(&self, relative_path: &str, content: &str) {
            let path = self.path.join(relative_path);
            let mut existing = fs::read_to_string(&path).unwrap();
            existing.push_str(content);
            fs::write(path, existing).unwrap();
        }
    }

    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn stored_totals(store: &UsageStore) -> Vec<(String, u64)> {
        let mut totals = store
            .list_usage_records()
            .unwrap()
            .into_iter()
            .map(|record| {
                let tokens = record.usage.known_total_tokens();
                (record.context.request_id.unwrap(), tokens)
            })
            .collect::<Vec<_>>();
        totals.sort();
        totals
    }

    fn streamed_record(
        message_id: &str,
        request_id: &str,
        input_tokens: u64,
        minute: u64,
    ) -> String {
        format!(
            r#"{{"type":"assistant","timestamp":"2026-06-13T00:{minute:02}:00Z","sessionId":"session-main","cwd":"/workspace/example","requestId":"{request_id}","message":{{"id":"{message_id}","model":"claude-sonnet-4-20250514","usage":{{"input_tokens":{input_tokens},"output_tokens":0}}}}}}"#
        )
    }

    fn sidechain_record(
        message_id: &str,
        request_id: &str,
        input_tokens: u64,
        minute: u64,
    ) -> String {
        format!(
            r#"{{"type":"assistant","timestamp":"2026-06-13T00:{minute:02}:00Z","sessionId":"session-sidechain","cwd":"/workspace/example","requestId":"{request_id}","isSidechain":true,"message":{{"id":"{message_id}","model":"claude-sonnet-4-20250514","usage":{{"input_tokens":{input_tokens},"output_tokens":0}}}}}}"#
        )
    }

    fn user_record() -> String {
        r#"{"type":"user","timestamp":"2026-06-13T00:00:00Z","sessionId":"session-main","message":{"role":"user","content":"sanitized"}}"#.to_owned()
    }

    fn synthetic_record(input_tokens: u64, minute: u64) -> String {
        format!(
            r#"{{"type":"assistant","timestamp":"2026-06-13T00:{minute:02}:00Z","sessionId":"session-main","requestId":"req-synthetic","message":{{"id":"msg-synthetic","model":"<synthetic>","usage":{{"input_tokens":{input_tokens},"output_tokens":0}}}}}}"#
        )
    }

    fn api_error_record(input_tokens: u64, minute: u64) -> String {
        format!(
            r#"{{"timestamp":"2026-06-13T00:{minute:02}:00Z","sessionId":"session-main","isApiErrorMessage":true,"message":{{"content":[{{"text":"sanitized error"}}],"usage":{{"input_tokens":{input_tokens},"output_tokens":0}}}}}}"#
        )
    }

    fn test_record(message_id: &str, request_id: &str, input_tokens: u64) -> UsageRecord {
        use eltk_core::{
            CostInfo, DedupIdentity, MeteredUsage, RecordQuality, SourceProvenance, Timestamp,
            TokenUsage, UsageActor, UsageContext, UsageRecordParts,
        };

        UsageRecord::from_parts(UsageRecordParts {
            dedup: DedupIdentity::claude_message_request(message_id, request_id),
            observed_at: Timestamp::from("2026-06-13T00:00:00Z"),
            source: SourceProvenance::new(
                SourceKind::ClaudeCodeJsonl,
                "fake-source",
                "fake-parser",
                Timestamp::from("2026-06-13T00:00:01Z"),
            ),
            actor: UsageActor::claude_code("claude-test"),
            context: UsageContext {
                message_id: Some(message_id.to_owned()),
                request_id: Some(request_id.to_owned()),
                ..UsageContext::default()
            },
            usage: MeteredUsage {
                tokens: TokenUsage {
                    input_tokens,
                    ..TokenUsage::default()
                },
                ..MeteredUsage::default()
            },
            cost: CostInfo::unknown(),
            quality: RecordQuality::default(),
        })
    }
}
