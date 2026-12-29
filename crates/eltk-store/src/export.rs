// SPDX-License-Identifier: MIT

use std::{error::Error, fmt};

use eltk_core::{UsageRecord, fnv1a_128_hex};
use serde::{Deserialize, Serialize};

use crate::validate_record_id;

const EXPORT_FORMAT: &str = "endlesstokens-export";
/// Bump this when a field or enum value is added, renamed, or removed. Readers
/// reject names they do not know, so older builds would report damage instead.
const EXPORT_VERSION: u64 = 1;

/// One line of an export file.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportedRecord {
    pub machine_id: String,
    pub usage_record: UsageRecord,
}

#[derive(Deserialize)]
struct FormatVersion {
    format: String,
    version: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    format: String,
    version: u64,
    records: u64,
    checksum: String,
}

#[derive(Debug, Eq, PartialEq)]
pub enum ExportError {
    NotAnExport,
    UnsupportedVersion(u64),
    Damaged(String),
}

impl fmt::Display for ExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAnExport => f.write_str("not an EndlessTokens export file"),
            Self::UnsupportedVersion(version) => write!(
                f,
                "unsupported export version {version}; this build reads version {EXPORT_VERSION}"
            ),
            Self::Damaged(reason) => write!(f, "damaged or incomplete export file: {reason}"),
        }
    }
}

impl Error for ExportError {}

pub fn format_export(records: &[ExportedRecord]) -> String {
    let mut body = String::new();
    for record in records {
        body.push_str(&to_json(record));
        body.push('\n');
    }
    let header = to_json(&Header {
        format: EXPORT_FORMAT.to_owned(),
        version: EXPORT_VERSION,
        records: records.len() as u64,
        checksum: fnv1a_128_hex(body.as_bytes()),
    });
    format!("{header}\n{body}")
}

fn to_json(value: &impl Serialize) -> String {
    serde_json::to_string(value).expect("export values are serializable")
}

pub fn parse_export(content: &[u8]) -> Result<Vec<ExportedRecord>, ExportError> {
    let header_len = content
        .iter()
        .position(|byte| *byte == b'\n')
        .unwrap_or(content.len());
    let (header, body) = content.split_at(header_len);
    let body = body.strip_prefix(b"\n").unwrap_or(body);

    let found = serde_json::from_slice::<FormatVersion>(header)
        .ok()
        .filter(|found| found.format == EXPORT_FORMAT)
        .ok_or(ExportError::NotAnExport)?;
    if found.version != EXPORT_VERSION {
        return Err(ExportError::UnsupportedVersion(found.version));
    }
    let header: Header = serde_json::from_slice(header)
        .map_err(|error| ExportError::Damaged(format!("line 1: {error}")))?;

    let lines = body.split_inclusive(|byte| *byte == b'\n');
    let count = lines.clone().count() as u64;
    if count != header.records {
        return Err(ExportError::Damaged(format!(
            "expected {} records, found {count}",
            header.records
        )));
    }
    if fnv1a_128_hex(body) != header.checksum {
        return Err(ExportError::Damaged("checksum does not match".to_owned()));
    }

    lines
        .enumerate()
        .map(|(index, line)| {
            let damaged =
                |error: String| ExportError::Damaged(format!("line {}: {error}", index + 2));
            let record: ExportedRecord =
                serde_json::from_slice(line).map_err(|error| damaged(error.to_string()))?;
            validate_record_id(&record.usage_record).map_err(|error| damaged(error.to_string()))?;
            Ok(record)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use eltk_core::{
        CostConfidence, CostInfo, CostSource, DedupScope, IdentityConfidence, ModelVariant,
        RecordWarning, SourceKind, StableUsageKey, TimestampConfidence, UsageContext,
        UsageRecordId,
    };

    use super::*;
    use crate::{
        UsageStore,
        tests::{full_usage_record, usage_record_with_stable_key},
    };

    const FIXTURE: &str = include_str!("../tests/fixtures/export-v1.jsonl");

    /// Together these use every field and every enum value.
    fn fixture_records() -> Vec<ExportedRecord> {
        let keys = [
            StableUsageKey::ClaudeMessageOnly {
                message_id: "msg_2".to_owned(),
            },
            StableUsageKey::CodexTokenTotal {
                upstream_session_id: "session_1".to_owned(),
                model: "model".to_owned(),
                input_tokens: 1,
                cached_input_tokens: 2,
                output_tokens: 3,
                reasoning_output_tokens: 4,
            },
            StableUsageKey::AdapterEventUid {
                event_uid: "event_1".to_owned(),
            },
            StableUsageKey::SourceFallback {
                source_fingerprint: "source-a".to_owned(),
                byte_offset: Some(10),
                line_number: None,
                line_hash: "line-hash".to_owned(),
            },
        ];
        let mut records = vec![full_usage_record("msg_1", "req_1", "2026-06-12T12:00:00Z")];
        records.extend(keys.into_iter().enumerate().map(|(index, key)| {
            usage_record_with_stable_key(&format!("2026-06-12T12:0{}:00Z", index + 1), key)
        }));

        records[1].dedup.scope = DedupScope::Machine;
        records[1].source.source_kind = SourceKind::ClaudeCodeJsonl;
        records[1].actor.model_variant = Some(ModelVariant::Standard);
        records[1].cost.source = CostSource::Reported;
        records[1].quality.identity_confidence = IdentityConfidence::Strong;
        records[1].quality.timestamp_confidence = TimestampConfidence::Source;
        records[1].quality.cost_confidence = CostConfidence::Reported;
        records[1].quality.warnings = vec![
            RecordWarning::MissingRequestId,
            RecordWarning::SourceLocalIdentity,
            RecordWarning::FallbackTimestamp,
            RecordWarning::InferredModel,
            RecordWarning::CalculatedCost,
        ];
        records[2].dedup.scope = DedupScope::SourceFile;
        records[2].source.source_kind = SourceKind::CodexJsonl;
        records[2].actor.model_variant = Some(ModelVariant::Fast);
        records[2].cost = CostInfo::unknown();
        records[2].context = UsageContext::default();
        records[2].quality.identity_confidence = IdentityConfidence::Fallback;
        records[2].quality.timestamp_confidence = TimestampConfidence::FileMetadata;
        records[2].quality.cost_confidence = CostConfidence::Unknown;
        records[3].actor.model_variant = Some(ModelVariant::Priority);
        records[3].quality.timestamp_confidence = TimestampConfidence::Unknown;
        records[4].actor.model_variant = None;

        records
            .into_iter()
            .enumerate()
            .map(|(index, mut usage_record)| {
                usage_record.id = UsageRecordId::from_dedup_identity(&usage_record.dedup);
                ExportedRecord {
                    machine_id: format!("machine-{}", index % 2),
                    usage_record,
                }
            })
            .collect()
    }

    #[test]
    fn version_1_format_does_not_change() {
        let records = fixture_records();

        assert_eq!(format_export(&records), FIXTURE);
        assert_eq!(parse_export(FIXTURE.as_bytes()).unwrap(), records);
    }

    #[test]
    fn every_kind_of_record_survives_a_round_trip_through_a_new_store() {
        let mut store = UsageStore::open_memory().unwrap();
        store
            .import_usage_records(&fixture_records(), "", |records| records)
            .unwrap();

        assert_eq!(
            format_export(&store.export_usage_records().unwrap()),
            FIXTURE
        );
    }

    #[test]
    fn round_trips_an_empty_export() {
        assert_eq!(parse_export(format_export(&[]).as_bytes()), Ok(Vec::new()));
    }

    #[test]
    fn rejects_every_truncation() {
        for length in 0..FIXTURE.len() {
            assert!(
                parse_export(&FIXTURE.as_bytes()[..length]).is_err(),
                "accepted the first {length} bytes"
            );
        }
    }

    #[test]
    fn rejects_edited_records() {
        let edited = FIXTURE.replacen("\"input_tokens\":10,", "\"input_tokens\":11,", 1);
        assert_ne!(edited, FIXTURE);

        assert_eq!(
            parse_export(edited.as_bytes()),
            Err(ExportError::Damaged("checksum does not match".to_owned()))
        );
    }

    #[test]
    fn rejects_bad_records_with_a_matching_checksum() {
        let body = FIXTURE.split_once('\n').unwrap().1;
        for (from, to, message) in [
            (
                "\"machine_id\"",
                "\"surprise\":1,\"machine_id\"",
                "unknown field",
            ),
            ("\"input_tokens\"", "\"surprise\"", "unknown field"),
            (
                "\"id\":\"ur_",
                "\"id\":\"ur_0",
                "does not match dedup identity",
            ),
            ("{", "", "line 2"),
        ] {
            let body = body.replacen(from, to, 1);
            let header = to_json(&Header {
                format: EXPORT_FORMAT.to_owned(),
                version: EXPORT_VERSION,
                records: 5,
                checksum: fnv1a_128_hex(body.as_bytes()),
            });

            let error = parse_export(format!("{header}\n{body}").as_bytes()).unwrap_err();

            assert!(error.to_string().contains(message), "{error}");
        }
    }

    #[test]
    fn names_other_formats_and_newer_versions() {
        for content in ["", "\n", "{}", "{\"format\":\"other\",\"version\":1}"] {
            assert_eq!(
                parse_export(content.as_bytes()),
                Err(ExportError::NotAnExport)
            );
        }
        assert_eq!(
            parse_export(b"{\"format\":\"endlesstokens-export\",\"version\":2,\"new\":true}\n"),
            Err(ExportError::UnsupportedVersion(2))
        );
    }
}
