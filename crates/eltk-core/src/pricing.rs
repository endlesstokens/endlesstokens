// SPDX-License-Identifier: MIT

//! Offline price table and cost calculation.
//!
//! Prices are Anthropic's published first-party API list prices, retrieved
//! 2026-12-28 from <https://platform.claude.com/docs/en/about-claude/pricing>
//! and <https://platform.claude.com/docs/en/release-notes/overview>. Prices no
//! longer on those pages come from Internet Archive copies of the same pages.
//! Current prices were cross-checked against LiteLLM's
//! `model_prices_and_context_window.json`.
//!
//! When editing the table, add a dated row for a price change instead of
//! replacing the old row, and update `PRICING_VERSION`.

use crate::{
    context::ModelVariant,
    cost::{CostInfo, CostSource, UsdNanos},
    quality::{CostConfidence, TimestampConfidence},
    record::UsageRecord,
    time::CalendarDate,
    usage::MeteredUsage,
};

pub const PRICING_VERSION: &str = "2026-12-28";

const WEB_SEARCH_NANOS_PER_REQUEST: u64 = 10_000_000;

/// USD nanos per token. One nano per token is $0.001 per million tokens.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Rates {
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write_5m: u64,
    cache_write_1h: u64,
}

/// Anthropic prices 5-minute cache writes at 1.25x input and 1-hour writes at
/// 2x input for every model in the table. Cache reads vary by model.
const fn rates(input: u64, output: u64, cache_read: u64) -> Rates {
    Rates {
        input,
        output,
        cache_read,
        cache_write_5m: input / 4 * 5,
        cache_write_1h: input * 2,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Price {
    effective_date: &'static str,
    rates: Rates,
    /// Rates for the whole request once its prompt exceeds this many tokens.
    long_prompt: Option<(u64, Rates)>,
}

const fn price(effective_date: &'static str, rates: Rates) -> Price {
    Price {
        effective_date,
        rates,
        long_prompt: None,
    }
}

const fn tiered_price(
    effective_date: &'static str,
    rates: Rates,
    prompt_tokens: u64,
    long_prompt_rates: Rates,
) -> Price {
    Price {
        effective_date,
        rates,
        long_prompt: Some((prompt_tokens, long_prompt_rates)),
    }
}

struct ModelPricing {
    /// Accepted model ids. The first one is recorded as the pricing model.
    ids: &'static [&'static str],
    /// Oldest first.
    standard: &'static [Price],
    /// Oldest first.
    fast: &'static [Price],
}

const MODELS: &[ModelPricing] = &[
    ModelPricing {
        ids: &["claude-fable-5-2"],
        standard: &[price("2026-11-09", rates(8_000, 40_000, 200))],
        fast: &[price("2026-11-09", rates(16_000, 80_000, 400))],
    },
    ModelPricing {
        ids: &["claude-mythos-5-2"],
        standard: &[price("2026-11-09", rates(8_000, 40_000, 200))],
        fast: &[price("2026-11-09", rates(16_000, 80_000, 400))],
    },
    ModelPricing {
        ids: &["claude-fable-5-1"],
        standard: &[price("2026-09-01", rates(10_000, 50_000, 250))],
        fast: &[],
    },
    ModelPricing {
        ids: &["claude-mythos-5-1"],
        standard: &[price("2026-09-01", rates(10_000, 50_000, 250))],
        fast: &[],
    },
    ModelPricing {
        ids: &["claude-fable-5"],
        standard: &[price("2026-06-09", rates(10_000, 50_000, 1_000))],
        fast: &[],
    },
    ModelPricing {
        ids: &["claude-mythos-5"],
        standard: &[price("2026-06-09", rates(10_000, 50_000, 1_000))],
        fast: &[],
    },
    ModelPricing {
        ids: &["claude-opus-5-6"],
        standard: &[price("2026-12-21", rates(4_000, 20_000, 200))],
        fast: &[price("2026-12-21", rates(8_000, 40_000, 400))],
    },
    ModelPricing {
        ids: &["claude-opus-5-5"],
        standard: &[price("2026-09-22", rates(4_000, 20_000, 200))],
        fast: &[price("2026-09-22", rates(8_000, 40_000, 400))],
    },
    ModelPricing {
        ids: &["claude-opus-5"],
        standard: &[price("2026-07-24", rates(5_000, 25_000, 500))],
        fast: &[price("2026-07-24", rates(10_000, 50_000, 1_000))],
    },
    ModelPricing {
        ids: &["claude-opus-4-8"],
        standard: &[price("2026-05-28", rates(5_000, 25_000, 500))],
        fast: &[price("2026-05-28", rates(10_000, 50_000, 1_000))],
    },
    ModelPricing {
        ids: &["claude-opus-4-7", "claude-opus-4-7-20260416"],
        standard: &[price("2026-04-16", rates(5_000, 25_000, 500))],
        fast: &[price("2026-05-12", rates(30_000, 150_000, 3_000))],
    },
    ModelPricing {
        ids: &["claude-opus-4-6", "claude-opus-4-6-20260205"],
        standard: &[
            tiered_price(
                "2026-02-05",
                rates(5_000, 25_000, 500),
                200_000,
                rates(10_000, 37_500, 1_000),
            ),
            price("2026-03-13", rates(5_000, 25_000, 500)),
        ],
        fast: &[
            tiered_price(
                "2026-02-07",
                rates(30_000, 150_000, 3_000),
                200_000,
                rates(60_000, 225_000, 6_000),
            ),
            price("2026-03-13", rates(30_000, 150_000, 3_000)),
        ],
    },
    ModelPricing {
        ids: &["claude-opus-4-5-20251101", "claude-opus-4-5"],
        standard: &[price("2025-11-24", rates(5_000, 25_000, 500))],
        fast: &[],
    },
    ModelPricing {
        ids: &["claude-opus-4-1-20250805", "claude-opus-4-1"],
        standard: &[price("2025-08-05", rates(15_000, 75_000, 1_500))],
        fast: &[],
    },
    ModelPricing {
        ids: &["claude-opus-4-20250514", "claude-opus-4-0"],
        standard: &[price("2025-05-22", rates(15_000, 75_000, 1_500))],
        fast: &[],
    },
    ModelPricing {
        ids: &["claude-sonnet-5-6"],
        standard: &[price("2026-12-21", rates(2_000, 10_000, 100))],
        fast: &[],
    },
    ModelPricing {
        ids: &["claude-sonnet-5-5"],
        standard: &[
            price("2026-09-28", rates(2_000, 10_000, 200)),
            price("2026-10-07", rates(2_000, 10_000, 100)),
        ],
        fast: &[],
    },
    ModelPricing {
        ids: &["claude-sonnet-5"],
        standard: &[price("2026-06-30", rates(2_000, 10_000, 200))],
        fast: &[],
    },
    ModelPricing {
        ids: &["claude-sonnet-4-6"],
        standard: &[
            tiered_price(
                "2026-02-17",
                rates(3_000, 15_000, 300),
                200_000,
                rates(6_000, 22_500, 600),
            ),
            price("2026-03-13", rates(3_000, 15_000, 300)),
        ],
        fast: &[],
    },
    ModelPricing {
        ids: &["claude-sonnet-4-5-20250929", "claude-sonnet-4-5"],
        standard: &[tiered_price(
            "2025-09-29",
            rates(3_000, 15_000, 300),
            200_000,
            rates(6_000, 22_500, 600),
        )],
        fast: &[],
    },
    ModelPricing {
        ids: &["claude-sonnet-4-20250514", "claude-sonnet-4-0"],
        standard: &[tiered_price(
            "2025-05-22",
            rates(3_000, 15_000, 300),
            200_000,
            rates(6_000, 22_500, 600),
        )],
        fast: &[],
    },
    ModelPricing {
        ids: &["claude-3-7-sonnet-20250219", "claude-3-7-sonnet-latest"],
        standard: &[price("2025-02-24", rates(3_000, 15_000, 300))],
        fast: &[],
    },
    ModelPricing {
        ids: &["claude-haiku-5-5"],
        standard: &[tiered_price(
            "2026-10-07",
            rates(100, 500, 10),
            100_000,
            rates(500, 2_500, 50),
        )],
        fast: &[],
    },
    ModelPricing {
        ids: &["claude-haiku-4-5-20251001", "claude-haiku-4-5"],
        standard: &[price("2025-10-15", rates(1_000, 5_000, 100))],
        fast: &[],
    },
    // Launched earlier at another price; this is the first date these rates
    // were confirmed.
    ModelPricing {
        ids: &["claude-3-5-haiku-20241022", "claude-3-5-haiku-latest"],
        standard: &[price("2025-02-24", rates(800, 4_000, 80))],
        fast: &[],
    },
];

/// Prices a record in place from the bundled table.
///
/// Reported costs are left alone. Any other cost is recalculated, so a record
/// stored under an older table picks up corrections.
pub fn price_record(record: &mut UsageRecord) {
    if record.cost.source == CostSource::Reported {
        return;
    }

    record.cost = calculate_cost(record).unwrap_or_else(CostInfo::unknown);
    record.quality.cost_confidence = match record.cost.source {
        CostSource::Calculated => CostConfidence::Calculated,
        CostSource::Reported | CostSource::Unknown => CostConfidence::Unknown,
    };
}

fn calculate_cost(record: &UsageRecord) -> Option<CostInfo> {
    if record.quality.timestamp_confidence != TimestampConfidence::Source {
        return None;
    }

    let date = record_date(record.observed_at.as_str())?;
    let model = record.actor.model_normalized.as_deref()?;
    let pricing = MODELS.iter().find(|pricing| pricing.ids.contains(&model))?;
    let prices = match record.actor.model_variant {
        None | Some(ModelVariant::Standard) => pricing.standard,
        Some(ModelVariant::Fast) => pricing.fast,
        Some(ModelVariant::Priority | ModelVariant::Unknown(_)) => return None,
    };
    let price = prices
        .iter()
        .rev()
        .find(|price| price.effective_date <= date)?;
    let amount = usage_cost(&record.usage, price)?;

    Some(CostInfo::calculated(
        amount,
        pricing.ids[0],
        PRICING_VERSION,
        Some(CalendarDate::from(price.effective_date)),
    ))
}

fn record_date(timestamp: &str) -> Option<&str> {
    let date = timestamp.get(..10)?;
    let is_date = date.bytes().enumerate().all(|(index, byte)| match index {
        4 | 7 => byte == b'-',
        _ => byte.is_ascii_digit(),
    });
    is_date.then_some(date)
}

fn usage_cost(usage: &MeteredUsage, price: &Price) -> Option<UsdNanos> {
    // Tokens the source counted but did not assign to a bucket have no rate.
    if usage.extra_total_tokens > 0 {
        return None;
    }

    let tokens = &usage.tokens;
    let cache_write_1h = tokens.cache_creation_ephemeral_1h_input_tokens;
    let cache_write_5m = tokens
        .cache_creation_input_tokens
        .saturating_sub(cache_write_1h)
        .max(tokens.cache_creation_ephemeral_5m_input_tokens);
    let prompt_tokens = [
        tokens.cache_read_input_tokens,
        cache_write_5m,
        cache_write_1h,
    ]
    .into_iter()
    .try_fold(tokens.input_tokens, u64::checked_add)?;
    let rates = match price.long_prompt {
        Some((threshold, long_prompt_rates)) if prompt_tokens > threshold => long_prompt_rates,
        _ => price.rates,
    };

    let nanos = [
        (tokens.input_tokens, rates.input),
        (tokens.output_tokens, rates.output),
        (tokens.reasoning_output_tokens, rates.output),
        (tokens.cache_read_input_tokens, rates.cache_read),
        (cache_write_5m, rates.cache_write_5m),
        (cache_write_1h, rates.cache_write_1h),
        (
            usage.server_tools.web_search_requests,
            WEB_SEARCH_NANOS_PER_REQUEST,
        ),
    ]
    .into_iter()
    .try_fold(0_u64, |total, (count, rate)| {
        total.checked_add(count.checked_mul(rate)?)
    })?;

    i64::try_from(nanos).ok().map(UsdNanos::new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        context::{UsageActor, UsageContext},
        identity::DedupIdentity,
        quality::RecordQuality,
        record::UsageRecordParts,
        source::{SourceKind, SourceProvenance},
        time::Timestamp,
        usage::{ServerToolUsage, TokenUsage},
    };
    use std::collections::BTreeSet;

    fn record(model: &str, observed_at: &str, tokens: TokenUsage) -> UsageRecord {
        UsageRecord::from_parts(UsageRecordParts {
            dedup: DedupIdentity::claude_message_request("msg", "req"),
            observed_at: Timestamp::from(observed_at),
            source: SourceProvenance::new(
                SourceKind::ClaudeCodeJsonl,
                "source",
                "parser",
                Timestamp::from("2026-12-28T00:00:00Z"),
            ),
            actor: UsageActor::claude_code(model),
            context: UsageContext::default(),
            usage: MeteredUsage {
                tokens,
                ..MeteredUsage::default()
            },
            cost: CostInfo::unknown(),
            quality: RecordQuality::default(),
        })
    }

    fn nanos(mut record: UsageRecord) -> Option<i64> {
        price_record(&mut record);
        record.cost.amount_nanos_usd.map(UsdNanos::as_i64)
    }

    fn input(input_tokens: u64) -> TokenUsage {
        TokenUsage {
            input_tokens,
            ..TokenUsage::default()
        }
    }

    fn cache_read(cache_read_input_tokens: u64) -> TokenUsage {
        TokenUsage {
            cache_read_input_tokens,
            ..TokenUsage::default()
        }
    }

    #[test]
    fn table_ids_are_unique_and_prices_are_in_date_order() {
        let mut ids = BTreeSet::new();
        for model in MODELS {
            for id in model.ids {
                assert!(ids.insert(id), "duplicate model id {id}");
            }
            assert!(!model.standard.is_empty(), "{} has no price", model.ids[0]);
            for prices in [model.standard, model.fast] {
                assert!(
                    prices
                        .iter()
                        .all(|price| record_date(price.effective_date).is_some())
                );
                assert!(prices.is_sorted_by(|a, b| a.effective_date < b.effective_date));
            }
        }
    }

    #[test]
    fn each_bucket_uses_its_own_rate() {
        let at = "2026-12-22T10:00:00.000Z";
        let one_million = 1_000_000;
        let cases = [
            (input(one_million), 4_000_000_000),
            (
                TokenUsage {
                    output_tokens: one_million,
                    ..TokenUsage::default()
                },
                20_000_000_000,
            ),
            (
                TokenUsage {
                    reasoning_output_tokens: one_million,
                    ..TokenUsage::default()
                },
                20_000_000_000,
            ),
            (cache_read(one_million), 200_000_000),
            (
                TokenUsage::with_cache_creation_ttl(0, 0, 0, 0, one_million, 0, 0),
                5_000_000_000,
            ),
            (
                TokenUsage::with_cache_creation_ttl(0, 0, 0, 0, 0, one_million, 0),
                8_000_000_000,
            ),
        ];

        for (tokens, expected) in cases {
            assert_eq!(
                nanos(record("claude-opus-5-6", at, tokens.clone())),
                Some(expected),
                "{tokens:?}"
            );
        }
    }

    #[test]
    fn web_searches_are_charged_per_request() {
        let mut searched = record("claude-opus-5-6", "2026-12-22T00:00:00Z", input(0));
        searched.usage.server_tools = ServerToolUsage {
            web_search_requests: 3,
            ..ServerToolUsage::default()
        };

        assert_eq!(nanos(searched), Some(30_000_000));
    }

    #[test]
    fn cache_writes_split_by_ttl_and_default_to_five_minutes() {
        let at = "2026-12-22T00:00:00Z";
        let split = TokenUsage::with_cache_creation_ttl(0, 0, 0, 30, 10, 20, 0);
        let unsplit = TokenUsage {
            cache_creation_input_tokens: 30,
            ..TokenUsage::default()
        };

        assert_eq!(
            nanos(record("claude-opus-5-6", at, split)),
            Some(10 * 5_000 + 20 * 8_000)
        );
        assert_eq!(
            nanos(record("claude-opus-5-6", at, unsplit)),
            Some(30 * 5_000)
        );
    }

    #[test]
    fn cache_heavy_request_matches_hand_computed_total() {
        // Claude Opus 5.6, dollars per million tokens:
        //       1,200 input          at $4.00 = $0.004800
        //       3,400 output         at $20.00 = $0.068000
        //     850,000 cache read     at $0.20 = $0.170000
        //       6,000 5m cache write at $5.00 = $0.030000
        //      24,000 1h cache write at $8.00 = $0.192000
        //                               total = $0.464800
        let tokens =
            TokenUsage::with_cache_creation_ttl(1_200, 3_400, 850_000, 30_000, 6_000, 24_000, 0);
        let mut priced = record("claude-opus-5-6", "2026-12-28T09:30:00.000Z", tokens);

        price_record(&mut priced);

        assert_eq!(
            priced.cost,
            CostInfo::calculated(
                UsdNanos::new(464_800_000),
                "claude-opus-5-6",
                PRICING_VERSION,
                Some(CalendarDate::from("2026-12-21")),
            )
        );
        assert_eq!(priced.quality.cost_confidence, CostConfidence::Calculated);
    }

    #[test]
    fn price_change_applies_from_its_effective_date() {
        let model = "claude-sonnet-5-5";

        assert_eq!(
            nanos(record(model, "2026-10-06T23:59:59.999Z", cache_read(1_000))),
            Some(200_000)
        );
        assert_eq!(
            nanos(record(model, "2026-10-07T00:00:00.000Z", cache_read(1_000))),
            Some(100_000)
        );
    }

    #[test]
    fn usage_before_the_first_known_price_is_unknown() {
        let model = "claude-opus-5-5";

        assert_eq!(nanos(record(model, "2026-09-21T23:59:59Z", input(1))), None);
        assert_eq!(
            nanos(record(model, "2026-09-22T00:00:00Z", input(1))),
            Some(4_000)
        );
    }

    #[test]
    fn long_prompts_reprice_the_whole_request() {
        let at = "2026-10-08T00:00:00Z";
        let at_threshold = TokenUsage {
            input_tokens: 40_000,
            output_tokens: 10,
            cache_read_input_tokens: 60_000,
            ..TokenUsage::default()
        };
        let over_threshold = TokenUsage {
            input_tokens: 40_001,
            ..at_threshold.clone()
        };

        assert_eq!(
            nanos(record("claude-haiku-5-5", at, at_threshold)),
            Some(40_000 * 100 + 10 * 500 + 60_000 * 10)
        );
        assert_eq!(
            nanos(record("claude-haiku-5-5", at, over_threshold)),
            Some(40_001 * 500 + 10 * 2_500 + 60_000 * 50)
        );
    }

    #[test]
    fn long_prompt_premium_ends_when_it_was_withdrawn() {
        let model = "claude-opus-4-6";

        assert_eq!(
            nanos(record(model, "2026-03-12T00:00:00Z", input(200_001))),
            Some(200_001 * 10_000)
        );
        assert_eq!(
            nanos(record(model, "2026-03-13T00:00:00Z", input(200_001))),
            Some(200_001 * 5_000)
        );
    }

    #[test]
    fn model_variants_never_fall_back_to_the_standard_rate() {
        let at = "2026-12-22T00:00:00Z";
        let with_variant = |model: &str, variant| {
            let mut record = record(model, at, cache_read(1_000));
            record.actor.model_variant = Some(variant);
            nanos(record)
        };

        assert_eq!(
            with_variant("claude-opus-5-5", ModelVariant::Standard),
            Some(200_000)
        );
        assert_eq!(
            with_variant("claude-opus-5-5", ModelVariant::Fast),
            Some(400_000)
        );
        assert_eq!(with_variant("claude-sonnet-5-5", ModelVariant::Fast), None);
        assert_eq!(
            with_variant("claude-opus-5-5", ModelVariant::Priority),
            None
        );
        assert_eq!(
            with_variant("claude-opus-5-5", ModelVariant::Unknown("batch".to_owned())),
            None
        );
    }

    #[test]
    fn aliases_and_dated_ids_share_a_price() {
        let at = "2026-01-10T00:00:00Z";

        for model in ["claude-opus-4-5", "claude-opus-4-5-20251101"] {
            let mut priced = record(model, at, input(1));
            price_record(&mut priced);

            assert_eq!(priced.cost.amount_nanos_usd, Some(UsdNanos::new(5_000)));
            assert_eq!(
                priced.cost.pricing_model.as_deref(),
                Some("claude-opus-4-5-20251101")
            );
        }
    }

    #[test]
    fn unpriceable_records_are_unknown_rather_than_zero() {
        let at = "2026-12-22T00:00:00Z";
        let unknown_model = record("claude-opus-9", at, input(1));
        let mut no_model = record("claude-opus-5-6", at, input(1));
        no_model.actor.model_normalized = None;
        let malformed_date = record("claude-opus-5-6", "yesterday, maybe", input(1));
        let mut inferred_date = record("claude-opus-5-6", at, input(1));
        inferred_date.quality.timestamp_confidence = TimestampConfidence::Inferred;
        let mut unassigned_tokens = record("claude-opus-5-6", at, input(1));
        unassigned_tokens.usage.extra_total_tokens = 1;

        for mut record in [
            unknown_model,
            no_model,
            malformed_date,
            inferred_date,
            unassigned_tokens,
        ] {
            price_record(&mut record);

            assert_eq!(record.cost, CostInfo::unknown());
            assert_eq!(record.quality.cost_confidence, CostConfidence::Unknown);
        }
    }

    #[test]
    fn overflow_is_unknown() {
        let at = "2026-12-22T00:00:00Z";
        // Fits in u64 nanos but not in the stored i64.
        let over_i64 = i64::MAX as u64 / 4_000 + 1;

        assert_eq!(
            nanos(record("claude-opus-5-6", at, input(over_i64 - 1))),
            Some((over_i64 as i64 - 1) * 4_000)
        );
        assert_eq!(nanos(record("claude-opus-5-6", at, input(over_i64))), None);
        assert_eq!(nanos(record("claude-opus-5-6", at, input(u64::MAX))), None);
    }

    #[test]
    fn reported_cost_is_never_overwritten() {
        let mut reported = record("claude-opus-5-6", "2026-12-22T00:00:00Z", input(1));
        reported.cost = CostInfo::reported(UsdNanos::new(7));
        reported.quality.cost_confidence = CostConfidence::Reported;
        let before = reported.clone();

        price_record(&mut reported);

        assert_eq!(reported, before);
    }

    #[test]
    fn stale_calculated_cost_is_recalculated() {
        let mut stale = record("claude-opus-5-6", "2026-12-22T00:00:00Z", input(1));
        stale.cost = CostInfo::calculated(UsdNanos::new(1), "claude-opus-5-6", "old", None);

        price_record(&mut stale);

        assert_eq!(stale.cost.amount_nanos_usd, Some(UsdNanos::new(4_000)));
        assert_eq!(stale.cost.pricing_version.as_deref(), Some(PRICING_VERSION));
    }
}
