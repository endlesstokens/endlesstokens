// SPDX-License-Identifier: MIT

pub mod dedup;
pub mod scan;

pub use dedup::merge_claude_records;
pub use scan::{
    CollectScanStats, CollectSourceError, CollectorError, CollectorResult, CollectorScanResult,
    CollectorStoreResult, collect_claude_records, collect_claude_records_into_store,
    import_records_into_store, store_collected_records,
};

pub const CRATE_NAME: &str = "eltk-collector";
