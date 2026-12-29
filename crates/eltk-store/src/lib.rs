// SPDX-License-Identifier: MIT

mod export;

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fmt,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use eltk_core::{
    AgentId, CalendarDate, CostConfidence, CostInfo, CostSource, DedupIdentity, DedupScope,
    IdentityConfidence, MeteredUsage, ModelVariant, ProviderId, RecordQuality, RecordWarning,
    ServerToolUsage, SourceCursor, SourceKind, SourceProvenance, StableUsageKey, Timestamp,
    TimestampConfidence, TokenUsage, UsageActor, UsageContext, UsageRecord, UsageRecordId,
    UsageRecordParts, UsdNanos,
};
use rusqlite::{
    Connection, ErrorCode, OptionalExtension, Row, Transaction, TransactionBehavior, params,
    types::Type,
};

pub use export::{ExportError, ExportedRecord, format_export, parse_export};

pub const CRATE_NAME: &str = "eltk-store";

const MIGRATIONS: [&str; 3] = [SCHEMA_V1, SCHEMA_V2, SCHEMA_V3];
const SCHEMA_VERSION: i64 = MIGRATIONS.len() as i64;
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

pub type StoreResult<T> = Result<T, StoreError>;

#[derive(Debug)]
pub enum StoreError {
    Sqlite(rusqlite::Error),
    UnsupportedSchemaVersion(i64),
    InvalidRecordId {
        stored: UsageRecordId,
        expected: UsageRecordId,
    },
    InvalidStoredValue(String),
    IntegerOutOfRange {
        field: &'static str,
        value: u64,
    },
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(error) => write!(f, "sqlite error: {error}"),
            Self::UnsupportedSchemaVersion(version) => {
                write!(f, "unsupported database schema version {version}")
            }
            Self::InvalidRecordId { stored, expected } => {
                write!(
                    f,
                    "stored usage record id {stored} does not match dedup identity {expected}"
                )
            }
            Self::InvalidStoredValue(message) => f.write_str(message),
            Self::IntegerOutOfRange { field, value } => {
                write!(f, "{field} value {value} exceeds SQLite INTEGER range")
            }
        }
    }
}

impl Error for StoreError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Sqlite(error) => Some(error),
            Self::UnsupportedSchemaVersion(_)
            | Self::InvalidRecordId { .. }
            | Self::InvalidStoredValue(_)
            | Self::IntegerOutOfRange { .. } => None,
        }
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UpsertOutcome {
    Inserted,
    Updated,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct StoreMutation {
    pub inserted: u64,
    pub updated: u64,
    pub removed: u64,
}

impl StoreMutation {
    fn record(&mut self, outcome: UpsertOutcome) {
        match outcome {
            UpsertOutcome::Inserted => self.inserted += 1,
            UpsertOutcome::Updated => self.updated += 1,
        }
    }
}

pub struct UsageStore {
    connection: Connection,
}

impl UsageStore {
    pub fn open(path: impl AsRef<Path>) -> StoreResult<Self> {
        let mut connection = Connection::open(path)?;
        configure_connection(&connection)?;
        migrate(&mut connection)?;
        Ok(Self { connection })
    }

    pub fn open_memory() -> StoreResult<Self> {
        let mut connection = Connection::open_in_memory()?;
        configure_connection(&connection)?;
        migrate(&mut connection)?;
        Ok(Self { connection })
    }

    pub fn schema_version(&self) -> StoreResult<i64> {
        schema_version(&self.connection)
    }

    /// The random ID given to this database when it was created.
    pub fn machine_id(&self) -> StoreResult<String> {
        Ok(self
            .connection
            .query_row("SELECT machine_id FROM machine", [], |row| row.get(0))?)
    }

    pub fn usage_record_count(&self) -> StoreResult<u64> {
        let count = self
            .connection
            .query_row("SELECT COUNT(*) FROM usage_records", [], |row| {
                i64_to_u64_sql("usage_record_count", row.get(0)?)
            })?;
        Ok(count)
    }

    pub fn upsert_usage_record(&mut self, record: &UsageRecord) -> StoreResult<UpsertOutcome> {
        validate_record_id(record)?;

        let transaction = self.connection.transaction()?;
        let outcome = upsert_usage_record_in_transaction(&transaction, record, None)?;
        transaction.commit()?;

        Ok(outcome)
    }

    pub fn upsert_usage_records(&mut self, records: &[UsageRecord]) -> StoreResult<StoreMutation> {
        for record in records {
            validate_record_id(record)?;
        }

        let transaction = self.connection.transaction()?;
        let mut mutation = StoreMutation::default();
        for record in records {
            mutation.record(upsert_usage_record_in_transaction(
                &transaction,
                record,
                None,
            )?);
        }
        transaction.commit()?;

        Ok(mutation)
    }

    /// Merges scanned records with the stored records they may duplicate, then
    /// saves the result and the scan cursors together.
    ///
    /// `merge` receives the related stored records first, followed by `records`.
    /// Stored records it leaves out are removed as duplicates. A record read again
    /// by a different parser version replaces the stored one without merging.
    pub fn merge_usage_records(
        &mut self,
        agent: &AgentId,
        records: &[UsageRecord],
        cursors: &BTreeMap<PathBuf, SourceCursor>,
        merge: impl FnOnce(Vec<UsageRecord>) -> Vec<UsageRecord>,
    ) -> StoreResult<StoreMutation> {
        for record in records {
            validate_record_id(record)?;
        }

        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let stored = load_related_usage_records(&transaction, records)?;
        let parser_versions = records
            .iter()
            .map(|record| (&record.id, &record.source.parser_version))
            .collect::<BTreeMap<_, _>>();
        let comparable = stored.values().filter(|stored| {
            parser_versions
                .get(&stored.id)
                .is_none_or(|version| **version == stored.source.parser_version)
        });
        let merged = merge(comparable.chain(records).cloned().collect());
        let mutation = save_merged_records(&transaction, &stored, &merged, &BTreeMap::new())?;
        for (path, cursor) in cursors {
            save_source_cursor(&transaction, agent, path, cursor)?;
        }
        transaction.commit()?;

        Ok(mutation)
    }

    /// Every stored record with the ID of the machine that recorded it.
    pub fn export_usage_records(&self) -> StoreResult<Vec<ExportedRecord>> {
        // Keeps a scan in another process from changing records between queries.
        let _snapshot = self.connection.unchecked_transaction()?;
        let mut machine_ids = self
            .connection
            .prepare("SELECT id, machine_id FROM usage_records")?
            .query_map([], |row| {
                Ok((UsageRecordId::from(row.get::<_, String>(0)?), row.get(1)?))
            })?
            .collect::<Result<BTreeMap<_, String>, _>>()?;

        Ok(self
            .list_usage_records()?
            .into_iter()
            .map(|usage_record| ExportedRecord {
                machine_id: machine_ids
                    .remove(&usage_record.id)
                    .expect("both queries read the same snapshot"),
                usage_record,
            })
            .collect())
    }

    /// Merges exported records with the stored records they may duplicate.
    ///
    /// New records keep their exported machine ID. When the same record was read
    /// by two parser versions, the exported one replaces the stored one only if it
    /// has `current_parser_version`, so an old export cannot undo newer parsing.
    ///
    /// `merge` receives the imported records first, followed by the related stored
    /// records, so a merge that prefers later records on a tie keeps stored ones.
    pub fn import_usage_records(
        &mut self,
        records: &[ExportedRecord],
        current_parser_version: &str,
        merge: impl FnOnce(Vec<UsageRecord>) -> Vec<UsageRecord>,
    ) -> StoreResult<StoreMutation> {
        let mut machine_ids = BTreeMap::new();
        let mut incoming = Vec::with_capacity(records.len());
        for record in records {
            validate_record_id(&record.usage_record)?;
            machine_ids.insert(&record.usage_record.id, record.machine_id.as_str());
            incoming.push(record.usage_record.clone());
        }

        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let stored = load_related_usage_records(&transaction, &incoming)?;
        let mut replaced = BTreeSet::new();
        incoming.retain(|record| {
            let same_parser = stored
                .get(&record.id)
                .is_none_or(|stored| stored.source.parser_version == record.source.parser_version);
            if same_parser {
                return true;
            }
            let is_current = record.source.parser_version == current_parser_version;
            if is_current {
                replaced.insert(record.id.clone());
            }
            is_current
        });
        let comparable = stored
            .values()
            .filter(|stored| !replaced.contains(&stored.id))
            .cloned();
        let merged = merge(incoming.into_iter().chain(comparable).collect());
        let mutation = save_merged_records(&transaction, &stored, &merged, &machine_ids)?;
        transaction.commit()?;

        Ok(mutation)
    }

    pub fn source_cursor(&self, agent: &AgentId, path: &Path) -> StoreResult<Option<SourceCursor>> {
        let Some(path) = path.to_str() else {
            return Ok(None);
        };

        self.connection
            .query_row(
                "SELECT byte_offset, line_number, file_id, checksum, parser_version
                 FROM source_cursors WHERE agent = ?1 AND source_path = ?2",
                [agent.as_str(), path],
                |row| {
                    Ok(SourceCursor {
                        byte_offset: i64_to_u64_sql("cursor.byte_offset", row.get(0)?)?,
                        line_number: i64_to_u64_sql("cursor.line_number", row.get(1)?)?,
                        file_id: row.get(2)?,
                        checksum: row.get(3)?,
                        parser_version: row.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(StoreError::from)
    }

    pub fn get_usage_record(&self, id: &UsageRecordId) -> StoreResult<Option<UsageRecord>> {
        let stored = load_main_usage_record(&self.connection, id)?;
        stored
            .map(|stored| stored.into_usage_record(&self.connection))
            .transpose()
    }

    pub fn list_usage_records(&self) -> StoreResult<Vec<UsageRecord>> {
        let sql = format!("{SELECT_USAGE_RECORD_COLUMNS}\nORDER BY observed_at, id");
        let stored_records = {
            let mut statement = self.connection.prepare(&sql)?;
            statement
                .query_map([], StoredUsageRecord::from_row)?
                .collect::<Result<Vec<_>, _>>()?
        };
        let mut server_tools_by_record = load_all_server_tool_usage(&self.connection)?;
        let mut warnings_by_record = load_all_record_warnings(&self.connection)?;

        let mut records = Vec::with_capacity(stored_records.len());
        for stored in stored_records {
            let id = stored.id.clone();
            let server_tools = server_tools_by_record.remove(&id).unwrap_or_default();
            let warnings = warnings_by_record.remove(&id).unwrap_or_default();
            records.push(stored.into_usage_record_with_children(server_tools, warnings)?);
        }

        Ok(records)
    }
}

fn configure_connection(connection: &Connection) -> StoreResult<()> {
    connection.busy_timeout(BUSY_TIMEOUT)?;
    connection.pragma_update(None, "foreign_keys", "ON")?;
    enable_wal(connection)
}

fn enable_wal(connection: &Connection) -> StoreResult<()> {
    let deadline = Instant::now() + BUSY_TIMEOUT;
    loop {
        let result = connection.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()));
        // SQLite skips the busy timeout when two connections switch a new
        // database to WAL at the same time.
        if result.as_ref().is_err_and(is_busy) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
            continue;
        }
        return Ok(result?);
    }
}

fn is_busy(error: &rusqlite::Error) -> bool {
    error.sqlite_error_code() == Some(ErrorCode::DatabaseBusy)
}

fn schema_version(connection: &Connection) -> StoreResult<i64> {
    Ok(connection.pragma_query_value(None, "user_version", |row| row.get(0))?)
}

fn migrate(connection: &mut Connection) -> StoreResult<()> {
    if schema_version(connection)? == SCHEMA_VERSION {
        return Ok(());
    }

    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Another process may have migrated the database while this one waited.
    let version = schema_version(&transaction)?;
    let pending = usize::try_from(version)
        .ok()
        .and_then(|version| MIGRATIONS.get(version..))
        .ok_or(StoreError::UnsupportedSchemaVersion(version))?;
    for migration in pending {
        transaction.execute_batch(migration)?;
    }
    transaction.commit()?;
    Ok(())
}

fn load_related_usage_records(
    connection: &Connection,
    records: &[UsageRecord],
) -> StoreResult<BTreeMap<UsageRecordId, UsageRecord>> {
    let sql = format!(
        "{SELECT_USAGE_RECORD_COLUMNS}
WHERE id = ?1 OR (dedup_agent = ?2 AND context_message_id = ?3)"
    );
    let mut statement = connection.prepare(&sql)?;
    let mut related = BTreeMap::new();

    for record in records {
        let matches = statement
            .query_map(
                params![
                    record.id.as_str(),
                    record.dedup.agent.as_str(),
                    record.context.message_id
                ],
                StoredUsageRecord::from_row,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        for stored in matches {
            if !related.contains_key(&stored.id) {
                related.insert(stored.id.clone(), stored.into_usage_record(connection)?);
            }
        }
    }

    Ok(related)
}

fn save_merged_records(
    transaction: &Transaction<'_>,
    stored: &BTreeMap<UsageRecordId, UsageRecord>,
    merged: &[UsageRecord],
    machine_ids: &BTreeMap<&UsageRecordId, &str>,
) -> StoreResult<StoreMutation> {
    let kept = merged
        .iter()
        .map(|record| &record.id)
        .collect::<BTreeSet<_>>();

    let mut mutation = StoreMutation::default();
    for id in stored.keys().filter(|id| !kept.contains(id)) {
        transaction.execute("DELETE FROM usage_records WHERE id = ?1", [id.as_str()])?;
        mutation.removed += 1;
    }
    for record in merged {
        if stored
            .get(&record.id)
            .is_some_and(|stored| differs_only_by_ingestion_time(stored, record))
        {
            continue;
        }
        let machine_id = machine_ids.get(&record.id).copied();
        mutation.record(upsert_usage_record_in_transaction(
            transaction,
            record,
            machine_id,
        )?);
    }
    Ok(mutation)
}

fn differs_only_by_ingestion_time(stored: &UsageRecord, record: &UsageRecord) -> bool {
    let mut record = record.clone();
    record
        .source
        .ingested_at
        .clone_from(&stored.source.ingested_at);
    record == *stored
}

fn save_source_cursor(
    transaction: &Transaction<'_>,
    agent: &AgentId,
    path: &Path,
    cursor: &SourceCursor,
) -> StoreResult<()> {
    // A lossy path could match another file and skip its records.
    let Some(path) = path.to_str() else {
        return Ok(());
    };

    transaction.execute(
        "INSERT OR REPLACE INTO source_cursors
         (agent, source_path, byte_offset, line_number, file_id, checksum, parser_version)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            agent.as_str(),
            path,
            u64_to_i64("cursor.byte_offset", cursor.byte_offset)?,
            u64_to_i64("cursor.line_number", cursor.line_number)?,
            cursor.file_id,
            cursor.checksum,
            cursor.parser_version,
        ],
    )?;
    Ok(())
}

/// `machine_id` applies only to a new row and defaults to this database's ID.
fn upsert_usage_record_in_transaction(
    transaction: &Transaction<'_>,
    record: &UsageRecord,
    machine_id: Option<&str>,
) -> StoreResult<UpsertOutcome> {
    let existed = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM usage_records WHERE id = ?1)",
        [record.id.as_str()],
        |row| row.get::<_, bool>(0),
    )?;

    upsert_main_usage_record(transaction, record, machine_id)?;
    replace_server_tool_usage(transaction, record)?;
    replace_record_warnings(transaction, record)?;

    Ok(if existed {
        UpsertOutcome::Updated
    } else {
        UpsertOutcome::Inserted
    })
}

fn upsert_main_usage_record(
    transaction: &Transaction<'_>,
    record: &UsageRecord,
    machine_id: Option<&str>,
) -> StoreResult<()> {
    let stable_key = StableKeyColumns::from_stable_key(&record.dedup.stable_key)?;
    let source_kind = SourceKindColumns::from_source_kind(&record.source.source_kind);
    let model_variant =
        ModelVariantColumns::from_model_variant(record.actor.model_variant.as_ref());

    let source_path = record
        .source
        .source_path
        .as_ref()
        .map(|path| path.to_string_lossy().into_owned());
    let source_byte_offset = opt_u64_to_i64("source.byte_offset", record.source.byte_offset)?;
    let source_byte_len = opt_u64_to_i64("source.byte_len", record.source.byte_len)?;
    let source_line_number = opt_u64_to_i64("source.line_number", record.source.line_number)?;

    let input_tokens = u64_to_i64("usage.input_tokens", record.usage.tokens.input_tokens)?;
    let output_tokens = u64_to_i64("usage.output_tokens", record.usage.tokens.output_tokens)?;
    let cache_read_input_tokens = u64_to_i64(
        "usage.cache_read_input_tokens",
        record.usage.tokens.cache_read_input_tokens,
    )?;
    let cache_creation_input_tokens = u64_to_i64(
        "usage.cache_creation_input_tokens",
        record.usage.tokens.cache_creation_input_tokens,
    )?;
    let cache_creation_ephemeral_5m_input_tokens = u64_to_i64(
        "usage.cache_creation_ephemeral_5m_input_tokens",
        record.usage.tokens.cache_creation_ephemeral_5m_input_tokens,
    )?;
    let cache_creation_ephemeral_1h_input_tokens = u64_to_i64(
        "usage.cache_creation_ephemeral_1h_input_tokens",
        record.usage.tokens.cache_creation_ephemeral_1h_input_tokens,
    )?;
    let reasoning_output_tokens = u64_to_i64(
        "usage.reasoning_output_tokens",
        record.usage.tokens.reasoning_output_tokens,
    )?;
    let reported_total_tokens = opt_u64_to_i64(
        "usage.reported_total_tokens",
        record.usage.reported_total_tokens,
    )?;
    let extra_total_tokens =
        u64_to_i64("usage.extra_total_tokens", record.usage.extra_total_tokens)?;
    let web_search_requests = u64_to_i64(
        "usage.server_tools.web_search_requests",
        record.usage.server_tools.web_search_requests,
    )?;

    let cost_amount_nanos_usd = record.cost.amount_nanos_usd.map(UsdNanos::as_i64);
    let pricing_effective_date = record
        .cost
        .pricing_effective_date
        .as_ref()
        .map(CalendarDate::as_str);

    transaction.execute(
        UPSERT_USAGE_RECORD_SQL,
        params![
            record.id.as_str(),
            record.dedup.scope.as_str(),
            record.dedup.agent.as_str(),
            record.dedup.provider.as_ref().map(ProviderId::as_str),
            stable_key.kind,
            stable_key.message_id,
            stable_key.request_id,
            stable_key.upstream_session_id,
            stable_key.model,
            stable_key.input_tokens,
            stable_key.cached_input_tokens,
            stable_key.output_tokens,
            stable_key.reasoning_output_tokens,
            stable_key.event_uid,
            stable_key.source_fingerprint,
            stable_key.byte_offset,
            stable_key.line_number,
            stable_key.line_hash,
            record.observed_at.as_str(),
            source_kind.kind,
            source_kind.other,
            source_path.as_deref(),
            record.source.source_path_hash.as_str(),
            record.source.root_kind.as_deref(),
            source_byte_offset,
            source_byte_len,
            source_line_number,
            record.source.line_hash.as_deref(),
            record.source.parser_version.as_str(),
            record.source.ingested_at.as_str(),
            record.actor.agent.as_str(),
            record.actor.agent_display_name.as_str(),
            record.actor.provider.as_ref().map(ProviderId::as_str),
            record.actor.model_raw.as_deref(),
            record.actor.model_normalized.as_deref(),
            model_variant.kind,
            model_variant.value,
            record.context.session_id.as_deref(),
            record.context.parent_session_id.as_deref(),
            record.context.message_id.as_deref(),
            record.context.request_id.as_deref(),
            record.context.turn_id.as_deref(),
            record.context.cwd.as_deref(),
            record.context.project.as_deref(),
            record.context.git_branch.as_deref(),
            record.context.version.as_deref(),
            record.context.agent_name.as_deref(),
            bool_to_i64(record.context.is_sidechain),
            bool_to_i64(record.context.is_api_error_message),
            bool_to_i64(record.context.is_synthetic),
            input_tokens,
            output_tokens,
            cache_read_input_tokens,
            cache_creation_input_tokens,
            cache_creation_ephemeral_5m_input_tokens,
            cache_creation_ephemeral_1h_input_tokens,
            reasoning_output_tokens,
            reported_total_tokens,
            extra_total_tokens,
            web_search_requests,
            cost_amount_nanos_usd,
            cost_source_to_str(record.cost.source),
            record.cost.pricing_model.as_deref(),
            record.cost.pricing_version.as_deref(),
            pricing_effective_date,
            identity_confidence_to_str(record.quality.identity_confidence),
            timestamp_confidence_to_str(record.quality.timestamp_confidence),
            cost_confidence_to_str(record.quality.cost_confidence),
            machine_id,
        ],
    )?;

    Ok(())
}

fn replace_server_tool_usage(
    transaction: &Transaction<'_>,
    record: &UsageRecord,
) -> StoreResult<()> {
    transaction.execute(
        "DELETE FROM usage_record_server_tools WHERE record_id = ?1",
        [record.id.as_str()],
    )?;

    let mut statement = transaction.prepare(
        "INSERT INTO usage_record_server_tools (record_id, tool_name, requests)
         VALUES (?1, ?2, ?3)",
    )?;
    for (tool_name, requests) in &record.usage.server_tools.other {
        let requests = u64_to_i64("usage.server_tools.other.requests", *requests)?;
        statement.execute(params![record.id.as_str(), tool_name, requests])?;
    }

    Ok(())
}

fn replace_record_warnings(transaction: &Transaction<'_>, record: &UsageRecord) -> StoreResult<()> {
    transaction.execute(
        "DELETE FROM usage_record_warnings WHERE record_id = ?1",
        [record.id.as_str()],
    )?;

    let mut statement = transaction.prepare(
        "INSERT INTO usage_record_warnings
         (record_id, position, warning_kind, reported, computed, message)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    for (position, warning) in record.quality.warnings.iter().enumerate() {
        let warning = WarningColumns::from_warning(warning)?;
        statement.execute(params![
            record.id.as_str(),
            u64_to_i64("quality.warnings.position", position as u64)?,
            warning.kind,
            warning.reported,
            warning.computed,
            warning.message,
        ])?;
    }

    Ok(())
}

fn load_main_usage_record(
    connection: &Connection,
    id: &UsageRecordId,
) -> StoreResult<Option<StoredUsageRecord>> {
    let sql = format!("{SELECT_USAGE_RECORD_COLUMNS}\nWHERE id = ?1");
    connection
        .query_row(&sql, [id.as_str()], StoredUsageRecord::from_row)
        .optional()
        .map_err(StoreError::from)
}

#[derive(Debug)]
struct StoredUsageRecord {
    id: UsageRecordId,
    dedup: DedupIdentity,
    observed_at: Timestamp,
    source: SourceProvenance,
    actor: UsageActor,
    context: UsageContext,
    usage: MeteredUsage,
    cost: CostInfo,
    quality: RecordQuality,
}

impl StoredUsageRecord {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        let id = UsageRecordId::from(row.get::<_, String>("id")?);
        let dedup = DedupIdentity::new(
            dedup_scope_from_str(&row.get::<_, String>("dedup_scope")?)?,
            AgentId::from(row.get::<_, String>("dedup_agent")?),
            row.get::<_, Option<String>>("dedup_provider")?
                .map(ProviderId::from),
            stable_key_from_row(row)?,
        );
        let source = SourceProvenance {
            source_kind: source_kind_from_row(row)?,
            source_path: row
                .get::<_, Option<String>>("source_path")?
                .map(PathBuf::from),
            source_path_hash: row.get("source_path_hash")?,
            root_kind: row.get("source_root_kind")?,
            byte_offset: row_opt_u64(row, "source_byte_offset")?,
            byte_len: row_opt_u64(row, "source_byte_len")?,
            line_number: row_opt_u64(row, "source_line_number")?,
            line_hash: row.get("source_line_hash")?,
            parser_version: row.get("source_parser_version")?,
            ingested_at: Timestamp::from(row.get::<_, String>("source_ingested_at")?),
        };
        let actor = UsageActor {
            agent: AgentId::from(row.get::<_, String>("actor_agent")?),
            agent_display_name: row.get("actor_display_name")?,
            provider: row
                .get::<_, Option<String>>("actor_provider")?
                .map(ProviderId::from),
            model_raw: row.get("model_raw")?,
            model_normalized: row.get("model_normalized")?,
            model_variant: model_variant_from_row(row)?,
        };
        let context = UsageContext {
            session_id: row.get("context_session_id")?,
            parent_session_id: row.get("context_parent_session_id")?,
            message_id: row.get("context_message_id")?,
            request_id: row.get("context_request_id")?,
            turn_id: row.get("context_turn_id")?,
            cwd: row.get("context_cwd")?,
            project: row.get("context_project")?,
            git_branch: row.get("context_git_branch")?,
            version: row.get("context_version")?,
            agent_name: row.get("context_agent_name")?,
            is_sidechain: row_bool(row, "context_is_sidechain")?,
            is_api_error_message: row_bool(row, "context_is_api_error_message")?,
            is_synthetic: row_bool(row, "context_is_synthetic")?,
        };
        let usage = MeteredUsage {
            tokens: TokenUsage {
                input_tokens: row_u64(row, "input_tokens")?,
                output_tokens: row_u64(row, "output_tokens")?,
                cache_read_input_tokens: row_u64(row, "cache_read_input_tokens")?,
                cache_creation_input_tokens: row_u64(row, "cache_creation_input_tokens")?,
                cache_creation_ephemeral_5m_input_tokens: row_u64(
                    row,
                    "cache_creation_ephemeral_5m_input_tokens",
                )?,
                cache_creation_ephemeral_1h_input_tokens: row_u64(
                    row,
                    "cache_creation_ephemeral_1h_input_tokens",
                )?,
                reasoning_output_tokens: row_u64(row, "reasoning_output_tokens")?,
            },
            server_tools: ServerToolUsage {
                web_search_requests: row_u64(row, "web_search_requests")?,
                other: BTreeMap::new(),
            },
            reported_total_tokens: row_opt_u64(row, "reported_total_tokens")?,
            extra_total_tokens: row_u64(row, "extra_total_tokens")?,
        };
        let cost = CostInfo {
            amount_nanos_usd: row
                .get::<_, Option<i64>>("cost_amount_nanos_usd")?
                .map(UsdNanos::from),
            source: cost_source_from_str(&row.get::<_, String>("cost_source")?)?,
            pricing_model: row.get("cost_pricing_model")?,
            pricing_version: row.get("cost_pricing_version")?,
            pricing_effective_date: row
                .get::<_, Option<String>>("cost_pricing_effective_date")?
                .map(CalendarDate::from),
        };
        let quality = RecordQuality {
            identity_confidence: identity_confidence_from_str(
                &row.get::<_, String>("identity_confidence")?,
            )?,
            timestamp_confidence: timestamp_confidence_from_str(
                &row.get::<_, String>("timestamp_confidence")?,
            )?,
            cost_confidence: cost_confidence_from_str(&row.get::<_, String>("cost_confidence")?)?,
            warnings: Vec::new(),
        };

        Ok(Self {
            id,
            dedup,
            observed_at: Timestamp::from(row.get::<_, String>("observed_at")?),
            source,
            actor,
            context,
            usage,
            cost,
            quality,
        })
    }

    fn into_usage_record(self, connection: &Connection) -> StoreResult<UsageRecord> {
        let server_tools = load_server_tool_usage(connection, &self.id)?;
        let warnings = load_record_warnings(connection, &self.id)?;
        self.into_usage_record_with_children(server_tools, warnings)
    }

    fn into_usage_record_with_children(
        mut self,
        server_tools: BTreeMap<String, u64>,
        warnings: Vec<RecordWarning>,
    ) -> StoreResult<UsageRecord> {
        self.usage.server_tools.other = server_tools;
        self.quality.warnings = warnings;
        let record = UsageRecord::from_parts(UsageRecordParts {
            dedup: self.dedup,
            observed_at: self.observed_at,
            source: self.source,
            actor: self.actor,
            context: self.context,
            usage: self.usage,
            cost: self.cost,
            quality: self.quality,
        });

        if record.id != self.id {
            return Err(StoreError::InvalidRecordId {
                stored: self.id,
                expected: record.id,
            });
        }

        Ok(record)
    }
}

fn load_server_tool_usage(
    connection: &Connection,
    id: &UsageRecordId,
) -> StoreResult<BTreeMap<String, u64>> {
    let mut statement = connection.prepare(
        "SELECT tool_name, requests
         FROM usage_record_server_tools
         WHERE record_id = ?1
         ORDER BY tool_name",
    )?;
    let tools = statement
        .query_map([id.as_str()], |row| {
            Ok((
                row.get::<_, String>(0)?,
                i64_to_u64_sql("requests", row.get(1)?)?,
            ))
        })?
        .collect::<Result<BTreeMap<_, _>, _>>()?;
    Ok(tools)
}

fn load_record_warnings(
    connection: &Connection,
    id: &UsageRecordId,
) -> StoreResult<Vec<RecordWarning>> {
    let mut statement = connection.prepare(
        "SELECT warning_kind, reported, computed, message
         FROM usage_record_warnings
         WHERE record_id = ?1
         ORDER BY position",
    )?;
    let warnings = statement
        .query_map([id.as_str()], warning_from_row)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(warnings)
}

fn load_all_server_tool_usage(
    connection: &Connection,
) -> StoreResult<BTreeMap<UsageRecordId, BTreeMap<String, u64>>> {
    let mut statement = connection.prepare(
        "SELECT record_id, tool_name, requests
         FROM usage_record_server_tools
         ORDER BY record_id, tool_name",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            UsageRecordId::from(row.get::<_, String>("record_id")?),
            row.get::<_, String>("tool_name")?,
            i64_to_u64_sql("requests", row.get("requests")?)?,
        ))
    })?;

    let mut tools_by_record: BTreeMap<UsageRecordId, BTreeMap<String, u64>> = BTreeMap::new();
    for row in rows {
        let (record_id, tool_name, requests) = row?;
        tools_by_record
            .entry(record_id)
            .or_default()
            .insert(tool_name, requests);
    }

    Ok(tools_by_record)
}

fn load_all_record_warnings(
    connection: &Connection,
) -> StoreResult<BTreeMap<UsageRecordId, Vec<RecordWarning>>> {
    let mut statement = connection.prepare(
        "SELECT record_id, warning_kind, reported, computed, message
         FROM usage_record_warnings
         ORDER BY record_id, position",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            UsageRecordId::from(row.get::<_, String>("record_id")?),
            warning_from_row(row)?,
        ))
    })?;

    let mut warnings_by_record: BTreeMap<UsageRecordId, Vec<RecordWarning>> = BTreeMap::new();
    for row in rows {
        let (record_id, warning) = row?;
        warnings_by_record
            .entry(record_id)
            .or_default()
            .push(warning);
    }

    Ok(warnings_by_record)
}

fn validate_record_id(record: &UsageRecord) -> StoreResult<()> {
    let expected = UsageRecordId::from_dedup_identity(&record.dedup);
    if record.id == expected {
        Ok(())
    } else {
        Err(StoreError::InvalidRecordId {
            stored: record.id.clone(),
            expected,
        })
    }
}

#[derive(Debug)]
struct StableKeyColumns<'a> {
    kind: &'static str,
    message_id: Option<&'a str>,
    request_id: Option<&'a str>,
    upstream_session_id: Option<&'a str>,
    model: Option<&'a str>,
    input_tokens: Option<i64>,
    cached_input_tokens: Option<i64>,
    output_tokens: Option<i64>,
    reasoning_output_tokens: Option<i64>,
    event_uid: Option<&'a str>,
    source_fingerprint: Option<&'a str>,
    byte_offset: Option<i64>,
    line_number: Option<i64>,
    line_hash: Option<&'a str>,
}

impl<'a> StableKeyColumns<'a> {
    fn from_stable_key(stable_key: &'a StableUsageKey) -> StoreResult<Self> {
        let mut columns = Self {
            kind: stable_key_kind_to_str(stable_key),
            message_id: None,
            request_id: None,
            upstream_session_id: None,
            model: None,
            input_tokens: None,
            cached_input_tokens: None,
            output_tokens: None,
            reasoning_output_tokens: None,
            event_uid: None,
            source_fingerprint: None,
            byte_offset: None,
            line_number: None,
            line_hash: None,
        };

        match stable_key {
            StableUsageKey::ClaudeMessageRequest {
                message_id,
                request_id,
            } => {
                columns.message_id = Some(message_id);
                columns.request_id = Some(request_id);
            }
            StableUsageKey::ClaudeMessageOnly { message_id } => {
                columns.message_id = Some(message_id);
            }
            StableUsageKey::CodexTokenTotal {
                upstream_session_id,
                model,
                input_tokens,
                cached_input_tokens,
                output_tokens,
                reasoning_output_tokens,
            } => {
                columns.upstream_session_id = Some(upstream_session_id);
                columns.model = Some(model);
                columns.input_tokens = Some(u64_to_i64("stable_key.input_tokens", *input_tokens)?);
                columns.cached_input_tokens = Some(u64_to_i64(
                    "stable_key.cached_input_tokens",
                    *cached_input_tokens,
                )?);
                columns.output_tokens =
                    Some(u64_to_i64("stable_key.output_tokens", *output_tokens)?);
                columns.reasoning_output_tokens = Some(u64_to_i64(
                    "stable_key.reasoning_output_tokens",
                    *reasoning_output_tokens,
                )?);
            }
            StableUsageKey::AdapterEventUid { event_uid } => {
                columns.event_uid = Some(event_uid);
            }
            StableUsageKey::SourceFallback {
                source_fingerprint,
                byte_offset,
                line_number,
                line_hash,
            } => {
                columns.source_fingerprint = Some(source_fingerprint);
                columns.byte_offset = opt_u64_to_i64("stable_key.byte_offset", *byte_offset)?;
                columns.line_number = opt_u64_to_i64("stable_key.line_number", *line_number)?;
                columns.line_hash = Some(line_hash);
            }
        }

        Ok(columns)
    }
}

#[derive(Debug)]
struct SourceKindColumns<'a> {
    kind: &'static str,
    other: Option<&'a str>,
}

impl<'a> SourceKindColumns<'a> {
    fn from_source_kind(source_kind: &'a SourceKind) -> Self {
        match source_kind {
            SourceKind::ClaudeCodeJsonl => Self {
                kind: "claude_code_jsonl",
                other: None,
            },
            SourceKind::CodexJsonl => Self {
                kind: "codex_jsonl",
                other: None,
            },
            SourceKind::Other(value) => Self {
                kind: "other",
                other: Some(value),
            },
        }
    }
}

#[derive(Debug)]
struct ModelVariantColumns<'a> {
    kind: Option<&'static str>,
    value: Option<&'a str>,
}

impl<'a> ModelVariantColumns<'a> {
    fn from_model_variant(model_variant: Option<&'a ModelVariant>) -> Self {
        match model_variant {
            Some(ModelVariant::Standard) => Self {
                kind: Some("standard"),
                value: None,
            },
            Some(ModelVariant::Fast) => Self {
                kind: Some("fast"),
                value: None,
            },
            Some(ModelVariant::Priority) => Self {
                kind: Some("priority"),
                value: None,
            },
            Some(ModelVariant::Unknown(value)) => Self {
                kind: Some("unknown"),
                value: Some(value),
            },
            None => Self {
                kind: None,
                value: None,
            },
        }
    }
}

#[derive(Debug)]
struct WarningColumns<'a> {
    kind: &'static str,
    reported: Option<i64>,
    computed: Option<i64>,
    message: Option<&'a str>,
}

impl<'a> WarningColumns<'a> {
    fn from_warning(warning: &'a RecordWarning) -> StoreResult<Self> {
        match warning {
            RecordWarning::MissingMessageId => Ok(Self::new("missing_message_id")),
            RecordWarning::MissingRequestId => Ok(Self::new("missing_request_id")),
            RecordWarning::SourceLocalIdentity => Ok(Self::new("source_local_identity")),
            RecordWarning::FallbackTimestamp => Ok(Self::new("fallback_timestamp")),
            RecordWarning::InferredModel => Ok(Self::new("inferred_model")),
            RecordWarning::CalculatedCost => Ok(Self::new("calculated_cost")),
            RecordWarning::SourceTotalMismatch { reported, computed } => Ok(Self {
                kind: "source_total_mismatch",
                reported: Some(u64_to_i64("quality.warnings.reported", *reported)?),
                computed: Some(u64_to_i64("quality.warnings.computed", *computed)?),
                message: None,
            }),
            RecordWarning::Other(message) => Ok(Self {
                kind: "other",
                reported: None,
                computed: None,
                message: Some(message),
            }),
        }
    }

    fn new(kind: &'static str) -> Self {
        Self {
            kind,
            reported: None,
            computed: None,
            message: None,
        }
    }
}

fn stable_key_kind_to_str(stable_key: &StableUsageKey) -> &'static str {
    match stable_key {
        StableUsageKey::ClaudeMessageRequest { .. } => "claude_message_request",
        StableUsageKey::ClaudeMessageOnly { .. } => "claude_message_only",
        StableUsageKey::CodexTokenTotal { .. } => "codex_token_total",
        StableUsageKey::AdapterEventUid { .. } => "adapter_event_uid",
        StableUsageKey::SourceFallback { .. } => "source_fallback",
    }
}

fn stable_key_from_row(row: &Row<'_>) -> rusqlite::Result<StableUsageKey> {
    match row.get::<_, String>("stable_key_kind")?.as_str() {
        "claude_message_request" => Ok(StableUsageKey::ClaudeMessageRequest {
            message_id: required_text(
                row,
                "stable_message_id",
                "claude message request message_id",
            )?,
            request_id: required_text(
                row,
                "stable_request_id",
                "claude message request request_id",
            )?,
        }),
        "claude_message_only" => Ok(StableUsageKey::ClaudeMessageOnly {
            message_id: required_text(row, "stable_message_id", "claude message message_id")?,
        }),
        "codex_token_total" => Ok(StableUsageKey::CodexTokenTotal {
            upstream_session_id: required_text(
                row,
                "stable_upstream_session_id",
                "codex token total upstream_session_id",
            )?,
            model: required_text(row, "stable_model", "codex token total model")?,
            input_tokens: required_u64(
                row,
                "stable_input_tokens",
                "codex token total input_tokens",
            )?,
            cached_input_tokens: required_u64(
                row,
                "stable_cached_input_tokens",
                "codex token total cached_input_tokens",
            )?,
            output_tokens: required_u64(
                row,
                "stable_output_tokens",
                "codex token total output_tokens",
            )?,
            reasoning_output_tokens: required_u64(
                row,
                "stable_reasoning_output_tokens",
                "codex token total reasoning_output_tokens",
            )?,
        }),
        "adapter_event_uid" => Ok(StableUsageKey::AdapterEventUid {
            event_uid: required_text(row, "stable_event_uid", "adapter event uid")?,
        }),
        "source_fallback" => Ok(StableUsageKey::SourceFallback {
            source_fingerprint: required_text(
                row,
                "stable_source_fingerprint",
                "source fallback fingerprint",
            )?,
            byte_offset: row_opt_u64(row, "stable_byte_offset")?,
            line_number: row_opt_u64(row, "stable_line_number")?,
            line_hash: required_text(row, "stable_line_hash", "source fallback line_hash")?,
        }),
        value => invalid_sql_value(format!("unknown stable key kind {value:?}")),
    }
}

fn source_kind_from_row(row: &Row<'_>) -> rusqlite::Result<SourceKind> {
    match row.get::<_, String>("source_kind")?.as_str() {
        "claude_code_jsonl" => Ok(SourceKind::ClaudeCodeJsonl),
        "codex_jsonl" => Ok(SourceKind::CodexJsonl),
        "other" => Ok(SourceKind::Other(required_text(
            row,
            "source_kind_other",
            "source kind other value",
        )?)),
        value => invalid_sql_value(format!("unknown source kind {value:?}")),
    }
}

fn model_variant_from_row(row: &Row<'_>) -> rusqlite::Result<Option<ModelVariant>> {
    match row
        .get::<_, Option<String>>("model_variant_kind")?
        .as_deref()
    {
        Some("standard") => Ok(Some(ModelVariant::Standard)),
        Some("fast") => Ok(Some(ModelVariant::Fast)),
        Some("priority") => Ok(Some(ModelVariant::Priority)),
        Some("unknown") => Ok(Some(ModelVariant::Unknown(required_text(
            row,
            "model_variant_value",
            "unknown model variant value",
        )?))),
        None => Ok(None),
        Some(value) => invalid_sql_value(format!("unknown model variant {value:?}")),
    }
}

fn cost_source_to_str(value: CostSource) -> &'static str {
    match value {
        CostSource::Reported => "reported",
        CostSource::Calculated => "calculated",
        CostSource::Unknown => "unknown",
    }
}

fn cost_source_from_str(value: &str) -> rusqlite::Result<CostSource> {
    match value {
        "reported" => Ok(CostSource::Reported),
        "calculated" => Ok(CostSource::Calculated),
        "unknown" => Ok(CostSource::Unknown),
        value => invalid_sql_value(format!("unknown cost source {value:?}")),
    }
}

fn identity_confidence_to_str(value: IdentityConfidence) -> &'static str {
    match value {
        IdentityConfidence::Strong => "strong",
        IdentityConfidence::Weak => "weak",
        IdentityConfidence::Fallback => "fallback",
    }
}

fn identity_confidence_from_str(value: &str) -> rusqlite::Result<IdentityConfidence> {
    match value {
        "strong" => Ok(IdentityConfidence::Strong),
        "weak" => Ok(IdentityConfidence::Weak),
        "fallback" => Ok(IdentityConfidence::Fallback),
        value => invalid_sql_value(format!("unknown identity confidence {value:?}")),
    }
}

fn timestamp_confidence_to_str(value: TimestampConfidence) -> &'static str {
    match value {
        TimestampConfidence::Source => "source",
        TimestampConfidence::Inferred => "inferred",
        TimestampConfidence::FileMetadata => "file_metadata",
        TimestampConfidence::Unknown => "unknown",
    }
}

fn timestamp_confidence_from_str(value: &str) -> rusqlite::Result<TimestampConfidence> {
    match value {
        "source" => Ok(TimestampConfidence::Source),
        "inferred" => Ok(TimestampConfidence::Inferred),
        "file_metadata" => Ok(TimestampConfidence::FileMetadata),
        "unknown" => Ok(TimestampConfidence::Unknown),
        value => invalid_sql_value(format!("unknown timestamp confidence {value:?}")),
    }
}

fn cost_confidence_to_str(value: CostConfidence) -> &'static str {
    match value {
        CostConfidence::Reported => "reported",
        CostConfidence::Calculated => "calculated",
        CostConfidence::Unknown => "unknown",
    }
}

fn cost_confidence_from_str(value: &str) -> rusqlite::Result<CostConfidence> {
    match value {
        "reported" => Ok(CostConfidence::Reported),
        "calculated" => Ok(CostConfidence::Calculated),
        "unknown" => Ok(CostConfidence::Unknown),
        value => invalid_sql_value(format!("unknown cost confidence {value:?}")),
    }
}

fn dedup_scope_from_str(value: &str) -> rusqlite::Result<DedupScope> {
    match value {
        "global" => Ok(DedupScope::Global),
        "machine" => Ok(DedupScope::Machine),
        "source_file" => Ok(DedupScope::SourceFile),
        value => invalid_sql_value(format!("unknown dedup scope {value:?}")),
    }
}

fn warning_from_row(row: &Row<'_>) -> rusqlite::Result<RecordWarning> {
    match row.get::<_, String>("warning_kind")?.as_str() {
        "missing_message_id" => Ok(RecordWarning::MissingMessageId),
        "missing_request_id" => Ok(RecordWarning::MissingRequestId),
        "source_local_identity" => Ok(RecordWarning::SourceLocalIdentity),
        "fallback_timestamp" => Ok(RecordWarning::FallbackTimestamp),
        "inferred_model" => Ok(RecordWarning::InferredModel),
        "calculated_cost" => Ok(RecordWarning::CalculatedCost),
        "source_total_mismatch" => Ok(RecordWarning::SourceTotalMismatch {
            reported: required_u64(row, "reported", "source total mismatch reported")?,
            computed: required_u64(row, "computed", "source total mismatch computed")?,
        }),
        "other" => Ok(RecordWarning::Other(required_text(
            row,
            "message",
            "other warning message",
        )?)),
        value => invalid_sql_value(format!("unknown warning kind {value:?}")),
    }
}

fn row_u64(row: &Row<'_>, column: &'static str) -> rusqlite::Result<u64> {
    i64_to_u64_sql(column, row.get(column)?)
}

fn row_opt_u64(row: &Row<'_>, column: &'static str) -> rusqlite::Result<Option<u64>> {
    row.get::<_, Option<i64>>(column)?
        .map(|value| i64_to_u64_sql(column, value))
        .transpose()
}

fn required_u64(
    row: &Row<'_>,
    column: &'static str,
    description: &'static str,
) -> rusqlite::Result<u64> {
    row_opt_u64(row, column)?.ok_or_else(|| sql_value_error(format!("missing {description}")))
}

fn required_text(
    row: &Row<'_>,
    column: &'static str,
    description: &'static str,
) -> rusqlite::Result<String> {
    row.get::<_, Option<String>>(column)?
        .ok_or_else(|| sql_value_error(format!("missing {description}")))
}

fn row_bool(row: &Row<'_>, column: &'static str) -> rusqlite::Result<bool> {
    match row.get::<_, i64>(column)? {
        0 => Ok(false),
        1 => Ok(true),
        value => invalid_sql_value(format!("{column} contains invalid boolean value {value}")),
    }
}

fn bool_to_i64(value: bool) -> i64 {
    if value { 1 } else { 0 }
}

fn u64_to_i64(field: &'static str, value: u64) -> StoreResult<i64> {
    i64::try_from(value).map_err(|_| StoreError::IntegerOutOfRange { field, value })
}

fn opt_u64_to_i64(field: &'static str, value: Option<u64>) -> StoreResult<Option<i64>> {
    value.map(|value| u64_to_i64(field, value)).transpose()
}

fn i64_to_u64_sql(field: &'static str, value: i64) -> rusqlite::Result<u64> {
    u64::try_from(value)
        .map_err(|_| sql_value_error(format!("{field} contains negative value {value}")))
}

fn invalid_sql_value<T>(message: String) -> rusqlite::Result<T> {
    Err(sql_value_error(message))
}

fn sql_value_error(message: String) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(0, Type::Text, Box::new(StoredValueError(message)))
}

#[derive(Debug)]
struct StoredValueError(String);

impl fmt::Display for StoredValueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for StoredValueError {}

const SCHEMA_V1: &str = r#"
CREATE TABLE usage_records (
    id TEXT PRIMARY KEY NOT NULL,
    dedup_scope TEXT NOT NULL,
    dedup_agent TEXT NOT NULL,
    dedup_provider TEXT,
    stable_key_kind TEXT NOT NULL,
    stable_message_id TEXT,
    stable_request_id TEXT,
    stable_upstream_session_id TEXT,
    stable_model TEXT,
    stable_input_tokens INTEGER CHECK (stable_input_tokens >= 0),
    stable_cached_input_tokens INTEGER CHECK (stable_cached_input_tokens >= 0),
    stable_output_tokens INTEGER CHECK (stable_output_tokens >= 0),
    stable_reasoning_output_tokens INTEGER CHECK (stable_reasoning_output_tokens >= 0),
    stable_event_uid TEXT,
    stable_source_fingerprint TEXT,
    stable_byte_offset INTEGER CHECK (stable_byte_offset >= 0),
    stable_line_number INTEGER CHECK (stable_line_number >= 0),
    stable_line_hash TEXT,
    observed_at TEXT NOT NULL,
    source_kind TEXT NOT NULL,
    source_kind_other TEXT,
    source_path TEXT,
    source_path_hash TEXT NOT NULL,
    source_root_kind TEXT,
    source_byte_offset INTEGER CHECK (source_byte_offset >= 0),
    source_byte_len INTEGER CHECK (source_byte_len >= 0),
    source_line_number INTEGER CHECK (source_line_number >= 0),
    source_line_hash TEXT,
    source_parser_version TEXT NOT NULL,
    source_ingested_at TEXT NOT NULL,
    actor_agent TEXT NOT NULL,
    actor_display_name TEXT NOT NULL,
    actor_provider TEXT,
    model_raw TEXT,
    model_normalized TEXT,
    model_variant_kind TEXT,
    model_variant_value TEXT,
    context_session_id TEXT,
    context_parent_session_id TEXT,
    context_message_id TEXT,
    context_request_id TEXT,
    context_turn_id TEXT,
    context_cwd TEXT,
    context_project TEXT,
    context_git_branch TEXT,
    context_version TEXT,
    context_agent_name TEXT,
    context_is_sidechain INTEGER NOT NULL CHECK (context_is_sidechain IN (0, 1)),
    context_is_api_error_message INTEGER NOT NULL CHECK (context_is_api_error_message IN (0, 1)),
    context_is_synthetic INTEGER NOT NULL CHECK (context_is_synthetic IN (0, 1)),
    input_tokens INTEGER NOT NULL CHECK (input_tokens >= 0),
    output_tokens INTEGER NOT NULL CHECK (output_tokens >= 0),
    cache_read_input_tokens INTEGER NOT NULL CHECK (cache_read_input_tokens >= 0),
    cache_creation_input_tokens INTEGER NOT NULL CHECK (cache_creation_input_tokens >= 0),
    cache_creation_ephemeral_5m_input_tokens INTEGER NOT NULL CHECK (cache_creation_ephemeral_5m_input_tokens >= 0),
    cache_creation_ephemeral_1h_input_tokens INTEGER NOT NULL CHECK (cache_creation_ephemeral_1h_input_tokens >= 0),
    reasoning_output_tokens INTEGER NOT NULL CHECK (reasoning_output_tokens >= 0),
    reported_total_tokens INTEGER CHECK (reported_total_tokens >= 0),
    extra_total_tokens INTEGER NOT NULL CHECK (extra_total_tokens >= 0),
    web_search_requests INTEGER NOT NULL CHECK (web_search_requests >= 0),
    cost_amount_nanos_usd INTEGER,
    cost_source TEXT NOT NULL,
    cost_pricing_model TEXT,
    cost_pricing_version TEXT,
    cost_pricing_effective_date TEXT,
    identity_confidence TEXT NOT NULL,
    timestamp_confidence TEXT NOT NULL,
    cost_confidence TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE TABLE usage_record_server_tools (
    record_id TEXT NOT NULL REFERENCES usage_records(id) ON DELETE CASCADE,
    tool_name TEXT NOT NULL,
    requests INTEGER NOT NULL CHECK (requests >= 0),
    PRIMARY KEY (record_id, tool_name)
);

CREATE TABLE usage_record_warnings (
    record_id TEXT NOT NULL REFERENCES usage_records(id) ON DELETE CASCADE,
    position INTEGER NOT NULL CHECK (position >= 0),
    warning_kind TEXT NOT NULL,
    reported INTEGER CHECK (reported >= 0),
    computed INTEGER CHECK (computed >= 0),
    message TEXT,
    PRIMARY KEY (record_id, position)
);

CREATE INDEX usage_records_observed_at_idx ON usage_records(observed_at);
CREATE INDEX usage_records_source_path_hash_idx ON usage_records(source_path_hash);
CREATE INDEX usage_records_actor_model_idx ON usage_records(actor_agent, model_normalized);
CREATE INDEX usage_records_context_cwd_idx ON usage_records(context_cwd);

PRAGMA user_version = 1;
"#;

const SCHEMA_V2: &str = r#"
CREATE TABLE source_cursors (
    agent TEXT NOT NULL,
    source_path TEXT NOT NULL,
    byte_offset INTEGER NOT NULL CHECK (byte_offset >= 0),
    line_number INTEGER NOT NULL CHECK (line_number >= 0),
    file_id TEXT,
    checksum TEXT NOT NULL,
    parser_version TEXT NOT NULL,
    PRIMARY KEY (agent, source_path)
);

CREATE INDEX usage_records_context_message_id_idx ON usage_records(context_message_id);

PRAGMA user_version = 2;
"#;

// The machine ID is a random (version 4) UUID. SQLite seeds randomblob() and
// random() from the operating system. usage_records.machine_id says which
// machine recorded a row and is never part of the record's identity.
const SCHEMA_V3: &str = r#"
CREATE TABLE machine (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    machine_id TEXT NOT NULL
);

INSERT INTO machine (singleton, machine_id) VALUES (1, lower(
    hex(randomblob(4)) || '-' ||
    hex(randomblob(2)) || '-4' ||
    substr(hex(randomblob(2)), 2) || '-' ||
    substr('89ab', (random() & 3) + 1, 1) ||
    substr(hex(randomblob(2)), 2) || '-' ||
    hex(randomblob(6))
));

ALTER TABLE usage_records ADD COLUMN machine_id TEXT;
UPDATE usage_records SET machine_id = (SELECT machine_id FROM machine);

PRAGMA user_version = 3;
"#;

const UPSERT_USAGE_RECORD_SQL: &str = r#"
INSERT INTO usage_records (
    id,
    dedup_scope,
    dedup_agent,
    dedup_provider,
    stable_key_kind,
    stable_message_id,
    stable_request_id,
    stable_upstream_session_id,
    stable_model,
    stable_input_tokens,
    stable_cached_input_tokens,
    stable_output_tokens,
    stable_reasoning_output_tokens,
    stable_event_uid,
    stable_source_fingerprint,
    stable_byte_offset,
    stable_line_number,
    stable_line_hash,
    observed_at,
    source_kind,
    source_kind_other,
    source_path,
    source_path_hash,
    source_root_kind,
    source_byte_offset,
    source_byte_len,
    source_line_number,
    source_line_hash,
    source_parser_version,
    source_ingested_at,
    actor_agent,
    actor_display_name,
    actor_provider,
    model_raw,
    model_normalized,
    model_variant_kind,
    model_variant_value,
    context_session_id,
    context_parent_session_id,
    context_message_id,
    context_request_id,
    context_turn_id,
    context_cwd,
    context_project,
    context_git_branch,
    context_version,
    context_agent_name,
    context_is_sidechain,
    context_is_api_error_message,
    context_is_synthetic,
    input_tokens,
    output_tokens,
    cache_read_input_tokens,
    cache_creation_input_tokens,
    cache_creation_ephemeral_5m_input_tokens,
    cache_creation_ephemeral_1h_input_tokens,
    reasoning_output_tokens,
    reported_total_tokens,
    extra_total_tokens,
    web_search_requests,
    cost_amount_nanos_usd,
    cost_source,
    cost_pricing_model,
    cost_pricing_version,
    cost_pricing_effective_date,
    identity_confidence,
    timestamp_confidence,
    cost_confidence,
    machine_id
) VALUES (
    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10,
    ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20,
    ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30,
    ?31, ?32, ?33, ?34, ?35, ?36, ?37, ?38, ?39, ?40,
    ?41, ?42, ?43, ?44, ?45, ?46, ?47, ?48, ?49, ?50,
    ?51, ?52, ?53, ?54, ?55, ?56, ?57, ?58, ?59, ?60,
    ?61, ?62, ?63, ?64, ?65, ?66, ?67, ?68,
    COALESCE(?69, (SELECT machine_id FROM machine))
)
ON CONFLICT(id) DO UPDATE SET
    dedup_scope = excluded.dedup_scope,
    dedup_agent = excluded.dedup_agent,
    dedup_provider = excluded.dedup_provider,
    stable_key_kind = excluded.stable_key_kind,
    stable_message_id = excluded.stable_message_id,
    stable_request_id = excluded.stable_request_id,
    stable_upstream_session_id = excluded.stable_upstream_session_id,
    stable_model = excluded.stable_model,
    stable_input_tokens = excluded.stable_input_tokens,
    stable_cached_input_tokens = excluded.stable_cached_input_tokens,
    stable_output_tokens = excluded.stable_output_tokens,
    stable_reasoning_output_tokens = excluded.stable_reasoning_output_tokens,
    stable_event_uid = excluded.stable_event_uid,
    stable_source_fingerprint = excluded.stable_source_fingerprint,
    stable_byte_offset = excluded.stable_byte_offset,
    stable_line_number = excluded.stable_line_number,
    stable_line_hash = excluded.stable_line_hash,
    observed_at = excluded.observed_at,
    source_kind = excluded.source_kind,
    source_kind_other = excluded.source_kind_other,
    source_path = excluded.source_path,
    source_path_hash = excluded.source_path_hash,
    source_root_kind = excluded.source_root_kind,
    source_byte_offset = excluded.source_byte_offset,
    source_byte_len = excluded.source_byte_len,
    source_line_number = excluded.source_line_number,
    source_line_hash = excluded.source_line_hash,
    source_parser_version = excluded.source_parser_version,
    source_ingested_at = excluded.source_ingested_at,
    actor_agent = excluded.actor_agent,
    actor_display_name = excluded.actor_display_name,
    actor_provider = excluded.actor_provider,
    model_raw = excluded.model_raw,
    model_normalized = excluded.model_normalized,
    model_variant_kind = excluded.model_variant_kind,
    model_variant_value = excluded.model_variant_value,
    context_session_id = excluded.context_session_id,
    context_parent_session_id = excluded.context_parent_session_id,
    context_message_id = excluded.context_message_id,
    context_request_id = excluded.context_request_id,
    context_turn_id = excluded.context_turn_id,
    context_cwd = excluded.context_cwd,
    context_project = excluded.context_project,
    context_git_branch = excluded.context_git_branch,
    context_version = excluded.context_version,
    context_agent_name = excluded.context_agent_name,
    context_is_sidechain = excluded.context_is_sidechain,
    context_is_api_error_message = excluded.context_is_api_error_message,
    context_is_synthetic = excluded.context_is_synthetic,
    input_tokens = excluded.input_tokens,
    output_tokens = excluded.output_tokens,
    cache_read_input_tokens = excluded.cache_read_input_tokens,
    cache_creation_input_tokens = excluded.cache_creation_input_tokens,
    cache_creation_ephemeral_5m_input_tokens = excluded.cache_creation_ephemeral_5m_input_tokens,
    cache_creation_ephemeral_1h_input_tokens = excluded.cache_creation_ephemeral_1h_input_tokens,
    reasoning_output_tokens = excluded.reasoning_output_tokens,
    reported_total_tokens = excluded.reported_total_tokens,
    extra_total_tokens = excluded.extra_total_tokens,
    web_search_requests = excluded.web_search_requests,
    cost_amount_nanos_usd = excluded.cost_amount_nanos_usd,
    cost_source = excluded.cost_source,
    cost_pricing_model = excluded.cost_pricing_model,
    cost_pricing_version = excluded.cost_pricing_version,
    cost_pricing_effective_date = excluded.cost_pricing_effective_date,
    identity_confidence = excluded.identity_confidence,
    timestamp_confidence = excluded.timestamp_confidence,
    cost_confidence = excluded.cost_confidence,
    updated_at = CURRENT_TIMESTAMP
"#;

const SELECT_USAGE_RECORD_COLUMNS: &str = r#"
SELECT
    id,
    dedup_scope,
    dedup_agent,
    dedup_provider,
    stable_key_kind,
    stable_message_id,
    stable_request_id,
    stable_upstream_session_id,
    stable_model,
    stable_input_tokens,
    stable_cached_input_tokens,
    stable_output_tokens,
    stable_reasoning_output_tokens,
    stable_event_uid,
    stable_source_fingerprint,
    stable_byte_offset,
    stable_line_number,
    stable_line_hash,
    observed_at,
    source_kind,
    source_kind_other,
    source_path,
    source_path_hash,
    source_root_kind,
    source_byte_offset,
    source_byte_len,
    source_line_number,
    source_line_hash,
    source_parser_version,
    source_ingested_at,
    actor_agent,
    actor_display_name,
    actor_provider,
    model_raw,
    model_normalized,
    model_variant_kind,
    model_variant_value,
    context_session_id,
    context_parent_session_id,
    context_message_id,
    context_request_id,
    context_turn_id,
    context_cwd,
    context_project,
    context_git_branch,
    context_version,
    context_agent_name,
    context_is_sidechain,
    context_is_api_error_message,
    context_is_synthetic,
    input_tokens,
    output_tokens,
    cache_read_input_tokens,
    cache_creation_input_tokens,
    cache_creation_ephemeral_5m_input_tokens,
    cache_creation_ephemeral_1h_input_tokens,
    reasoning_output_tokens,
    reported_total_tokens,
    extra_total_tokens,
    web_search_requests,
    cost_amount_nanos_usd,
    cost_source,
    cost_pricing_model,
    cost_pricing_version,
    cost_pricing_effective_date,
    identity_confidence,
    timestamp_confidence,
    cost_confidence
FROM usage_records
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_empty_database() {
        let store = UsageStore::open_memory().unwrap();

        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
        assert_eq!(store.usage_record_count().unwrap(), 0);
    }

    #[test]
    fn concurrent_opens_can_create_the_same_database() {
        let directory =
            std::env::temp_dir().join(format!("eltk-store-create-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();

        let errors = (0..40)
            .flat_map(|round| {
                let path = directory.join(format!("{round}.db"));
                let start = std::sync::Barrier::new(8);
                std::thread::scope(|scope| {
                    let opens = (0..8)
                        .map(|_| {
                            scope.spawn(|| {
                                start.wait();
                                UsageStore::open(&path).err()
                            })
                        })
                        .collect::<Vec<_>>();
                    opens
                        .into_iter()
                        .filter_map(|open| open.join().unwrap())
                        .collect::<Vec<_>>()
                })
            })
            .collect::<Vec<_>>();

        std::fs::remove_dir_all(&directory).unwrap();
        assert!(errors.is_empty(), "{} failed: {}", errors.len(), errors[0]);
    }

    #[test]
    fn upsert_round_trips_usage_record() {
        let mut store = UsageStore::open_memory().unwrap();
        let record = full_usage_record("msg_1", "req_1", "2026-06-12T12:00:00Z");

        let outcome = store.upsert_usage_record(&record).unwrap();
        let loaded = store.get_usage_record(&record.id).unwrap();

        assert_eq!(outcome, UpsertOutcome::Inserted);
        assert_eq!(loaded, Some(record));
    }

    #[test]
    fn repeated_upsert_replaces_child_rows() {
        let mut store = UsageStore::open_memory().unwrap();
        let mut record = full_usage_record("msg_1", "req_1", "2026-06-12T12:00:00Z");
        store.upsert_usage_record(&record).unwrap();

        record.usage.server_tools.other.clear();
        record
            .usage
            .server_tools
            .other
            .insert("new_tool".to_owned(), 2);
        record.quality.warnings = vec![RecordWarning::CalculatedCost];
        record.usage.tokens.output_tokens = 333;

        let outcome = store.upsert_usage_record(&record).unwrap();
        let loaded = store.get_usage_record(&record.id).unwrap().unwrap();

        assert_eq!(outcome, UpsertOutcome::Updated);
        assert_eq!(store.usage_record_count().unwrap(), 1);
        assert_eq!(loaded, record);
    }

    #[test]
    fn batch_upsert_counts_inserts_and_updates() {
        let mut store = UsageStore::open_memory().unwrap();
        let first = full_usage_record("msg_1", "req_1", "2026-06-12T12:00:00Z");
        let second = full_usage_record("msg_2", "req_2", "2026-06-12T12:05:00Z");
        store.upsert_usage_record(&first).unwrap();

        let mutation = store
            .upsert_usage_records(&[first.clone(), second.clone()])
            .unwrap();

        assert_eq!(
            mutation,
            StoreMutation {
                inserted: 1,
                updated: 1,
                removed: 0,
            }
        );
        assert_eq!(store.usage_record_count().unwrap(), 2);
    }

    #[test]
    fn list_usage_records_orders_by_observed_time_then_id() {
        let mut store = UsageStore::open_memory().unwrap();
        let later = full_usage_record("msg_later", "req_later", "2026-06-12T12:10:00Z");
        let earlier = full_usage_record("msg_earlier", "req_earlier", "2026-06-12T12:00:00Z");
        store
            .upsert_usage_records(&[later.clone(), earlier.clone()])
            .unwrap();

        let records = store.list_usage_records().unwrap();

        assert_eq!(
            records.iter().map(|record| &record.id).collect::<Vec<_>>(),
            vec![&earlier.id, &later.id]
        );
    }

    #[test]
    fn rejects_record_with_mismatched_id() {
        let mut store = UsageStore::open_memory().unwrap();
        let mut record = full_usage_record("msg_1", "req_1", "2026-06-12T12:00:00Z");
        record.id = UsageRecordId::from("ur_wrong");

        let error = store.upsert_usage_record(&record).unwrap_err();

        assert!(matches!(error, StoreError::InvalidRecordId { .. }));
    }

    #[test]
    fn rejects_token_values_outside_sqlite_integer_range() {
        let mut store = UsageStore::open_memory().unwrap();
        let mut record = full_usage_record("msg_1", "req_1", "2026-06-12T12:00:00Z");
        record.usage.tokens.input_tokens = i64::MAX as u64 + 1;

        let error = store.upsert_usage_record(&record).unwrap_err();

        assert!(matches!(
            error,
            StoreError::IntegerOutOfRange {
                field: "usage.input_tokens",
                ..
            }
        ));
    }

    #[test]
    fn round_trips_other_stable_key_variants() {
        let mut store = UsageStore::open_memory().unwrap();
        let records = vec![
            usage_record_with_stable_key(
                "2026-06-12T12:00:00Z",
                StableUsageKey::ClaudeMessageOnly {
                    message_id: "msg_only".to_owned(),
                },
            ),
            usage_record_with_stable_key(
                "2026-06-12T12:01:00Z",
                StableUsageKey::CodexTokenTotal {
                    upstream_session_id: "session_codex".to_owned(),
                    model: "gpt-test".to_owned(),
                    input_tokens: 10,
                    cached_input_tokens: 3,
                    output_tokens: 4,
                    reasoning_output_tokens: 2,
                },
            ),
            usage_record_with_stable_key(
                "2026-06-12T12:02:00Z",
                StableUsageKey::AdapterEventUid {
                    event_uid: "event_1".to_owned(),
                },
            ),
            usage_record_with_stable_key(
                "2026-06-12T12:03:00Z",
                StableUsageKey::SourceFallback {
                    source_fingerprint: "fingerprint".to_owned(),
                    byte_offset: Some(9),
                    line_number: Some(3),
                    line_hash: "line_hash".to_owned(),
                },
            ),
        ];

        store.upsert_usage_records(&records).unwrap();

        assert_eq!(store.list_usage_records().unwrap(), records);
    }

    #[test]
    fn upgrades_version_one_database_without_losing_records() {
        let record = full_usage_record("msg_1", "req_1", "2026-06-12T12:00:00Z");
        let mut store = UsageStore::open_memory().unwrap();
        store.upsert_usage_record(&record).unwrap();
        let mut connection = store.connection;
        connection
            .execute_batch(
                "DROP TABLE machine;
                 ALTER TABLE usage_records DROP COLUMN machine_id;
                 DROP TABLE source_cursors;
                 DROP INDEX usage_records_context_message_id_idx;
                 PRAGMA user_version = 1;",
            )
            .unwrap();

        migrate(&mut connection).unwrap();
        migrate(&mut connection).unwrap();

        let store = UsageStore { connection };
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
        assert_eq!(store.list_usage_records().unwrap(), vec![record.clone()]);
        assert_eq!(
            recorded_by(&store, &record),
            Some(store.machine_id().unwrap())
        );
        assert_eq!(
            store
                .source_cursor(&AgentId::claude_code(), Path::new("a.jsonl"))
                .unwrap(),
            None
        );
    }

    #[test]
    fn each_database_gets_its_own_random_machine_id() {
        let ids = (0..64)
            .map(|_| UsageStore::open_memory().unwrap().machine_id().unwrap())
            .collect::<BTreeSet<_>>();

        assert_eq!(ids.len(), 64);
        for id in ids {
            assert_eq!(id.len(), 36, "{id}");
            for (index, character) in id.char_indices() {
                let valid = match index {
                    8 | 13 | 18 | 23 => character == '-',
                    14 => character == '4',
                    19 => matches!(character, '8' | '9' | 'a' | 'b'),
                    _ => matches!(character, '0'..='9' | 'a'..='f'),
                };
                assert!(valid, "{id}");
            }
        }
    }

    #[test]
    fn updates_keep_the_machine_that_recorded_a_row() {
        let mut store = UsageStore::open_memory().unwrap();
        let mut record = full_usage_record("msg_1", "req_1", "2026-06-12T12:00:00Z");
        store.upsert_usage_record(&record).unwrap();
        assert_eq!(
            recorded_by(&store, &record),
            Some(store.machine_id().unwrap())
        );
        store
            .connection
            .execute("UPDATE usage_records SET machine_id = 'other'", [])
            .unwrap();

        record.usage.tokens.output_tokens += 1;
        store.upsert_usage_record(&record).unwrap();

        assert_eq!(recorded_by(&store, &record), Some("other".to_owned()));
    }

    fn recorded_by(store: &UsageStore, record: &UsageRecord) -> Option<String> {
        store
            .connection
            .query_row(
                "SELECT machine_id FROM usage_records WHERE id = ?1",
                [record.id.as_str()],
                |row| row.get(0),
            )
            .unwrap()
    }

    #[test]
    fn rejects_unknown_schema_versions() {
        for version in [-1, SCHEMA_VERSION + 1] {
            let mut connection = Connection::open_in_memory().unwrap();
            connection
                .pragma_update(None, "user_version", version)
                .unwrap();

            let error = migrate(&mut connection).unwrap_err();

            assert!(
                matches!(error, StoreError::UnsupportedSchemaVersion(found) if found == version)
            );
        }
    }

    #[test]
    fn merge_saves_cursors_and_removes_dropped_records() {
        let agent = AgentId::claude_code();
        let mut store = UsageStore::open_memory().unwrap();
        let unrelated = full_usage_record("msg_2", "req_3", "2026-06-12T12:00:00Z");
        let dropped = full_usage_record("msg_1", "req_1", "2026-06-12T12:01:00Z");
        let kept = full_usage_record("msg_1", "req_2", "2026-06-12T12:02:00Z");
        store
            .upsert_usage_records(&[unrelated.clone(), dropped.clone()])
            .unwrap();
        let path = PathBuf::from("projects/example/session.jsonl");
        let cursor = SourceCursor {
            byte_offset: 120,
            line_number: 3,
            file_id: Some("42".to_owned()),
            checksum: "checksum".to_owned(),
            parser_version: "parser-v1".to_owned(),
        };

        let mutation = store
            .merge_usage_records(
                &agent,
                std::slice::from_ref(&kept),
                &BTreeMap::from([(path.clone(), cursor.clone())]),
                |records| {
                    assert_eq!(records, vec![dropped.clone(), kept.clone()]);
                    vec![kept.clone()]
                },
            )
            .unwrap();

        assert_eq!(
            mutation,
            StoreMutation {
                inserted: 1,
                updated: 0,
                removed: 1,
            }
        );
        assert_eq!(store.list_usage_records().unwrap(), vec![unrelated, kept]);
        assert_eq!(store.source_cursor(&agent, &path).unwrap(), Some(cursor));
    }

    #[test]
    fn failed_merge_leaves_records_and_cursors_unchanged() {
        let agent = AgentId::claude_code();
        let mut store = UsageStore::open_memory().unwrap();
        let stored = full_usage_record("msg_1", "req_1", "2026-06-12T12:00:00Z");
        store.upsert_usage_record(&stored).unwrap();
        let new = full_usage_record("msg_2", "req_2", "2026-06-12T12:01:00Z");
        let path = PathBuf::from("a.jsonl");
        let cursor = SourceCursor {
            byte_offset: u64::MAX,
            line_number: 1,
            file_id: None,
            checksum: "checksum".to_owned(),
            parser_version: "parser-v1".to_owned(),
        };

        store
            .merge_usage_records(
                &agent,
                &[new],
                &BTreeMap::from([(path.clone(), cursor)]),
                |records| records,
            )
            .unwrap_err();

        assert_eq!(store.list_usage_records().unwrap(), vec![stored]);
        assert_eq!(store.source_cursor(&agent, &path).unwrap(), None);
    }

    #[test]
    fn merge_replaces_records_from_another_parser_version() {
        let mut store = UsageStore::open_memory().unwrap();
        let stored = full_usage_record("msg_1", "req_1", "2026-06-12T12:00:00Z");
        store.upsert_usage_record(&stored).unwrap();
        let mut reread = stored;
        reread.source.parser_version = "claude-jsonl-v2".to_owned();
        reread.usage.tokens.input_tokens = 1;

        let mutation = store
            .merge_usage_records(
                &AgentId::claude_code(),
                std::slice::from_ref(&reread),
                &BTreeMap::new(),
                |records| {
                    assert_eq!(records.len(), 1);
                    records
                },
            )
            .unwrap();

        assert_eq!(mutation.updated, 1);
        assert_eq!(store.list_usage_records().unwrap(), vec![reread]);
    }

    const PARSER: &str = "claude-jsonl-v1";

    fn exported(machine_id: &str, usage_record: &UsageRecord) -> ExportedRecord {
        ExportedRecord {
            machine_id: machine_id.to_owned(),
            usage_record: usage_record.clone(),
        }
    }

    #[test]
    fn import_keeps_each_records_machine_and_repeats_without_changes() {
        let mut store = UsageStore::open_memory().unwrap();
        let own_id = store.machine_id().unwrap();
        let records = [
            exported(
                "laptop",
                &full_usage_record("msg_1", "req_1", "2026-06-12T12:00:00Z"),
            ),
            exported(
                "desktop",
                &full_usage_record("msg_2", "req_2", "2026-06-12T12:01:00Z"),
            ),
        ];

        let first = store
            .import_usage_records(&records, PARSER, |records| records)
            .unwrap();
        assert_eq!(first.inserted, 2);
        assert_eq!(store.export_usage_records().unwrap(), records);
        assert_eq!(store.machine_id().unwrap(), own_id);

        let last_wins = |records: Vec<UsageRecord>| {
            records
                .into_iter()
                .map(|record| (record.id.clone(), record))
                .collect::<BTreeMap<_, _>>()
                .into_values()
                .collect()
        };
        let mut tied = records.clone();
        tied[0].usage_record.context.project = None;
        for repeated in [&records, &tied] {
            let mutation = store
                .import_usage_records(repeated, PARSER, last_wins)
                .unwrap();
            assert_eq!(mutation, StoreMutation::default());
        }
        assert_eq!(store.export_usage_records().unwrap(), records);
    }

    #[test]
    fn import_updates_keep_the_stored_machine() {
        let mut store = UsageStore::open_memory().unwrap();
        let mut record = full_usage_record("msg_1", "req_1", "2026-06-12T12:00:00Z");
        store.upsert_usage_record(&record).unwrap();
        record.usage.tokens.output_tokens += 1;

        let mutation = store
            .import_usage_records(&[exported("laptop", &record)], PARSER, |mut records| {
                records.truncate(1);
                records
            })
            .unwrap();

        assert_eq!(mutation.updated, 1);
        assert_eq!(
            store.export_usage_records().unwrap(),
            [exported(&store.machine_id().unwrap(), &record)]
        );
    }

    #[test]
    fn import_only_replaces_another_parser_version_with_the_current_one() {
        for (imported_version, replaces) in [("old", false), ("current", true)] {
            let mut store = UsageStore::open_memory().unwrap();
            let stored = full_usage_record("msg_1", "req_1", "2026-06-12T12:00:00Z");
            store.upsert_usage_record(&stored).unwrap();
            let mut imported = stored.clone();
            imported.source.parser_version = imported_version.to_owned();
            imported.usage.tokens.input_tokens = 1;

            store
                .import_usage_records(&[exported("laptop", &imported)], "current", |records| {
                    assert_eq!(records.len(), 1);
                    records
                })
                .unwrap();

            let expected = if replaces { imported } else { stored };
            assert_eq!(store.list_usage_records().unwrap(), [expected]);
        }
    }

    #[test]
    fn failed_import_changes_nothing() {
        let mut store = UsageStore::open_memory().unwrap();
        let good = full_usage_record("msg_1", "req_1", "2026-06-12T12:00:00Z");
        let mut bad = full_usage_record("msg_2", "req_2", "2026-06-12T12:01:00Z");
        bad.usage.extra_total_tokens = u64::MAX;

        store
            .import_usage_records(
                &[exported("laptop", &good), exported("laptop", &bad)],
                PARSER,
                |records| records,
            )
            .unwrap_err();

        assert_eq!(store.usage_record_count().unwrap(), 0);
    }

    pub(crate) fn full_usage_record(
        message_id: &str,
        request_id: &str,
        observed_at: &str,
    ) -> UsageRecord {
        let mut record = usage_record_with_stable_key(
            observed_at,
            StableUsageKey::ClaudeMessageRequest {
                message_id: message_id.to_owned(),
                request_id: request_id.to_owned(),
            },
        );
        record.context.message_id = Some(message_id.to_owned());
        record.context.request_id = Some(request_id.to_owned());
        record
    }

    pub(crate) fn usage_record_with_stable_key(
        observed_at: &str,
        stable_key: StableUsageKey,
    ) -> UsageRecord {
        UsageRecord::from_parts(UsageRecordParts {
            dedup: DedupIdentity::new(
                DedupScope::Global,
                AgentId::claude_code(),
                Some(ProviderId::anthropic()),
                stable_key,
            ),
            observed_at: Timestamp::from(observed_at),
            source: SourceProvenance {
                source_kind: SourceKind::Other("fixture".to_owned()),
                source_path: Some(PathBuf::from("projects/example/session.jsonl")),
                source_path_hash: "source-path-hash".to_owned(),
                root_kind: Some("claude_projects".to_owned()),
                byte_offset: Some(12),
                byte_len: Some(34),
                line_number: Some(2),
                line_hash: Some("line-hash".to_owned()),
                parser_version: "claude-jsonl-v1".to_owned(),
                ingested_at: Timestamp::from("2026-06-12T12:30:00Z"),
            },
            actor: UsageActor {
                agent: AgentId::claude_code(),
                agent_display_name: "Claude Code".to_owned(),
                provider: Some(ProviderId::anthropic()),
                model_raw: Some("claude-sonnet-4-20250514".to_owned()),
                model_normalized: Some("claude-sonnet-4-20250514".to_owned()),
                model_variant: Some(ModelVariant::Unknown("test_variant".to_owned())),
            },
            context: UsageContext {
                session_id: Some("session_123".to_owned()),
                parent_session_id: Some("parent_session".to_owned()),
                message_id: None,
                request_id: None,
                turn_id: Some("turn_1".to_owned()),
                cwd: Some("/workspace/project".to_owned()),
                project: Some("project".to_owned()),
                git_branch: Some("main".to_owned()),
                version: Some("1.2.3".to_owned()),
                agent_name: Some("agent".to_owned()),
                is_sidechain: true,
                is_api_error_message: true,
                is_synthetic: true,
            },
            usage: MeteredUsage {
                tokens: TokenUsage {
                    input_tokens: 10,
                    output_tokens: 20,
                    cache_read_input_tokens: 30,
                    cache_creation_input_tokens: 40,
                    cache_creation_ephemeral_5m_input_tokens: 15,
                    cache_creation_ephemeral_1h_input_tokens: 25,
                    reasoning_output_tokens: 50,
                },
                server_tools: ServerToolUsage {
                    web_search_requests: 2,
                    other: BTreeMap::from([
                        ("mcp_tool_requests".to_owned(), 4),
                        ("other_tool".to_owned(), 1),
                    ]),
                },
                reported_total_tokens: Some(155),
                extra_total_tokens: 5,
            },
            cost: CostInfo {
                amount_nanos_usd: Some(UsdNanos::from_micros(12_345)),
                source: CostSource::Calculated,
                pricing_model: Some("anthropic-fixture".to_owned()),
                pricing_version: Some("2026-06-12".to_owned()),
                pricing_effective_date: Some(CalendarDate::from("2026-06-12")),
            },
            quality: RecordQuality {
                identity_confidence: IdentityConfidence::Weak,
                timestamp_confidence: TimestampConfidence::Inferred,
                cost_confidence: CostConfidence::Calculated,
                warnings: vec![
                    RecordWarning::MissingMessageId,
                    RecordWarning::SourceTotalMismatch {
                        reported: 155,
                        computed: 150,
                    },
                    RecordWarning::Other("fixture warning".to_owned()),
                ],
            },
        })
    }
}
