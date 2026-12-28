// SPDX-License-Identifier: MIT

use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::PathBuf,
};

use eltk_adapters::ClaudeCodeAdapter;
use eltk_core::{
    CostSource, DedupScope, IdentityConfidence, ModelVariant, RecordWarning, ScanConfig,
    SourceCursor, SourceKind, SourceScan, StableUsageKey, UsageAdapter, UsageRecord, UsageSource,
};

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("claude-code")
}

fn fixture_path(name: &str) -> PathBuf {
    fixture_dir().join(name)
}

#[test]
fn discovers_jsonl_sources_from_configured_roots() {
    let adapter = ClaudeCodeAdapter::new();
    let config = ScanConfig {
        roots: vec![fixture_dir()],
    };

    let sources = adapter.discover(&config).unwrap();

    assert_eq!(sources.len(), 2);
    assert!(
        sources
            .iter()
            .all(|source| source.kind == SourceKind::ClaudeCodeJsonl)
    );
    assert!(
        sources
            .iter()
            .any(|source| source.path.ends_with("role-only-records.jsonl"))
    );
    assert!(
        sources
            .iter()
            .any(|source| source.path.ends_with("usage-records.jsonl"))
    );
}

#[test]
fn scans_sanitized_claude_usage_records() {
    let adapter = ClaudeCodeAdapter::new();
    let source = UsageSource::new(
        SourceKind::ClaudeCodeJsonl,
        fixture_path("usage-records.jsonl"),
    );
    let mut records = Vec::new();

    let stats = adapter.scan_source(&source, &mut records).unwrap();

    assert_eq!(stats.records_seen, 5);
    assert_eq!(stats.records_emitted, 2);
    assert_eq!(stats.warnings, 2);
    assert_eq!(stats.excluded_usage.synthetic_records, 1);
    assert_eq!(stats.excluded_usage.synthetic_usage.tokens.input_tokens, 1);
    assert_eq!(stats.excluded_usage.synthetic_usage.tokens.output_tokens, 1);
    assert_eq!(stats.excluded_usage.api_error_records, 1);
    assert_eq!(stats.excluded_usage.api_error_usage.tokens.input_tokens, 1);
    assert_eq!(stats.excluded_usage.api_error_usage.tokens.output_tokens, 1);

    let record = &records[0];
    assert_eq!(record.dedup.scope, DedupScope::Global);
    assert_eq!(record.context.session_id.as_deref(), Some("session-main"));
    assert_eq!(record.context.message_id.as_deref(), Some("msg-main-1"));
    assert_eq!(record.context.request_id.as_deref(), Some("req-main-1"));
    assert_eq!(record.context.cwd.as_deref(), Some("/workspace/example"));
    assert_eq!(record.context.git_branch.as_deref(), Some("main"));
    assert_eq!(record.context.version.as_deref(), Some("1.2.3"));
    assert!(!record.context.is_sidechain);
    assert_eq!(record.actor.agent.as_str(), "claude_code");
    assert_eq!(
        record.actor.provider.as_ref().unwrap().as_str(),
        "anthropic"
    );
    assert_eq!(
        record.actor.model_raw.as_deref(),
        Some("claude-sonnet-4-20250514")
    );
    assert_eq!(record.usage.tokens.input_tokens, 100);
    assert_eq!(record.usage.tokens.output_tokens, 25);
    assert_eq!(record.usage.tokens.cache_read_input_tokens, 40);
    assert_eq!(record.usage.tokens.cache_creation_input_tokens, 12);
    assert_eq!(
        record.usage.tokens.cache_creation_ephemeral_5m_input_tokens,
        5
    );
    assert_eq!(
        record.usage.tokens.cache_creation_ephemeral_1h_input_tokens,
        7
    );
    assert_eq!(record.usage.tokens.reasoning_output_tokens, 3);
    assert_eq!(record.usage.reported_total_tokens, Some(200));
    assert_eq!(record.usage.extra_total_tokens, 20);
    assert_eq!(record.usage.server_tools.web_search_requests, 2);
    assert_eq!(
        record.usage.server_tools.other.get("mcp_tool_requests"),
        Some(&3)
    );
    assert_eq!(record.usage.server_tools.total_requests(), 5);
    assert_eq!(record.cost.source, CostSource::Reported);
    assert_eq!(record.cost.amount_nanos_usd.unwrap().as_i64(), 12_345_000);
    assert!(
        record
            .quality
            .warnings
            .contains(&RecordWarning::SourceTotalMismatch {
                reported: 200,
                computed: 180,
            })
    );
}

#[test]
fn keeps_message_only_records_with_weak_identity() {
    let adapter = ClaudeCodeAdapter::new();
    let source = UsageSource::new(
        SourceKind::ClaudeCodeJsonl,
        fixture_path("usage-records.jsonl"),
    );
    let mut records = Vec::new();

    adapter.scan_source(&source, &mut records).unwrap();

    let record = &records[1];
    assert_eq!(record.quality.identity_confidence, IdentityConfidence::Weak);
    assert!(
        record
            .quality
            .warnings
            .contains(&RecordWarning::MissingRequestId)
    );
    assert!(matches!(
        record.dedup.stable_key,
        StableUsageKey::ClaudeMessageOnly { .. }
    ));
}

#[test]
fn accepts_role_only_assistant_usage_records() {
    let adapter = ClaudeCodeAdapter::new();
    let source = UsageSource::new(
        SourceKind::ClaudeCodeJsonl,
        fixture_path("role-only-records.jsonl"),
    );
    let mut records = Vec::new();

    let stats = adapter.scan_source(&source, &mut records).unwrap();

    assert_eq!(stats.records_seen, 4);
    assert_eq!(stats.records_emitted, 1);
    assert_eq!(stats.warnings, 0);
    assert_eq!(stats.excluded_usage.api_error_records, 1);
    assert_eq!(stats.excluded_usage.api_error_usage.tokens.input_tokens, 2);
    assert_eq!(stats.excluded_usage.api_error_usage.tokens.output_tokens, 3);

    let record = &records[0];
    assert_eq!(
        record.context.session_id.as_deref(),
        Some("session-role-only")
    );
    assert_eq!(
        record.context.message_id.as_deref(),
        Some("msg-role-only-1")
    );
    assert_eq!(
        record.context.request_id.as_deref(),
        Some("req-role-only-1")
    );
    assert_eq!(record.usage.tokens.input_tokens, 100);
    assert_eq!(record.usage.tokens.output_tokens, 50);
    assert_eq!(record.usage.tokens.cache_creation_input_tokens, 25);
    assert_eq!(record.usage.tokens.cache_read_input_tokens, 10);
}

#[test]
fn request_options_that_change_price_set_the_model_variant() {
    let adapter = ClaudeCodeAdapter::new();
    let source = UsageSource::new(SourceKind::ClaudeCodeJsonl, "inline.jsonl");
    let variant = |options: &str| {
        let line = format!(
            r#"{{"type":"assistant","requestId":"req","message":{{"id":"msg","model":"claude-opus-5-5","usage":{{"input_tokens":1{options}}}}}}}"#
        );
        adapter
            .parse_jsonl_line(&line, &source, 1, 0, line.len() as u64, "now".into())
            .unwrap()
            .unwrap()
            .actor
            .model_variant
    };

    assert_eq!(variant(""), None);
    assert_eq!(
        variant(r#","speed":"standard","service_tier":"standard","inference_geo":"global""#),
        Some(ModelVariant::Standard)
    );
    assert_eq!(variant(r#","speed":"fast""#), Some(ModelVariant::Fast));
    assert_eq!(
        variant(r#","speed":"standard","service_tier":"priority""#),
        Some(ModelVariant::Priority)
    );
    assert_eq!(
        variant(r#","speed":"standard","service_tier":"batch""#),
        Some(ModelVariant::Unknown("batch".to_owned()))
    );
    assert_eq!(
        variant(r#","speed":"fast","inference_geo":"us""#),
        Some(ModelVariant::Unknown("inference_geo:us".to_owned()))
    );
}

struct Transcript(UsageSource);

impl Transcript {
    fn new(name: &str, content: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("eltk-cursor-{name}-{}.jsonl", std::process::id()));
        fs::write(&path, content).unwrap();
        Self(UsageSource::new(SourceKind::ClaudeCodeJsonl, path))
    }

    fn append(&self, content: &str) {
        OpenOptions::new()
            .append(true)
            .open(&self.0.path)
            .unwrap()
            .write_all(content.as_bytes())
            .unwrap();
    }

    fn scan(&self, cursor: Option<&SourceCursor>) -> (SourceScan, Vec<UsageRecord>) {
        let mut records = Vec::new();
        let scan = ClaudeCodeAdapter::new()
            .resume_source(&self.0, cursor, &mut records)
            .unwrap();
        (scan, records)
    }

    fn assert_read_in_full(&self, cursor: &SourceCursor, lines: u64) {
        let (scan, _) = self.scan(Some(cursor));
        assert!(!scan.resumed);
        assert_eq!(scan.stats.records_seen, lines);
    }
}

impl Drop for Transcript {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0.path);
    }
}

fn message_only_line(input_tokens: u64) -> String {
    format!(
        r#"{{"type":"assistant","timestamp":"2026-06-13T00:00:00Z","message":{{"model":"claude-test","usage":{{"input_tokens":{input_tokens},"output_tokens":0}}}}}}"#
    )
}

#[test]
fn resumes_after_the_last_complete_line() {
    let first = message_only_line(1);
    let second = message_only_line(2);
    let transcript = Transcript::new("append", &format!("{first}\n"));
    let (initial, _) = transcript.scan(None);
    let cursor = initial.cursor.unwrap();
    assert!(!initial.resumed);
    assert_eq!(cursor.byte_offset, first.len() as u64 + 1);
    assert_eq!(cursor.line_number, 1);

    transcript.append(&format!("{second}\n"));
    let (resumed, new_records) = transcript.scan(Some(&cursor));
    let (full, all_records) = transcript.scan(None);

    assert!(resumed.resumed);
    assert_eq!(resumed.stats.records_seen, 1);
    assert_eq!(resumed.cursor, full.cursor);
    assert_eq!(new_records.len(), 1);
    assert_eq!(new_records[0].id, all_records[1].id);
    assert_eq!(new_records[0].source.line_number, Some(2));
    assert_eq!(new_records[0].source.byte_offset, Some(cursor.byte_offset));
}

#[test]
fn reads_an_unfinished_last_line_again() {
    let (first, second) = (message_only_line(1), message_only_line(2));
    let (start, rest) = second.split_at(40);
    let transcript = Transcript::new("unfinished", &format!("{first}\n{start}"));
    let (partial, records) = transcript.scan(None);
    assert_eq!(partial.stats.records_seen, 2);
    assert_eq!(records.len(), 1);

    transcript.append(rest);
    let (unterminated, records) = transcript.scan(partial.cursor.as_ref());
    assert_eq!(unterminated.cursor, partial.cursor);
    assert_eq!(records.len(), 1);

    transcript.append("\n");
    let (finished, reread) = transcript.scan(unterminated.cursor.as_ref());
    assert_eq!(reread[0].id, records[0].id);
    assert_eq!(finished.cursor.unwrap().line_number, 2);
}

#[test]
fn reads_changed_sources_in_full() {
    let content = format!("{}\n{}\n", message_only_line(1), message_only_line(2));
    let transcript = Transcript::new("changed", &content);
    let cursor = transcript.scan(None).0.cursor.unwrap();

    let other_parser = SourceCursor {
        parser_version: "older".to_owned(),
        ..cursor.clone()
    };
    transcript.assert_read_in_full(&other_parser, 2);

    let rewritten = content.replace(":2,", ":3,");
    assert_eq!(rewritten.len(), content.len());
    fs::write(&transcript.0.path, rewritten).unwrap();
    transcript.assert_read_in_full(&cursor, 2);

    fs::write(&transcript.0.path, format!("{}\n", message_only_line(1))).unwrap();
    transcript.assert_read_in_full(&cursor, 1);
}

#[cfg(unix)]
#[test]
fn reads_a_replaced_file_in_full() {
    let content = format!("{}\n", message_only_line(1));
    let transcript = Transcript::new("replaced", &content);
    let cursor = transcript.scan(None).0.cursor.unwrap();

    let replacement = Transcript::new("replacement", &content);
    fs::rename(&replacement.0.path, &transcript.0.path).unwrap();

    transcript.assert_read_in_full(&cursor, 1);
}
