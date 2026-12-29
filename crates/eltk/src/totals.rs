// SPDX-License-Identifier: MIT

use std::fmt;

use eltk_collector::CollectorScanResult;
use eltk_core::{MeteredUsage, UsageRecord, UsdNanos};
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

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct CostTotals {
    /// Sum over records with a known cost. `None` when there are records but
    /// none has a known cost, or when the sum overflows.
    known_nanos_usd: Option<i64>,
    pub(crate) unknown_records: u64,
}

impl CostTotals {
    pub(crate) fn from_records(records: &[UsageRecord]) -> Self {
        let known = records
            .iter()
            .filter_map(|record| record.cost.amount_nanos_usd)
            .map(UsdNanos::as_i64)
            .collect::<Vec<_>>();
        let known_nanos_usd = if known.is_empty() && !records.is_empty() {
            None
        } else {
            known.iter().copied().try_fold(0, i64::checked_add)
        };

        Self {
            known_nanos_usd,
            unknown_records: (records.len() - known.len()) as u64,
        }
    }

    pub(crate) fn amount_text(&self) -> String {
        let Some(nanos) = self.known_nanos_usd else {
            return "unknown".to_owned();
        };
        let usd = nanos as f64 / UsdNanos::NANOS_PER_USD as f64;
        let partial = if self.unknown_records > 0 {
            " (partial)"
        } else {
            ""
        };
        format!("${usd:.6}{partial}")
    }

    pub(crate) fn json(self) -> serde_json::Value {
        json!({
            "known_nanos_usd": self.known_nanos_usd,
            "unknown_records": self.unknown_records,
        })
    }
}

impl fmt::Display for CostTotals {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "total cost: {}\nrecords with unknown cost: {}",
            self.amount_text(),
            self.unknown_records
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{test_record, test_record_with_usage};
    use eltk_core::{CostInfo, TokenUsage};

    fn cost_totals(amounts: &[Option<i64>]) -> CostTotals {
        let records = amounts
            .iter()
            .map(|amount| {
                let mut record = test_record();
                if let Some(nanos) = amount {
                    record.cost = CostInfo::reported(UsdNanos::new(*nanos));
                }
                record
            })
            .collect::<Vec<_>>();
        CostTotals::from_records(&records)
    }

    #[test]
    fn cost_totals_mark_partial_and_unknown_sums() {
        assert_eq!(
            cost_totals(&[]).to_string(),
            "total cost: $0.000000\nrecords with unknown cost: 0"
        );
        assert_eq!(
            cost_totals(&[Some(1_250_000_000), Some(500_000)]).to_string(),
            "total cost: $1.250500\nrecords with unknown cost: 0"
        );
        assert_eq!(
            cost_totals(&[Some(1_250_000_000), None]).to_string(),
            "total cost: $1.250000 (partial)\nrecords with unknown cost: 1"
        );
        assert_eq!(
            cost_totals(&[None, None]).to_string(),
            "total cost: unknown\nrecords with unknown cost: 2"
        );
    }

    #[test]
    fn cost_total_overflow_is_unknown() {
        assert_eq!(
            cost_totals(&[Some(i64::MAX), Some(1)]).json(),
            json!({"known_nanos_usd": null, "unknown_records": 0})
        );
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
}
