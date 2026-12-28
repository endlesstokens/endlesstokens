// SPDX-License-Identifier: MIT

use eltk_collector::CollectorScanResult;
use eltk_core::{MeteredUsage, UsageRecord};
use serde_json::json;

pub(crate) fn scan_totals_json(totals: ScanTotals) -> serde_json::Value {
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

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct ScanTotals {
    pub(crate) total_tokens: u64,
    pub(crate) bucket_tokens: u64,
    pub(crate) input_tokens: u64,
    pub(crate) output_tokens: u64,
    pub(crate) cache_read_input_tokens: u64,
    pub(crate) cache_creation_input_tokens: u64,
    pub(crate) reasoning_output_tokens: u64,
    pub(crate) extra_total_tokens: u64,
    pub(crate) server_tool_requests: u64,
}

impl ScanTotals {
    pub(crate) fn from_records(records: &[UsageRecord]) -> Self {
        let mut totals = Self::default();

        for record in records {
            totals.saturating_add_usage(&record.usage);
        }

        totals
    }

    pub(crate) fn from_result(result: &CollectorScanResult) -> Self {
        Self::from_records(&result.records)
    }

    pub(crate) fn from_metered_usage(usage: &MeteredUsage) -> Self {
        let mut totals = Self::default();
        totals.saturating_add_usage(usage);
        totals
    }

    pub(crate) fn saturating_add(&self, other: &Self) -> Self {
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
    use crate::test_support::test_record_with_usage;
    use eltk_core::TokenUsage;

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
}
