// SPDX-License-Identifier: MIT

use eltk_core::{
    CostInfo, DedupIdentity, MeteredUsage, RecordQuality, ServerToolUsage, SourceKind,
    SourceProvenance, Timestamp, TokenUsage, UsageActor, UsageContext, UsageRecord,
    UsageRecordParts,
};
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process,
    time::{SystemTime, UNIX_EPOCH},
};

pub(crate) fn fixture_path(relative_path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(relative_path)
}

pub(crate) struct TestDir {
    path: PathBuf,
}

impl TestDir {
    pub(crate) fn new(name: &str) -> Self {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        let path = env::temp_dir().join(format!("eltk-{name}-{}-{unique}", process::id()));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub(crate) fn test_record() -> UsageRecord {
    test_record_at("2026-06-13T00:00:00Z")
}

pub(crate) fn test_record_at(observed_at: &str) -> UsageRecord {
    test_record_with_message_at("msg-test", "req-test", observed_at)
}

pub(crate) fn test_record_with_message_at(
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

pub(crate) fn test_record_with_model_at(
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

pub(crate) fn test_record_with_usage(tokens: TokenUsage) -> UsageRecord {
    test_record_with_usage_and_message(
        tokens,
        "msg-test",
        "req-test",
        "claude-sonnet-4-20250514",
        "2026-06-13T00:00:00Z",
    )
}

pub(crate) fn test_record_with_usage_and_message(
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
