//! The 数据库优化 tool: a database-level health check dialog with one-click maintenance.
//!
//! First engine: PostgreSQL. The driver returns a raw [`OptimizationSnapshot`]; this module turns
//! it into findings with built-in thresholds (pure functions, unit-tested below), renders the
//! modal dialog, and runs the selected maintenance statements sequentially. `DROP INDEX` /
//! `CREATE INDEX` findings are suggestions only and are never executed by the dialog.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use dbear_core::{
    DriverDialect, OptimizationIndexStats, OptimizationSnapshot, OptimizationTableStats,
};
use gpui_kit::component::WindowExt;
use gpui_kit::component::dialog::DialogButtonProps;

use super::backup::{format_count, format_hms};
use super::dialogs::DIALOG_ENTRANCE;
use super::*;

const VACUUM_DEAD_MIN: u64 = 1_000;
const VACUUM_DEAD_PERCENT: u64 = 10;
const VACUUM_FULL_DEAD_MIN: u64 = 10_000;
const VACUUM_FULL_DEAD_PERCENT: u64 = 30;
const STATS_MOD_MIN: u64 = 1_000;
const STATS_MOD_PERCENT: u64 = 10;
const STATS_NEVER_MIN_ROWS: u64 = 100;
const UNUSED_INDEX_MIN_BYTES: u64 = 1024 * 1024;
const LARGE_TABLE_MIN_BYTES: u64 = 10 * 1024 * 1024;
const LARGE_TABLE_MIN_SEQ_SCAN: u64 = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum FindingCategory {
    TableMaintenance,
    Statistics,
    IndexHealth,
    ScanBehavior,
}

impl FindingCategory {
    pub(crate) const ALL: [FindingCategory; 4] = [
        FindingCategory::TableMaintenance,
        FindingCategory::Statistics,
        FindingCategory::IndexHealth,
        FindingCategory::ScanBehavior,
    ];

    fn label_key(self) -> &'static str {
        match self {
            FindingCategory::TableMaintenance => "optimize.category.table",
            FindingCategory::Statistics => "optimize.category.stats",
            FindingCategory::IndexHealth => "optimize.category.index",
            FindingCategory::ScanBehavior => "optimize.category.scan",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FindingSeverity {
    High,
    Warning,
    Info,
}

impl FindingSeverity {
    fn rank(self) -> u8 {
        match self {
            FindingSeverity::High => 0,
            FindingSeverity::Warning => 1,
            FindingSeverity::Info => 2,
        }
    }

    fn label_key(self) -> &'static str {
        match self {
            FindingSeverity::High => "optimize.severity.high",
            FindingSeverity::Warning => "optimize.severity.warning",
            FindingSeverity::Info => "optimize.severity.info",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FindingKind {
    DeadTuples,
    SevereBloat,
    StaleStats,
    InvalidIndex,
    UnusedIndex,
    DuplicateIndex,
    MissingForeignKeyIndex,
    LargeSequentialScan,
}

impl FindingKind {
    fn key(self) -> &'static str {
        match self {
            FindingKind::DeadTuples => "dead_tuples",
            FindingKind::SevereBloat => "severe_bloat",
            FindingKind::StaleStats => "stale_stats",
            FindingKind::InvalidIndex => "invalid_index",
            FindingKind::UnusedIndex => "unused_index",
            FindingKind::DuplicateIndex => "duplicate_index",
            FindingKind::MissingForeignKeyIndex => "missing_fk_index",
            FindingKind::LargeSequentialScan => "large_seq_scan",
        }
    }

    fn category(self) -> FindingCategory {
        match self {
            FindingKind::DeadTuples | FindingKind::SevereBloat => FindingCategory::TableMaintenance,
            FindingKind::StaleStats => FindingCategory::Statistics,
            FindingKind::InvalidIndex
            | FindingKind::UnusedIndex
            | FindingKind::DuplicateIndex
            | FindingKind::MissingForeignKeyIndex => FindingCategory::IndexHealth,
            FindingKind::LargeSequentialScan => FindingCategory::ScanBehavior,
        }
    }

    fn severity(self) -> FindingSeverity {
        match self {
            FindingKind::SevereBloat | FindingKind::InvalidIndex => FindingSeverity::High,
            FindingKind::DeadTuples
            | FindingKind::StaleStats
            | FindingKind::DuplicateIndex
            | FindingKind::MissingForeignKeyIndex => FindingSeverity::Warning,
            FindingKind::UnusedIndex | FindingKind::LargeSequentialScan => FindingSeverity::Info,
        }
    }

    fn title_key(self) -> &'static str {
        match self {
            FindingKind::DeadTuples => "optimize.finding.dead_tuples.title",
            FindingKind::SevereBloat => "optimize.finding.severe_bloat.title",
            FindingKind::StaleStats => "optimize.finding.stale_stats.title",
            FindingKind::InvalidIndex => "optimize.finding.invalid_index.title",
            FindingKind::UnusedIndex => "optimize.finding.unused_index.title",
            FindingKind::DuplicateIndex => "optimize.finding.duplicate_index.title",
            FindingKind::MissingForeignKeyIndex => "optimize.finding.missing_fk_index.title",
            FindingKind::LargeSequentialScan => "optimize.finding.large_seq_scan.title",
        }
    }
}

/// One maintenance statement the tool may execute (after explicit confirmation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SuggestedAction {
    Vacuum { schema: String, table: String },
    VacuumFull { schema: String, table: String },
    Analyze { schema: String, table: String },
    ReindexIndex { schema: String, index: String },
}

impl SuggestedAction {
    pub(crate) fn sql(&self) -> String {
        match self {
            SuggestedAction::Vacuum { schema, table } => {
                format!("VACUUM {}", qualified(schema, table))
            }
            SuggestedAction::VacuumFull { schema, table } => {
                // Plain VACUUM FULL leaves `pg_stat_user_tables.n_dead_tup` untouched until the
                // next ANALYZE; combine them so the follow-up rescan sees the table cleaned up.
                format!("VACUUM (FULL, ANALYZE) {}", qualified(schema, table))
            }
            SuggestedAction::Analyze { schema, table } => {
                format!("ANALYZE {}", qualified(schema, table))
            }
            SuggestedAction::ReindexIndex { schema, index } => {
                format!("REINDEX INDEX {}", qualified(schema, index))
            }
        }
    }

    /// Whether the statement takes a heavy/exclusive lock worth an extra warning.
    pub(crate) fn is_heavy(&self) -> bool {
        matches!(
            self,
            SuggestedAction::VacuumFull { .. } | SuggestedAction::ReindexIndex { .. }
        )
    }
}

#[derive(Debug, Clone)]
pub(crate) struct OptimizationFinding {
    pub key: String,
    pub category: FindingCategory,
    pub severity: FindingSeverity,
    pub kind: FindingKind,
    pub schema: String,
    pub table: String,
    pub object: String,
    pub detail: String,
    /// Executable maintenance action; `None` for suggestion-only / informational findings.
    pub action: Option<SuggestedAction>,
    /// SQL shown for suggestion-only findings (never executed by 执行选中).
    pub suggestion_sql: Option<String>,
    pub default_selected: bool,
    pub warning_lock: bool,
}

impl OptimizationFinding {
    /// The SQL shown for this finding (executable action or suggestion).
    pub(crate) fn sql(&self) -> Option<String> {
        self.action
            .as_ref()
            .map(SuggestedAction::sql)
            .or_else(|| self.suggestion_sql.clone())
    }

    pub(crate) fn selectable(&self) -> bool {
        self.action.is_some() || self.suggestion_sql.is_some()
    }

    pub(crate) fn suggestion_only(&self) -> bool {
        self.action.is_none() && self.suggestion_sql.is_some()
    }
}

/// A PostgreSQL identifier quoted for SQL (`"` inside the name is doubled).
fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn qualified(schema: &str, name: &str) -> String {
    format!("{}.{}", quote_ident(schema), quote_ident(name))
}

fn share(part: u64, whole: u64) -> f64 {
    if whole == 0 {
        0.0
    } else {
        part as f64 / whole as f64
    }
}

fn at_least_percent(part: u64, whole: u64, percent: u64) -> bool {
    whole > 0 && (part as u128) * 100 >= (whole as u128) * (percent as u128)
}

pub(crate) fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let value = bytes as f64;
    if value >= GB {
        format!("{:.2} GB", value / GB)
    } else if value >= MB {
        format!("{:.1} MB", value / MB)
    } else if value >= KB {
        format!("{:.1} KB", value / KB)
    } else {
        format!("{bytes} B")
    }
}

fn format_percent(ratio: f64) -> String {
    format!("{:.1}%", ratio * 100.0)
}

fn format_rows(value: u64) -> String {
    format_count(value as usize)
}

/// Per-schema table/index counts and total table bytes for the dialog overview.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SchemaSummary {
    pub tables: usize,
    pub indexes: usize,
    pub bytes: u64,
}

pub(crate) fn schema_summaries(snapshot: &OptimizationSnapshot) -> BTreeMap<String, SchemaSummary> {
    let mut summaries: BTreeMap<String, SchemaSummary> = BTreeMap::new();
    for table in &snapshot.tables {
        let entry = summaries.entry(table.schema.clone()).or_default();
        entry.tables += 1;
        entry.bytes = entry.bytes.saturating_add(table.total_bytes);
    }
    for index in &snapshot.indexes {
        let entry = summaries.entry(index.schema.clone()).or_default();
        entry.indexes += 1;
    }
    summaries
}

/// Turn a raw snapshot into findings, sorted by category, severity and object name.
pub(crate) fn analyze_snapshot(snapshot: &OptimizationSnapshot) -> Vec<OptimizationFinding> {
    let mut findings = Vec::new();
    let stats_reset = snapshot
        .stats_reset
        .clone()
        .unwrap_or_else(|| t!("optimize.unknown").to_string());

    for table in &snapshot.tables {
        analyze_table(table, &mut findings);
    }

    // Duplicate indexes first so an index flagged as a duplicate is not also suggested as unused.
    let duplicate_names = analyze_duplicate_indexes(snapshot, &mut findings);
    for index in &snapshot.indexes {
        analyze_single_index(index, &stats_reset, &duplicate_names, &mut findings);
    }
    analyze_foreign_keys(snapshot, &mut findings);

    findings.sort_by(|left, right| {
        (
            left.category,
            left.severity.rank(),
            &left.schema,
            &left.table,
            &left.object,
            left.kind.key(),
        )
            .cmp(&(
                right.category,
                right.severity.rank(),
                &right.schema,
                &right.table,
                &right.object,
                right.kind.key(),
            ))
    });
    findings
}

fn analyze_table(table: &OptimizationTableStats, findings: &mut Vec<OptimizationFinding>) {
    let total_tuples = table.live_tuples.saturating_add(table.dead_tuples);
    let dead_ratio = share(table.dead_tuples, total_tuples);

    if table.dead_tuples >= VACUUM_FULL_DEAD_MIN
        && at_least_percent(table.dead_tuples, total_tuples, VACUUM_FULL_DEAD_PERCENT)
    {
        findings.push(OptimizationFinding {
            key: format!(
                "{}:{}:{}",
                FindingKind::SevereBloat.key(),
                table.schema,
                table.table
            ),
            category: FindingKind::SevereBloat.category(),
            severity: FindingKind::SevereBloat.severity(),
            kind: FindingKind::SevereBloat,
            schema: table.schema.clone(),
            table: table.table.clone(),
            object: format!("{}.{}", table.schema, table.table),
            detail: t!(
                "optimize.finding.severe_bloat.evidence",
                dead = format_rows(table.dead_tuples),
                ratio = format_percent(dead_ratio),
                size = format_bytes(table.table_bytes)
            )
            .to_string(),
            action: Some(SuggestedAction::VacuumFull {
                schema: table.schema.clone(),
                table: table.table.clone(),
            }),
            suggestion_sql: None,
            default_selected: false,
            warning_lock: true,
        });
    } else if table.dead_tuples >= VACUUM_DEAD_MIN
        && at_least_percent(table.dead_tuples, total_tuples, VACUUM_DEAD_PERCENT)
    {
        findings.push(OptimizationFinding {
            key: format!(
                "{}:{}:{}",
                FindingKind::DeadTuples.key(),
                table.schema,
                table.table
            ),
            category: FindingKind::DeadTuples.category(),
            severity: FindingKind::DeadTuples.severity(),
            kind: FindingKind::DeadTuples,
            schema: table.schema.clone(),
            table: table.table.clone(),
            object: format!("{}.{}", table.schema, table.table),
            detail: t!(
                "optimize.finding.dead_tuples.evidence",
                dead = format_rows(table.dead_tuples),
                ratio = format_percent(dead_ratio),
                live = format_rows(table.live_tuples),
                size = format_bytes(table.table_bytes)
            )
            .to_string(),
            action: Some(SuggestedAction::Vacuum {
                schema: table.schema.clone(),
                table: table.table.clone(),
            }),
            suggestion_sql: None,
            default_selected: true,
            warning_lock: false,
        });
    }

    let never_analyzed = table.last_analyze.is_none()
        && table.last_autoanalyze.is_none()
        && total_tuples >= STATS_NEVER_MIN_ROWS;
    let stats_stale = table.mod_since_analyze >= STATS_MOD_MIN
        && at_least_percent(table.mod_since_analyze, total_tuples, STATS_MOD_PERCENT);
    if never_analyzed || stats_stale {
        let detail = if never_analyzed {
            t!(
                "optimize.finding.stale_stats.evidence_never",
                rows = format_rows(total_tuples)
            )
            .to_string()
        } else {
            let last = table
                .last_analyze
                .as_deref()
                .or(table.last_autoanalyze.as_deref())
                .unwrap_or("?")
                .to_string();
            t!(
                "optimize.finding.stale_stats.evidence_modified",
                modified = format_rows(table.mod_since_analyze),
                ratio = format_percent(share(table.mod_since_analyze, total_tuples)),
                last = last
            )
            .to_string()
        };
        findings.push(OptimizationFinding {
            key: format!(
                "{}:{}:{}",
                FindingKind::StaleStats.key(),
                table.schema,
                table.table
            ),
            category: FindingKind::StaleStats.category(),
            severity: FindingKind::StaleStats.severity(),
            kind: FindingKind::StaleStats,
            schema: table.schema.clone(),
            table: table.table.clone(),
            object: format!("{}.{}", table.schema, table.table),
            detail,
            action: Some(SuggestedAction::Analyze {
                schema: table.schema.clone(),
                table: table.table.clone(),
            }),
            suggestion_sql: None,
            default_selected: true,
            warning_lock: false,
        });
    }

    if table.table_bytes >= LARGE_TABLE_MIN_BYTES
        && table.seq_scan >= LARGE_TABLE_MIN_SEQ_SCAN
        && table.seq_scan > table.idx_scan.saturating_mul(2)
    {
        findings.push(OptimizationFinding {
            key: format!(
                "{}:{}:{}",
                FindingKind::LargeSequentialScan.key(),
                table.schema,
                table.table
            ),
            category: FindingKind::LargeSequentialScan.category(),
            severity: FindingKind::LargeSequentialScan.severity(),
            kind: FindingKind::LargeSequentialScan,
            schema: table.schema.clone(),
            table: table.table.clone(),
            object: format!("{}.{}", table.schema, table.table),
            detail: t!(
                "optimize.finding.large_seq_scan.evidence",
                size = format_bytes(table.table_bytes),
                seq = format_rows(table.seq_scan),
                idx = format_rows(table.idx_scan)
            )
            .to_string(),
            action: None,
            suggestion_sql: None,
            default_selected: false,
            warning_lock: false,
        });
    }
}

fn analyze_single_index(
    index: &OptimizationIndexStats,
    stats_reset: &str,
    duplicate_names: &BTreeSet<String>,
    findings: &mut Vec<OptimizationFinding>,
) {
    let object = format!("{}.{}.{}", index.schema, index.table, index.index);
    if !index.is_valid || !index.is_ready {
        findings.push(OptimizationFinding {
            key: format!(
                "{}:{}:{}:{}",
                FindingKind::InvalidIndex.key(),
                index.schema,
                index.table,
                index.index
            ),
            category: FindingKind::InvalidIndex.category(),
            severity: FindingKind::InvalidIndex.severity(),
            kind: FindingKind::InvalidIndex,
            schema: index.schema.clone(),
            table: index.table.clone(),
            object,
            detail: t!(
                "optimize.finding.invalid_index.evidence",
                valid = index.is_valid,
                ready = index.is_ready,
                size = format_bytes(index.index_bytes)
            )
            .to_string(),
            action: Some(SuggestedAction::ReindexIndex {
                schema: index.schema.clone(),
                index: index.index.clone(),
            }),
            suggestion_sql: None,
            default_selected: true,
            warning_lock: false,
        });
        return;
    }

    let index_key = format!("{}:{}:{}", index.schema, index.table, index.index);
    if index.idx_scan == 0
        && index.index_bytes >= UNUSED_INDEX_MIN_BYTES
        && !index.is_unique
        && !index.is_primary
        && index.constraint_name.is_empty()
        && !duplicate_names.contains(&index_key)
    {
        findings.push(OptimizationFinding {
            key: format!(
                "{}:{}:{}:{}",
                FindingKind::UnusedIndex.key(),
                index.schema,
                index.table,
                index.index
            ),
            category: FindingKind::UnusedIndex.category(),
            severity: FindingKind::UnusedIndex.severity(),
            kind: FindingKind::UnusedIndex,
            schema: index.schema.clone(),
            table: index.table.clone(),
            object,
            detail: t!(
                "optimize.finding.unused_index.evidence",
                size = format_bytes(index.index_bytes),
                reset = stats_reset
            )
            .to_string(),
            action: None,
            suggestion_sql: Some(format!(
                "DROP INDEX {}",
                qualified(&index.schema, &index.index)
            )),
            default_selected: false,
            warning_lock: false,
        });
    }
}

fn index_preference(index: &OptimizationIndexStats) -> u8 {
    if index.is_primary {
        0
    } else if !index.constraint_name.is_empty() {
        1
    } else if index.is_unique {
        2
    } else {
        3
    }
}

fn index_signature(index: &OptimizationIndexStats) -> String {
    let keys = index
        .key_columns
        .iter()
        .map(|column| {
            format!(
                "{}\u{1f}{}\u{1f}{}",
                column.name, column.descending, column.operator_class
            )
        })
        .collect::<Vec<_>>()
        .join("\u{1e}");
    format!(
        "{}\u{1d}{}\u{1d}{}\u{1d}{}",
        keys,
        index.include_columns.join("\u{1e}"),
        index.predicate,
        index.access_method
    )
}

/// Detect exact duplicate valid indexes; returns the `schema:table:index` keys suggested for drop.
fn analyze_duplicate_indexes(
    snapshot: &OptimizationSnapshot,
    findings: &mut Vec<OptimizationFinding>,
) -> BTreeSet<String> {
    let mut groups: BTreeMap<String, Vec<&OptimizationIndexStats>> = BTreeMap::new();
    for index in &snapshot.indexes {
        if !index.is_valid
            || !index.is_ready
            || index.has_expression
            || index.key_columns.is_empty()
        {
            continue;
        }
        let group_key = format!(
            "{}\u{1d}{}\u{1d}{}",
            index.schema,
            index.table,
            index_signature(index)
        );
        groups.entry(group_key).or_default().push(index);
    }
    let mut flagged = BTreeSet::new();
    for group in groups.values() {
        if group.len() < 2 {
            continue;
        }
        let Some(keeper) = group.iter().min_by(|left, right| {
            index_preference(left)
                .cmp(&index_preference(right))
                .then_with(|| left.index.cmp(&right.index))
        }) else {
            continue;
        };
        for index in group {
            if index.index == keeper.index {
                continue;
            }
            flagged.insert(format!("{}:{}:{}", index.schema, index.table, index.index));
            findings.push(OptimizationFinding {
                key: format!(
                    "{}:{}:{}:{}",
                    FindingKind::DuplicateIndex.key(),
                    index.schema,
                    index.table,
                    index.index
                ),
                category: FindingKind::DuplicateIndex.category(),
                severity: FindingKind::DuplicateIndex.severity(),
                kind: FindingKind::DuplicateIndex,
                schema: index.schema.clone(),
                table: index.table.clone(),
                object: format!("{}.{}.{}", index.schema, index.table, index.index),
                detail: t!(
                    "optimize.finding.duplicate_index.evidence",
                    keeper = qualified(&keeper.schema, &keeper.index),
                    size = format_bytes(index.index_bytes)
                )
                .to_string(),
                action: None,
                suggestion_sql: Some(format!(
                    "DROP INDEX {}",
                    qualified(&index.schema, &index.index)
                )),
                default_selected: false,
                warning_lock: false,
            });
        }
    }
    flagged
}

fn index_supports_foreign_key(index: &OptimizationIndexStats, columns: &[String]) -> bool {
    if !index.is_valid || !index.is_ready || !index.predicate.is_empty() {
        return false;
    }
    if index.key_columns.len() < columns.len() {
        return false;
    }
    index
        .key_columns
        .iter()
        .zip(columns)
        .all(|(key, column)| !key.name.is_empty() && key.name == *column)
}

fn analyze_foreign_keys(snapshot: &OptimizationSnapshot, findings: &mut Vec<OptimizationFinding>) {
    let mut by_table: BTreeMap<(&str, &str), Vec<&OptimizationIndexStats>> = BTreeMap::new();
    for index in &snapshot.indexes {
        by_table
            .entry((index.schema.as_str(), index.table.as_str()))
            .or_default()
            .push(index);
    }
    for foreign_key in &snapshot.foreign_keys {
        if foreign_key.columns.is_empty() {
            continue;
        }
        let indexes = by_table
            .get(&(foreign_key.schema.as_str(), foreign_key.table.as_str()))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if indexes
            .iter()
            .any(|index| index_supports_foreign_key(index, &foreign_key.columns))
        {
            continue;
        }
        let columns_sql = foreign_key
            .columns
            .iter()
            .map(|column| quote_ident(column))
            .collect::<Vec<_>>()
            .join(", ");
        let columns_text = foreign_key.columns.join(", ");
        findings.push(OptimizationFinding {
            key: format!(
                "{}:{}:{}:{}",
                FindingKind::MissingForeignKeyIndex.key(),
                foreign_key.schema,
                foreign_key.table,
                foreign_key.constraint_name
            ),
            category: FindingKind::MissingForeignKeyIndex.category(),
            severity: FindingKind::MissingForeignKeyIndex.severity(),
            kind: FindingKind::MissingForeignKeyIndex,
            schema: foreign_key.schema.clone(),
            table: foreign_key.table.clone(),
            object: format!("{}.{}", foreign_key.schema, foreign_key.table),
            detail: t!(
                "optimize.finding.missing_fk_index.evidence",
                constraint = foreign_key.constraint_name,
                columns = columns_text
            )
            .to_string(),
            action: None,
            suggestion_sql: Some(format!(
                "CREATE INDEX ON {} ({})",
                qualified(&foreign_key.schema, &foreign_key.table),
                columns_sql
            )),
            default_selected: false,
            warning_lock: false,
        });
    }
}

/// The findings visible under the dialog's schema filter, in display order.
pub(crate) fn visible_findings<'a>(
    findings: &'a [OptimizationFinding],
    selected_schemas: &BTreeSet<String>,
) -> Vec<&'a OptimizationFinding> {
    findings
        .iter()
        .filter(|finding| selected_schemas.contains(&finding.schema))
        .collect()
}

/// The visible, checked findings that have an executable maintenance action.
pub(crate) fn selected_executable_actions(
    findings: &[OptimizationFinding],
    selected_schemas: &BTreeSet<String>,
    selected: &BTreeSet<String>,
) -> Vec<SuggestedAction> {
    visible_findings(findings, selected_schemas)
        .into_iter()
        .filter(|finding| selected.contains(&finding.key))
        .filter_map(|finding| finding.action.clone())
        .collect()
}

/// The SQL script for every visible, checked finding that carries SQL (executable or suggestion).
pub(crate) fn selected_sql_script(
    findings: &[OptimizationFinding],
    selected_schemas: &BTreeSet<String>,
    selected: &BTreeSet<String>,
) -> Option<String> {
    let parts: Vec<String> = visible_findings(findings, selected_schemas)
        .into_iter()
        .filter(|finding| selected.contains(&finding.key))
        .filter_map(OptimizationFinding::sql)
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(format!("{};", parts.join(";\n")))
    }
}

#[derive(Debug, Clone)]
pub(crate) struct OptimizeExecution {
    pub actions: Vec<SuggestedAction>,
    pub done: usize,
    pub success: usize,
    pub failed: usize,
    pub cancel_requested: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct OptimizeExecutionReport {
    pub success: usize,
    pub failed: usize,
    pub cancelled: bool,
    pub elapsed: Duration,
}

/// The modal dialog state kept on [`AppView`].
pub(crate) struct OptimizeDialog {
    pub connection_index: usize,
    pub database_index: usize,
    pub database: String,
    /// Generation id: async scan/execution results from an older dialog are ignored.
    pub token: u64,
    pub scanning: bool,
    /// Whether at least one scan has completed (or failed): distinguishes initial scanning from a
    /// rescan that keeps the old results visible.
    pub scanned: bool,
    pub schemas: Vec<String>,
    pub selected_schemas: BTreeSet<String>,
    pub summaries: BTreeMap<String, SchemaSummary>,
    pub findings: Vec<OptimizationFinding>,
    /// Checked finding keys (visible or hidden by the schema filter).
    pub selected: BTreeSet<String>,
    pub confirming: Option<Vec<SuggestedAction>>,
    pub executing: Option<OptimizeExecution>,
    pub cancel: Arc<AtomicBool>,
    pub log: Vec<String>,
    pub log_scroll: ScrollHandle,
    pub report: Option<OptimizeExecutionReport>,
    pub scan_error: Option<String>,
}

impl OptimizeDialog {
    fn new(connection_index: usize, database_index: usize, database: String, token: u64) -> Self {
        Self {
            connection_index,
            database_index,
            database,
            token,
            scanning: false,
            scanned: false,
            schemas: Vec::new(),
            selected_schemas: BTreeSet::new(),
            summaries: BTreeMap::new(),
            findings: Vec::new(),
            selected: BTreeSet::new(),
            confirming: None,
            executing: None,
            cancel: Arc::new(AtomicBool::new(false)),
            log: Vec::new(),
            log_scroll: ScrollHandle::new(),
            report: None,
            scan_error: None,
        }
    }
}

impl AppView {
    /// Allocate a fresh generation id for a scan or a new dialog.
    fn next_optimize_token(&mut self) -> u64 {
        self.next_optimize_token = self.next_optimize_token.wrapping_add(1);
        self.next_optimize_token
    }

    /// The database context menu's 数据库优化… entry: open the dialog and start a scan.
    pub(super) fn open_optimize_database(
        &mut self,
        connection_index: usize,
        database_index: usize,
        cx: &mut Context<'_, Self>,
    ) {
        if self.driver_dialect(connection_index) != DriverDialect::Postgres {
            return;
        }
        let Some(database) = self.database_name(connection_index, database_index) else {
            return;
        };
        if self.connection_arc(connection_index).is_none() {
            self.error_dialog = Some(t!("optimize.not_connected").to_string());
            cx.notify();
            return;
        }
        let token = self.next_optimize_token();
        self.optimize_dialog = Some(OptimizeDialog::new(
            connection_index,
            database_index,
            database,
            token,
        ));
        self.start_optimize_scan(cx);
        cx.notify();
    }

    /// Start (or restart) the read-only snapshot scan. Keeps the previous findings visible while a
    /// rescan runs; a newer scan invalidates older results through the generation token.
    pub(super) fn start_optimize_scan(&mut self, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.optimize_dialog.as_ref() else {
            return;
        };
        if dialog.scanning || dialog.confirming.is_some() || dialog.executing.is_some() {
            return;
        }
        let connection_index = dialog.connection_index;
        let database = dialog.database.clone();
        let Some(connection) = self.connection_arc(connection_index) else {
            if let Some(dialog) = self.optimize_dialog.as_mut() {
                dialog.scanning = false;
                dialog.scanned = true;
                dialog.scan_error = Some(t!("optimize.not_connected").to_string());
            }
            cx.notify();
            return;
        };
        let token = self.next_optimize_token();
        if let Some(dialog) = self.optimize_dialog.as_mut() {
            dialog.token = token;
            dialog.scanning = true;
            dialog.scan_error = None;
        }
        cx.notify();
        let runtime = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let result = match runtime
                .spawn({
                    let connection = connection.clone();
                    let database = database.clone();
                    async move { connection.optimization_snapshot(&database).await }
                })
                .await
            {
                Ok(inner) => inner.map_err(|error| error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            let _ = this.update(cx, |app, cx| app.optimize_scan_finished(token, result, cx));
        })
        .detach();
    }

    fn optimize_scan_finished(
        &mut self,
        token: u64,
        result: std::result::Result<OptimizationSnapshot, String>,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(dialog) = self.optimize_dialog.as_mut() else {
            return;
        };
        if dialog.token != token {
            return;
        }
        dialog.scanning = false;
        match result {
            Ok(snapshot) => {
                let first_scan = !dialog.scanned;
                let summaries = schema_summaries(&snapshot);
                let schemas: Vec<String> = summaries.keys().cloned().collect();
                let selected_schemas: BTreeSet<String> = if first_scan {
                    schemas.iter().cloned().collect()
                } else {
                    let available: BTreeSet<&String> = schemas.iter().collect();
                    dialog
                        .selected_schemas
                        .iter()
                        .filter(|schema| available.contains(schema))
                        .cloned()
                        .collect()
                };
                let findings = analyze_snapshot(&snapshot);
                let selected = findings
                    .iter()
                    .filter(|finding| finding.default_selected)
                    .map(|finding| finding.key.clone())
                    .collect();
                dialog.schemas = schemas;
                dialog.selected_schemas = selected_schemas;
                dialog.summaries = summaries;
                dialog.findings = findings;
                dialog.selected = selected;
                dialog.scanned = true;
                dialog.scan_error = None;
                dialog.confirming = None;
                dialog.executing = None;
            }
            Err(error) => {
                dialog.scanned = true;
                dialog.scan_error = Some(error);
            }
        }
        cx.notify();
    }

    pub(super) fn cancel_optimize_scan(&mut self, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.optimize_dialog.as_ref() else {
            return;
        };
        if !dialog.scanning || dialog.confirming.is_some() || dialog.executing.is_some() {
            return;
        }
        // Invalidate the in-flight scan: its result no longer matches the dialog token.
        let token = self.next_optimize_token();
        if let Some(dialog) = self.optimize_dialog.as_mut() {
            dialog.token = token;
            dialog.scanning = false;
        }
        cx.notify();
    }

    pub(super) fn optimize_toggle_schema(
        &mut self,
        schema: Option<String>,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(dialog) = self.optimize_dialog.as_mut() else {
            return;
        };
        if dialog.executing.is_some() || dialog.confirming.is_some() {
            return;
        }
        match schema {
            None => {
                dialog.selected_schemas = dialog.schemas.iter().cloned().collect();
            }
            Some(schema) => {
                if !dialog.selected_schemas.remove(&schema) {
                    dialog.selected_schemas.insert(schema);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn optimize_toggle_finding(&mut self, key: String, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.optimize_dialog.as_mut() else {
            return;
        };
        if dialog.executing.is_some() || dialog.confirming.is_some() {
            return;
        }
        if !dialog.selected.remove(&key) {
            dialog.selected.insert(key);
        }
        cx.notify();
    }

    pub(super) fn optimize_execute_selected(&mut self, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.optimize_dialog.as_mut() else {
            return;
        };
        if dialog.scanning {
            return;
        }
        let actions = selected_executable_actions(
            &dialog.findings,
            &dialog.selected_schemas,
            &dialog.selected,
        );
        if actions.is_empty() {
            return;
        }
        dialog.confirming = Some(actions);
        cx.notify();
    }

    pub(super) fn optimize_confirm_back(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(dialog) = self.optimize_dialog.as_mut()
            && dialog.executing.is_none()
        {
            dialog.confirming = None;
            cx.notify();
        }
    }

    pub(super) fn optimize_confirm_run(&mut self, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.optimize_dialog.as_ref() else {
            return;
        };
        if dialog.confirming.is_none() {
            return;
        }
        let connection_index = dialog.connection_index;
        let database = dialog.database.clone();
        let token = dialog.token;
        let Some(connection) = self.connection_arc(connection_index) else {
            if let Some(dialog) = self.optimize_dialog.as_mut() {
                dialog.confirming = None;
                dialog.scan_error = Some(t!("optimize.not_connected").to_string());
            }
            cx.notify();
            return;
        };
        let Some(dialog) = self.optimize_dialog.as_mut() else {
            return;
        };
        let Some(actions) = dialog.confirming.take() else {
            return;
        };
        if actions.is_empty() {
            cx.notify();
            return;
        }
        dialog.executing = Some(OptimizeExecution {
            actions: actions.clone(),
            done: 0,
            success: 0,
            failed: 0,
            cancel_requested: false,
        });
        dialog.log.clear();
        dialog.report = None;
        dialog.cancel.store(false, Ordering::Relaxed);
        cx.notify();
        let runtime = self.runtime.clone();
        let cancel = dialog.cancel.clone();
        let started = Instant::now();
        cx.spawn(async move |this, cx| {
            let mut success = 0usize;
            let mut failed = 0usize;
            let mut cancelled = false;
            for (index, action) in actions.iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    cancelled = true;
                    break;
                }
                let sql = action.sql();
                let result = match runtime
                    .spawn({
                        let connection = connection.clone();
                        let database = database.clone();
                        let sql = sql.clone();
                        async move { connection.execute_query(Some(&database), &sql).await }
                    })
                    .await
                {
                    Ok(inner) => inner.map_err(|error| error.to_string()),
                    Err(error) => Err(error.to_string()),
                };
                let line = match result {
                    Ok(_) => {
                        success += 1;
                        t!("optimize.log.success", sql = sql).to_string()
                    }
                    Err(error) => {
                        failed += 1;
                        t!("optimize.log.failed", sql = sql, error = error).to_string()
                    }
                };
                let _ = this.update(cx, |app, cx| {
                    app.optimize_execution_step(token, index, success, failed, line, cx);
                });
            }
            let elapsed = started.elapsed();
            let _ = this.update(cx, |app, cx| {
                app.optimize_execution_finished(token, success, failed, cancelled, elapsed, cx);
            });
        })
        .detach();
    }

    fn optimize_execution_step(
        &mut self,
        token: u64,
        index: usize,
        success: usize,
        failed: usize,
        line: String,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(dialog) = self.optimize_dialog.as_mut() else {
            return;
        };
        if dialog.token != token || dialog.executing.is_none() {
            return;
        }
        if let Some(execution) = dialog.executing.as_mut() {
            execution.done = index + 1;
            execution.success = success;
            execution.failed = failed;
        }
        dialog.log.push(line);
        dialog.log_scroll.scroll_to_bottom();
        cx.notify();
    }

    fn optimize_execution_finished(
        &mut self,
        token: u64,
        success: usize,
        failed: usize,
        cancelled: bool,
        elapsed: Duration,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(dialog) = self.optimize_dialog.as_mut() else {
            return;
        };
        if dialog.token != token {
            return;
        }
        dialog.executing = None;
        dialog.confirming = None;
        dialog.report = Some(OptimizeExecutionReport {
            success,
            failed,
            cancelled,
            elapsed,
        });
        let time = format_hms(elapsed);
        let summary = if cancelled {
            t!(
                "optimize.exec_cancelled",
                success = success,
                failed = failed,
                time = time
            )
        } else {
            t!(
                "optimize.exec_done",
                success = success,
                failed = failed,
                time = time
            )
        };
        dialog.log.push(summary.to_string());
        dialog.log_scroll.scroll_to_bottom();
        cx.notify();
        // Refresh the database metrics after the maintenance run.
        self.start_optimize_scan(cx);
    }

    pub(super) fn optimize_cancel_execution(&mut self, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.optimize_dialog.as_mut() else {
            return;
        };
        let Some(execution) = dialog.executing.as_mut() else {
            return;
        };
        if !execution.cancel_requested {
            execution.cancel_requested = true;
            dialog.cancel.store(true, Ordering::Relaxed);
            cx.notify();
        }
    }

    pub(super) fn optimize_generate_sql(&mut self, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.optimize_dialog.as_ref() else {
            return;
        };
        if dialog.scanning || dialog.executing.is_some() || dialog.confirming.is_some() {
            return;
        }
        let Some(script) =
            selected_sql_script(&dialog.findings, &dialog.selected_schemas, &dialog.selected)
        else {
            return;
        };
        let connection_index = dialog.connection_index;
        let database = dialog.database.clone();
        if let Some(dialog) = self.optimize_dialog.take() {
            dialog.cancel.store(true, Ordering::Relaxed);
        }
        self.next_optimize_token();
        self.open_query_with(Some(connection_index), Some(database), None, cx);
        if let Some(tab) = self.queries.last_mut() {
            let length = script.len();
            tab.sql = script;
            tab.caret = length;
            tab.baseline = tab.sql.clone();
        }
        cx.notify();
    }

    pub(super) fn close_optimize_dialog(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(dialog) = self.optimize_dialog.take() {
            dialog.cancel.store(true, Ordering::Relaxed);
        }
        self.next_optimize_token();
        cx.notify();
    }

    /// Open the modal dialog (called from [`Self::sync_dialog`]); re-invoked by `Root` every frame
    /// so body and footer always read the live [`OptimizeDialog`] state.
    pub(super) fn open_optimize_dialog(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let app = cx.entity();
        window.open_dialog(cx, move |dialog, _window, cx| {
            let (title, footer) = app.update(cx, |app, cx| {
                let database = app
                    .optimize_dialog
                    .as_ref()
                    .map(|dialog| dialog.database.clone())
                    .unwrap_or_default();
                (
                    t!("optimize.title", database = database).to_string(),
                    app.optimize_dialog_footer(cx).into_any_element(),
                )
            });
            let content_app = app.clone();
            let ok_app = app.downgrade();
            let cancel_app = app.downgrade();
            let on_close = app.downgrade();
            dialog
                .entrance(DIALOG_ENTRANCE)
                .title(title)
                .w(px(960.0))
                .centered()
                .content(move |content, _window, cx| {
                    let body = content_app.update(cx, |app, cx| {
                        app.optimize_dialog_body(cx).into_any_element()
                    });
                    content.child(body)
                })
                .footer(footer)
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(t!("common.close").to_string())
                        .cancel_text(t!("common.close").to_string())
                        // Enter and Esc close the dialog without executing anything; running a
                        // maintenance statement always needs the explicit confirmation button.
                        .on_ok(move |_, _, cx| {
                            let _ = ok_app.update(cx, |app, cx| app.close_optimize_dialog(cx));
                            true
                        })
                        .on_cancel(move |_, _, cx| {
                            let _ = cancel_app.update(cx, |app, cx| app.close_optimize_dialog(cx));
                            true
                        }),
                )
                .on_close(move |_, _, cx| {
                    let _ = on_close.update(cx, |app, cx| app.close_optimize_dialog(cx));
                })
        });
    }

    fn optimize_dialog_body(&self, cx: &mut Context<'_, Self>) -> AnyElement {
        let theme = self.theme;
        let Some(dialog) = self.optimize_dialog.as_ref() else {
            return div().into_any_element();
        };
        if let Some(actions) = dialog.confirming.as_ref() {
            return optimize_confirm_body(actions, theme).into_any_element();
        }
        if let Some(execution) = dialog.executing.as_ref() {
            return optimize_executing_body(execution, &dialog.log, &dialog.log_scroll, theme)
                .into_any_element();
        }
        if !dialog.scanned {
            if dialog.scanning {
                return optimize_center_message(t!("optimize.scanning").to_string(), &theme)
                    .into_any_element();
            }
            return div()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .h(px(200.0))
                .w_full()
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(rgb(theme.text_muted))
                        .child(t!("optimize.idle_hint").to_string()),
                )
                .child(ui::button(
                    "optimize-start-scan",
                    t!("optimize.rescan").to_string(),
                    ButtonKind::Default,
                    theme,
                    cx.listener(|this, _event, _window, cx| this.start_optimize_scan(cx)),
                ))
                .into_any_element();
        }

        let visible = visible_findings(&dialog.findings, &dialog.selected_schemas);
        let summary_tables: usize = dialog
            .selected_schemas
            .iter()
            .filter_map(|schema| dialog.summaries.get(schema))
            .map(|summary| summary.tables)
            .sum();
        let summary_indexes: usize = dialog
            .selected_schemas
            .iter()
            .filter_map(|schema| dialog.summaries.get(schema))
            .map(|summary| summary.indexes)
            .sum();
        let summary_bytes: u64 = dialog
            .selected_schemas
            .iter()
            .filter_map(|schema| dialog.summaries.get(schema))
            .map(|summary| summary.bytes)
            .fold(0u64, u64::saturating_add);

        // Schema filter chips + rescan button.
        let all_active =
            !dialog.schemas.is_empty() && dialog.selected_schemas.len() == dialog.schemas.len();
        let mut chips = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_1()
            .flex_1()
            .min_w(px(0.0))
            .child(
                optimize_chip(
                    SharedString::from("optimize-schema-all"),
                    t!("optimize.schema_all").to_string(),
                    all_active,
                    theme,
                )
                .on_click(cx.listener(|this, _event, _window, cx| {
                    this.optimize_toggle_schema(None, cx);
                })),
            );
        for schema in &dialog.schemas {
            let active = dialog.selected_schemas.contains(schema);
            let toggle_schema = schema.clone();
            chips = chips.child(
                optimize_chip(
                    SharedString::from(format!("optimize-schema-{schema}")),
                    schema.clone(),
                    active,
                    theme,
                )
                .on_click(cx.listener(move |this, _event, _window, cx| {
                    this.optimize_toggle_schema(Some(toggle_schema.clone()), cx);
                })),
            );
        }
        let rescan_kind = if dialog.scanning {
            ButtonKind::Disabled
        } else {
            ButtonKind::Normal
        };
        let mut header = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .min_w(px(0.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .min_w(px(0.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(rgb(theme.text_muted))
                            .child(t!("optimize.schemas").to_string()),
                    )
                    .child(chips)
                    .child(ui::button(
                        "optimize-rescan",
                        t!("optimize.rescan").to_string(),
                        rescan_kind,
                        theme,
                        cx.listener(|this, _event, _window, cx| this.start_optimize_scan(cx)),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(rgb(theme.text_muted))
                            .child(
                                t!(
                                    "optimize.overview",
                                    tables = summary_tables,
                                    indexes = summary_indexes,
                                    size = format_bytes(summary_bytes),
                                    findings = visible.len()
                                )
                                .to_string(),
                            ),
                    )
                    .when(dialog.scanning, |row| {
                        row.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(rgb(theme.text_muted))
                                .child(t!("optimize.scanning").to_string()),
                        )
                    }),
            );

        if let Some(error) = dialog.scan_error.as_ref() {
            header = header.child(
                div()
                    .w_full()
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(rgb(theme.danger))
                    .text_size(px(11.5))
                    .text_color(rgb(theme.danger))
                    .whitespace_normal()
                    .child(t!("optimize.scan_failed", error = error).to_string()),
            );
        }

        let mut body = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .min_w(px(0.0))
            .child(header);

        if let Some(report) = dialog.report.as_ref() {
            let color = if report.failed > 0 || report.cancelled {
                theme.warning
            } else {
                theme.primary
            };
            let time = format_hms(report.elapsed);
            let summary = if report.cancelled {
                t!(
                    "optimize.exec_cancelled",
                    success = report.success,
                    failed = report.failed,
                    time = time
                )
            } else {
                t!(
                    "optimize.exec_done",
                    success = report.success,
                    failed = report.failed,
                    time = time
                )
            };
            body = body.child(
                div()
                    .w_full()
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(rgb(color))
                    .text_size(px(11.5))
                    .text_color(rgb(color))
                    .child(summary.to_string()),
            );
        }
        if !dialog.log.is_empty() {
            body = body.child(
                div()
                    .id("optimize-log")
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .w_full()
                    .min_w(px(0.0))
                    .max_h(px(84.0))
                    .overflow_y_scroll()
                    .track_scroll(&dialog.log_scroll)
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(rgb(theme.border))
                    .bg(rgb(theme.input_bg))
                    .px(px(8.0))
                    .py(px(6.0))
                    .children(dialog.log.iter().map(|line| {
                        div()
                            .w_full()
                            .min_w(px(0.0))
                            .text_size(px(11.0))
                            .font_family("Consolas")
                            .text_color(rgb(theme.text_muted))
                            .whitespace_normal()
                            .child(line.clone())
                    })),
            );
        }

        let mut list = div()
            .id("optimize-findings")
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .min_w(px(0.0))
            .max_h(px(340.0))
            .overflow_y_scroll();
        if visible.is_empty() {
            if dialog.scan_error.is_none() {
                list = list.child(
                    div()
                        .py(px(24.0))
                        .w_full()
                        .flex()
                        .justify_center()
                        .text_size(px(12.0))
                        .text_color(rgb(theme.text_muted))
                        .child(if dialog.findings.is_empty() {
                            t!("optimize.no_findings").to_string()
                        } else {
                            t!("optimize.filtered_empty").to_string()
                        }),
                );
            }
        } else {
            for category in FindingCategory::ALL {
                let items: Vec<&OptimizationFinding> = visible
                    .iter()
                    .copied()
                    .filter(|finding| finding.category == category)
                    .collect();
                if items.is_empty() {
                    continue;
                }
                list = list.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .mt_1()
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(theme.text))
                                .child(t!(category.label_key()).to_string()),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(rgb(theme.text_muted))
                                .child(format!("({})", items.len())),
                        ),
                );
                for finding in items {
                    list = list.child(optimize_finding_row(
                        finding,
                        dialog.selected.contains(&finding.key),
                        theme,
                        cx,
                    ));
                }
            }
        }
        body = body.child(list);
        body.into_any_element()
    }

    fn optimize_dialog_footer(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        let mut row = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_end()
            .w_full()
            .gap_2()
            .h(px(46.0));
        let Some(dialog) = self.optimize_dialog.as_ref() else {
            return row;
        };
        if dialog.confirming.is_some() {
            row = row
                .child(ui::button(
                    "optimize-confirm-back",
                    t!("optimize.back").to_string(),
                    ButtonKind::Normal,
                    theme,
                    cx.listener(|this, _event, _window, cx| this.optimize_confirm_back(cx)),
                ))
                .child(ui::button(
                    "optimize-confirm-run",
                    t!("optimize.confirm_run").to_string(),
                    ButtonKind::Danger,
                    theme,
                    cx.listener(|this, _event, _window, cx| this.optimize_confirm_run(cx)),
                ));
            return row;
        }
        if let Some(execution) = dialog.executing.as_ref() {
            let (label, kind) = if execution.cancel_requested {
                (t!("optimize.cancelling").to_string(), ButtonKind::Disabled)
            } else {
                (t!("optimize.cancel_exec").to_string(), ButtonKind::Normal)
            };
            row = row
                .child(ui::button(
                    "optimize-exec-close",
                    t!("common.close").to_string(),
                    ButtonKind::Normal,
                    theme,
                    cx.listener(|this, _event, _window, cx| this.close_optimize_dialog(cx)),
                ))
                .child(ui::button(
                    "optimize-exec-cancel",
                    label,
                    kind,
                    theme,
                    cx.listener(|this, _event, _window, cx| this.optimize_cancel_execution(cx)),
                ));
            return row;
        }
        if dialog.scanning && !dialog.scanned {
            row = row.child(ui::button(
                "optimize-scan-close",
                t!("common.close").to_string(),
                ButtonKind::Normal,
                theme,
                cx.listener(|this, _event, _window, cx| this.close_optimize_dialog(cx)),
            ));
            if dialog.scanning {
                row = row.child(ui::button(
                    "optimize-scan-cancel",
                    t!("optimize.cancel_scan").to_string(),
                    ButtonKind::Normal,
                    theme,
                    cx.listener(|this, _event, _window, cx| this.cancel_optimize_scan(cx)),
                ));
            }
            return row;
        }
        let has_sql = !dialog.scanning
            && selected_sql_script(&dialog.findings, &dialog.selected_schemas, &dialog.selected)
                .is_some();
        let executable = if dialog.scanning {
            0
        } else {
            selected_executable_actions(
                &dialog.findings,
                &dialog.selected_schemas,
                &dialog.selected,
            )
            .len()
        };
        let generate_kind = if has_sql {
            ButtonKind::Normal
        } else {
            ButtonKind::Disabled
        };
        let execute_kind = if executable > 0 {
            ButtonKind::Default
        } else {
            ButtonKind::Disabled
        };
        row.child(ui::button(
            "optimize-close",
            t!("common.close").to_string(),
            ButtonKind::Normal,
            theme,
            cx.listener(|this, _event, _window, cx| this.close_optimize_dialog(cx)),
        ))
        .child(ui::button(
            "optimize-generate-sql",
            t!("optimize.generate_sql").to_string(),
            generate_kind,
            theme,
            cx.listener(|this, _event, _window, cx| this.optimize_generate_sql(cx)),
        ))
        .child(ui::button(
            "optimize-execute-selected",
            t!("optimize.execute_selected", count = executable).to_string(),
            execute_kind,
            theme,
            cx.listener(|this, _event, _window, cx| this.optimize_execute_selected(cx)),
        ))
    }
}

fn optimize_chip(id: SharedString, label: String, active: bool, theme: Theme) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .h(px(24.0))
        .px(px(9.0))
        .rounded(px(5.0))
        .border_1()
        .border_color(rgb(if active { theme.primary } else { theme.border }))
        .when(active, move |style| {
            style.bg(rgb(theme.primary)).text_color(rgb(0xffffff))
        })
        .when(!active, move |style| {
            style
                .bg(rgb(theme.dialog_face))
                .text_color(rgb(theme.text_muted))
        })
        .text_size(px(11.5))
        .cursor_pointer()
        .child(label)
}

fn optimize_badge(label: String, color: u32) -> impl IntoElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .flex_none()
        .h(px(18.0))
        .px(px(6.0))
        .rounded(px(4.0))
        .bg(rgb(color))
        .text_color(rgb(0xffffff))
        .text_size(px(10.5))
        .child(label)
}

fn optimize_center_message(message: String, theme: &Theme) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .h(px(200.0))
        .w_full()
        .text_size(px(12.5))
        .text_color(rgb(theme.text_muted))
        .child(message)
}

fn optimize_finding_row(
    finding: &OptimizationFinding,
    checked: bool,
    theme: Theme,
    cx: &mut Context<'_, AppView>,
) -> Stateful<Div> {
    let severity_color = match finding.severity {
        FindingSeverity::High => theme.danger,
        FindingSeverity::Warning => theme.warning,
        FindingSeverity::Info => theme.primary,
    };
    let mut top = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .w_full()
        .min_w(px(0.0))
        .child(optimize_badge(
            t!(finding.severity.label_key()).to_string(),
            severity_color,
        ))
        .child(
            div()
                .text_size(px(12.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(theme.text))
                .flex_none()
                .child(t!(finding.kind.title_key()).to_string()),
        )
        .child(
            div()
                .text_size(px(11.5))
                .text_color(rgb(theme.text_muted))
                .min_w(px(0.0))
                .whitespace_normal()
                .child(finding.object.clone()),
        );
    if finding.suggestion_only() {
        top = top.child(optimize_badge(
            t!("optimize.suggestion_only").to_string(),
            theme.text_muted,
        ));
    }
    if finding.warning_lock {
        top = top.child(optimize_badge(
            t!("optimize.lock_warning").to_string(),
            theme.danger,
        ));
    }
    let mut content = div()
        .flex()
        .flex_col()
        .gap_1()
        .flex_1()
        .min_w(px(0.0))
        .child(top)
        .child(
            div()
                .w_full()
                .min_w(px(0.0))
                .text_size(px(11.5))
                .text_color(rgb(theme.text_muted))
                .whitespace_normal()
                .child(finding.detail.clone()),
        );
    if let Some(sql) = finding.sql() {
        content = content.child(
            div()
                .w_full()
                .min_w(px(0.0))
                .text_size(px(12.0))
                .font_family("Consolas")
                .text_color(rgb(theme.text))
                .whitespace_normal()
                .child(sql),
        );
    }
    let selectable = finding.selectable();
    let mut row = div()
        .id(SharedString::from(format!(
            "optimize-finding-{}",
            finding.key
        )))
        .flex()
        .flex_row()
        .items_start()
        .gap_2()
        .w_full()
        .min_w(px(0.0))
        .px(px(10.0))
        .py(px(8.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(rgb(if checked { theme.primary } else { theme.border }))
        .bg(rgb(theme.dialog_face));
    if selectable {
        let key = finding.key.clone();
        row = row
            .cursor_pointer()
            .on_click(cx.listener(move |this, _event, _window, cx| {
                this.optimize_toggle_finding(key.clone(), cx);
            }))
            .child(div().pt(px(1.0)).child(ui::checkbox_box(checked, theme)));
    } else {
        row = row.child(div().w(px(14.0)).h(px(14.0)).flex_none());
    }
    row.child(content)
}

fn optimize_confirm_body(actions: &[SuggestedAction], theme: Theme) -> Div {
    let mut list = div()
        .id("optimize-confirm-list")
        .flex()
        .flex_col()
        .gap_2()
        .w_full()
        .min_w(px(0.0))
        .max_h(px(380.0))
        .overflow_y_scroll();
    for (index, action) in actions.iter().enumerate() {
        let mut header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .w_full()
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.text_muted))
                    .child(t!("optimize.statement", index = index + 1).to_string()),
            );
        if action.is_heavy() {
            header = header.child(optimize_badge(
                t!("optimize.lock_warning").to_string(),
                theme.danger,
            ));
        }
        list = list.child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .w_full()
                .min_w(px(0.0))
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(rgb(if action.is_heavy() {
                    theme.danger
                } else {
                    theme.border
                }))
                .bg(rgb(theme.dialog_face))
                .child(header)
                .child(
                    div()
                        .w_full()
                        .min_w(px(0.0))
                        .text_size(px(12.0))
                        .font_family("Consolas")
                        .text_color(rgb(theme.text))
                        .whitespace_normal()
                        .child(action.sql()),
                ),
        );
    }
    div()
        .flex()
        .flex_col()
        .gap_2()
        .w_full()
        .min_w(px(0.0))
        .child(
            div()
                .text_size(px(12.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(theme.text))
                .whitespace_normal()
                .child(t!("optimize.confirm_title").to_string()),
        )
        .child(
            div()
                .w_full()
                .min_w(px(0.0))
                .text_size(px(11.5))
                .text_color(rgb(theme.text_muted))
                .whitespace_normal()
                .child(t!("optimize.confirm_hint").to_string()),
        )
        .child(list)
        .child(
            div()
                .w_full()
                .min_w(px(0.0))
                .text_size(px(11.5))
                .text_color(rgb(theme.warning))
                .whitespace_normal()
                .child(t!("optimize.lock_warning_detail").to_string()),
        )
}

fn optimize_executing_body(
    execution: &OptimizeExecution,
    log: &[String],
    log_scroll: &ScrollHandle,
    theme: Theme,
) -> Div {
    let total = execution.actions.len();
    let current = execution.done.min(total.saturating_sub(1));
    let progress = if total == 0 || execution.done >= total {
        t!(
            "optimize.executing_done",
            done = execution.done,
            total = total
        )
        .to_string()
    } else {
        t!(
            "optimize.executing",
            index = execution.done + 1,
            total = total,
            sql = execution.actions[current].sql()
        )
        .to_string()
    };
    let mut body = div()
        .flex()
        .flex_col()
        .gap_2()
        .w_full()
        .min_w(px(0.0))
        .child(
            div()
                .w_full()
                .min_w(px(0.0))
                .text_size(px(12.5))
                .text_color(rgb(theme.text))
                .whitespace_normal()
                .child(progress),
        )
        .child(
            div()
                .w_full()
                .min_w(px(0.0))
                .text_size(px(11.5))
                .text_color(rgb(theme.text_muted))
                .child(
                    t!(
                        "optimize.progress_summary",
                        success = execution.success,
                        failed = execution.failed
                    )
                    .to_string(),
                ),
        );
    if execution.cancel_requested {
        body = body.child(
            div()
                .text_size(px(11.5))
                .text_color(rgb(theme.warning))
                .child(t!("optimize.cancelling").to_string()),
        );
    }
    body.child(
        div()
            .id("optimize-exec-log")
            .flex()
            .flex_col()
            .gap_0p5()
            .w_full()
            .min_w(px(0.0))
            .max_h(px(260.0))
            .overflow_y_scroll()
            .track_scroll(log_scroll)
            .rounded(px(6.0))
            .border_1()
            .border_color(rgb(theme.border))
            .bg(rgb(theme.input_bg))
            .px(px(8.0))
            .py(px(6.0))
            .children(log.iter().map(|line| {
                div()
                    .w_full()
                    .min_w(px(0.0))
                    .text_size(px(11.5))
                    .font_family("Consolas")
                    .text_color(rgb(theme.text_muted))
                    .whitespace_normal()
                    .child(line.clone())
            })),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use dbear_core::{
        OptimizationForeignKeyStats, OptimizationIndexColumn, OptimizationIndexStats,
        OptimizationTableStats,
    };

    fn table(schema: &str, name: &str, live: u64, dead: u64) -> OptimizationTableStats {
        OptimizationTableStats {
            schema: schema.to_string(),
            table: name.to_string(),
            row_estimate: live,
            live_tuples: live,
            dead_tuples: dead,
            table_bytes: 1024 * 1024,
            total_bytes: 1024 * 1024,
            ..Default::default()
        }
    }

    fn index(
        schema: &str,
        table_name: &str,
        name: &str,
        columns: &[&str],
    ) -> OptimizationIndexStats {
        OptimizationIndexStats {
            schema: schema.to_string(),
            table: table_name.to_string(),
            index: name.to_string(),
            index_bytes: 2 * 1024 * 1024,
            is_valid: true,
            is_ready: true,
            access_method: "btree".to_string(),
            key_columns: columns
                .iter()
                .map(|column| OptimizationIndexColumn {
                    name: (*column).to_string(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn dead_tuple_thresholds_and_vacuum_full_selection() {
        let snapshot = OptimizationSnapshot {
            tables: vec![
                table("public", "below", 9_500, 500),      // 5%: no finding
                table("public", "moderate", 9_000, 1_000), // 10%: VACUUM
                table("public", "severe", 20_000, 10_000), // 33%: VACUUM FULL only
            ],
            ..Default::default()
        };
        let findings = analyze_snapshot(&snapshot);
        let dead: Vec<_> = findings
            .iter()
            .filter(|finding| finding.kind == FindingKind::DeadTuples)
            .collect();
        assert_eq!(dead.len(), 1);
        assert_eq!(dead[0].table, "moderate");
        assert!(dead[0].default_selected);
        assert!(matches!(
            dead[0].action,
            Some(SuggestedAction::Vacuum { .. })
        ));
        let severe: Vec<_> = findings
            .iter()
            .filter(|finding| finding.kind == FindingKind::SevereBloat)
            .collect();
        assert_eq!(severe.len(), 1);
        assert_eq!(severe[0].table, "severe");
        assert!(!severe[0].default_selected);
        assert!(severe[0].warning_lock);
        assert!(matches!(
            severe[0].action,
            Some(SuggestedAction::VacuumFull { .. })
        ));
        assert_eq!(
            severe[0].action.as_ref().map(SuggestedAction::sql),
            Some(r#"VACUUM (FULL, ANALYZE) "public"."severe""#.to_string())
        );
    }

    #[test]
    fn statistics_thresholds() {
        let mut never = table("public", "never", 100, 0);
        never.table_bytes = 4096;
        let mut stale = table("public", "stale", 9_000, 1_000);
        stale.mod_since_analyze = 1_000;
        stale.last_autoanalyze = Some("2026-12-15 10:00:00".to_string());
        let mut fresh = table("public", "fresh", 9_000, 1_000);
        fresh.mod_since_analyze = 999;
        fresh.last_analyze = Some("2026-12-15 10:00:00".to_string());
        let mut tiny_never = table("public", "tiny", 99, 0);
        tiny_never.table_bytes = 4096;
        let snapshot = OptimizationSnapshot {
            tables: vec![never, stale, fresh, tiny_never],
            ..Default::default()
        };
        let findings = analyze_snapshot(&snapshot);
        let stats: Vec<_> = findings
            .iter()
            .filter(|finding| finding.kind == FindingKind::StaleStats)
            .collect();
        let names: Vec<&str> = stats.iter().map(|finding| finding.table.as_str()).collect();
        assert!(names.contains(&"never"));
        assert!(names.contains(&"stale"));
        assert!(!names.contains(&"fresh"));
        assert!(!names.contains(&"tiny"));
        for finding in stats {
            assert!(finding.default_selected);
            assert!(matches!(
                finding.action,
                Some(SuggestedAction::Analyze { .. })
            ));
        }
    }

    #[test]
    fn invalid_and_unused_index_findings() {
        let mut invalid = index("public", "orders", "orders_bad_idx", &["a"]);
        invalid.is_valid = false;
        let unused = index("public", "orders", "orders_unused_idx", &["b"]);
        let mut unused_unique = index("public", "orders", "orders_unique_idx", &["c"]);
        unused_unique.is_unique = true;
        let mut small = index("public", "orders", "orders_small_idx", &["d"]);
        small.index_bytes = 128 * 1024;
        let mut constrained = index("public", "orders", "orders_constraint_idx", &["e"]);
        constrained.constraint_name = "orders_e_key".to_string();
        let snapshot = OptimizationSnapshot {
            tables: vec![table("public", "orders", 10, 0)],
            indexes: vec![invalid, unused, unused_unique, small, constrained],
            ..Default::default()
        };
        let findings = analyze_snapshot(&snapshot);
        let invalid_finding = findings
            .iter()
            .find(|finding| finding.kind == FindingKind::InvalidIndex)
            .expect("invalid index finding");
        assert_eq!(invalid_finding.default_selected, true);
        assert!(matches!(
            invalid_finding.action,
            Some(SuggestedAction::ReindexIndex { .. })
        ));
        assert_eq!(
            invalid_finding.action.as_ref().map(SuggestedAction::sql),
            Some(r#"REINDEX INDEX "public"."orders_bad_idx""#.to_string())
        );
        let unused: Vec<_> = findings
            .iter()
            .filter(|finding| finding.kind == FindingKind::UnusedIndex)
            .collect();
        assert_eq!(unused.len(), 1);
        assert_eq!(unused[0].table, "orders");
        assert!(unused[0].object.ends_with("orders_unused_idx"));
        assert!(unused[0].suggestion_only());
        assert!(!unused[0].default_selected);
        assert_eq!(
            unused[0].suggestion_sql.as_deref(),
            Some(r#"DROP INDEX "public"."orders_unused_idx""#)
        );
    }

    #[test]
    fn duplicate_indexes_keep_the_best_copy() {
        let mut primary = index("public", "t", "t_pkey", &["id"]);
        primary.is_primary = true;
        primary.is_unique = true;
        let plain_dup = index("public", "t", "t_id_idx", &["id"]);
        let mut constraint_unique = index("public", "t", "t_code_key", &["code"]);
        constraint_unique.is_unique = true;
        constraint_unique.constraint_name = "t_code_key".to_string();
        let plain_code_dup = index("public", "t", "t_code_idx", &["code"]);
        let different_predicate = index("public", "t", "t_code_partial", &["code"]);
        let mut partial = different_predicate;
        partial.predicate = "code IS NOT NULL".to_string();
        let different_order = index("public", "t", "t_code_desc", &["code"]);
        let mut desc = different_order;
        desc.key_columns[0].descending = true;
        let snapshot = OptimizationSnapshot {
            tables: vec![table("public", "t", 10, 0)],
            indexes: vec![
                primary,
                plain_dup,
                constraint_unique,
                plain_code_dup,
                partial,
                desc,
            ],
            ..Default::default()
        };
        let findings = analyze_snapshot(&snapshot);
        let duplicates: Vec<_> = findings
            .iter()
            .filter(|finding| finding.kind == FindingKind::DuplicateIndex)
            .collect();
        let objects: Vec<&str> = duplicates
            .iter()
            .map(|finding| finding.object.as_str())
            .collect();
        assert_eq!(objects.len(), 2);
        assert!(objects.contains(&"public.t.t_id_idx"));
        assert!(objects.contains(&"public.t.t_code_idx"));
        assert!(!objects.contains(&"public.t.t_pkey"));
        assert!(!objects.contains(&"public.t.t_code_key"));
    }

    #[test]
    fn duplicate_detection_skips_expression_and_invalid_indexes() {
        let mut expr = index("public", "t", "t_expr_idx", &["", "a"]);
        expr.has_expression = true;
        let mut invalid = index("public", "t", "t_bad_idx", &["a"]);
        invalid.is_valid = false;
        let plain = index("public", "t", "t_a_idx", &["a"]);
        let snapshot = OptimizationSnapshot {
            tables: vec![table("public", "t", 10, 0)],
            indexes: vec![expr, invalid, plain],
            ..Default::default()
        };
        let findings = analyze_snapshot(&snapshot);
        assert!(
            findings
                .iter()
                .all(|finding| finding.kind != FindingKind::DuplicateIndex)
        );
    }

    #[test]
    fn foreign_key_missing_index_and_prefix_match() {
        let pk = index("public", "parent", "parent_pkey", &["id"]);
        let indexed_prefix = index("public", "child", "child_fk_idx", &["parent_id", "extra"]);
        let partial = {
            let mut index = index("public", "partial_child", "partial_fk_idx", &["parent_id"]);
            index.predicate = "parent_id IS NOT NULL".to_string();
            index
        };
        let snapshot = OptimizationSnapshot {
            tables: vec![
                table("public", "child", 10, 0),
                table("public", "partial_child", 10, 0),
            ],
            indexes: vec![pk, indexed_prefix, partial],
            foreign_keys: vec![
                OptimizationForeignKeyStats {
                    schema: "public".to_string(),
                    table: "child".to_string(),
                    constraint_name: "child_parent_fk".to_string(),
                    columns: vec!["parent_id".to_string()],
                },
                OptimizationForeignKeyStats {
                    schema: "public".to_string(),
                    table: "child".to_string(),
                    constraint_name: "child_pair_fk".to_string(),
                    columns: vec!["parent_id".to_string(), "other_id".to_string()],
                },
                OptimizationForeignKeyStats {
                    schema: "public".to_string(),
                    table: "partial_child".to_string(),
                    constraint_name: "partial_parent_fk".to_string(),
                    columns: vec!["parent_id".to_string()],
                },
            ],
            ..Default::default()
        };
        let findings = analyze_snapshot(&snapshot);
        let missing: Vec<_> = findings
            .iter()
            .filter(|finding| finding.kind == FindingKind::MissingForeignKeyIndex)
            .collect();
        assert_eq!(missing.len(), 2);
        assert!(
            missing
                .iter()
                .any(|finding| finding.detail.contains("child_pair_fk"))
        );
        assert!(
            missing
                .iter()
                .any(|finding| finding.detail.contains("partial_parent_fk"))
        );
        assert!(missing.iter().all(|finding| finding.suggestion_only()));
        let pair = missing
            .iter()
            .find(|finding| finding.detail.contains("child_pair_fk"))
            .unwrap();
        assert_eq!(
            pair.suggestion_sql.as_deref(),
            Some(r#"CREATE INDEX ON "public"."child" ("parent_id", "other_id")"#)
        );
    }

    #[test]
    fn large_table_sequential_scan_finding_is_informational() {
        let mut big = table("public", "big", 1_000_000, 0);
        big.table_bytes = 20 * 1024 * 1024;
        big.seq_scan = 100;
        big.idx_scan = 49;
        let mut indexed = table("public", "indexed", 1_000_000, 0);
        indexed.table_bytes = 20 * 1024 * 1024;
        indexed.seq_scan = 100;
        indexed.idx_scan = 50;
        let mut small = table("public", "small", 100, 0);
        small.table_bytes = 1024 * 1024;
        small.seq_scan = 500;
        let snapshot = OptimizationSnapshot {
            tables: vec![big, indexed, small],
            ..Default::default()
        };
        let findings = analyze_snapshot(&snapshot);
        let scans: Vec<_> = findings
            .iter()
            .filter(|finding| finding.kind == FindingKind::LargeSequentialScan)
            .collect();
        assert_eq!(scans.len(), 1);
        assert_eq!(scans[0].table, "big");
        assert!(scans[0].action.is_none());
        assert!(scans[0].suggestion_sql.is_none());
        assert!(!scans[0].selectable());
    }

    #[test]
    fn identifier_quoting_doubles_embedded_quotes() {
        assert_eq!(quote_ident(r#"we"ird"#), r#""we""ird""#);
        assert_eq!(
            SuggestedAction::Analyze {
                schema: "my schema".to_string(),
                table: r#"t"x"#.to_string(),
            }
            .sql(),
            r#"ANALYZE "my schema"."t""x""#
        );
    }

    #[test]
    fn filtering_and_selection_helpers() {
        let mut snapshot = OptimizationSnapshot::default();
        let mut table_a = table("a", "t1", 9_000, 1_000);
        table_a.dead_tuples = 1_000;
        snapshot.tables = vec![table_a, table("b", "t2", 9_000, 1_000)];
        let mut dup1 = index("a", "t1", "dup1", &["x"]);
        dup1.idx_scan = 0;
        // Suggestion-only finding in schema a.
        snapshot.indexes = vec![dup1];
        snapshot.foreign_keys = vec![OptimizationForeignKeyStats {
            schema: "a".to_string(),
            table: "other".to_string(),
            constraint_name: "fk1".to_string(),
            columns: vec!["y".to_string()],
        }];
        let findings = analyze_snapshot(&snapshot);
        let a_table = findings
            .iter()
            .find(|finding| finding.kind == FindingKind::DeadTuples)
            .unwrap();
        let b_table = findings
            .iter()
            .find(|finding| finding.kind == FindingKind::DeadTuples && finding.table == "t2")
            .unwrap();
        let fk = findings
            .iter()
            .find(|finding| finding.kind == FindingKind::MissingForeignKeyIndex)
            .unwrap();

        let all: BTreeSet<String> = ["a", "b"].into_iter().map(str::to_string).collect();
        let only_a: BTreeSet<String> = ["a".to_string()].into_iter().collect();
        let selected: BTreeSet<String> =
            [a_table.key.clone(), fk.key.clone()].into_iter().collect();
        let actions = selected_executable_actions(&findings, &all, &selected);
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].sql(), r#"VACUUM "a"."t1""#);
        // The suggestion-only finding is never executed.
        assert!(
            super::selected_executable_actions(&findings, &only_a, &selected)
                .iter()
                .all(|action| !matches!(action, SuggestedAction::VacuumFull { .. }))
        );
        let script = selected_sql_script(&findings, &only_a, &selected).unwrap();
        assert!(script.contains(r#"VACUUM "a"."t1""#));
        assert!(script.contains(r#"CREATE INDEX ON "a"."other" ("y")"#));
        assert!(script.ends_with(';'));
        // Hidden schema's findings are not visible/executable.
        let hidden = selected_executable_actions(
            &findings,
            &only_a,
            &[b_table.key.clone()].into_iter().collect(),
        );
        assert!(hidden.is_empty());
        assert!(
            selected_sql_script(
                &findings,
                &only_a,
                &[b_table.key.clone()].into_iter().collect()
            )
            .is_none()
        );
    }

    #[test]
    fn schema_summaries_count_tables_indexes_and_bytes() {
        let mut first = table("s1", "t1", 10, 0);
        first.total_bytes = 100;
        let mut second = table("s1", "t2", 10, 0);
        second.total_bytes = 200;
        let idx = index("s1", "t1", "idx", &["id"]);
        let snapshot = OptimizationSnapshot {
            tables: vec![first, second],
            indexes: vec![idx],
            ..Default::default()
        };
        let summaries = schema_summaries(&snapshot);
        let summary = summaries.get("s1").unwrap();
        assert_eq!(summary.tables, 2);
        assert_eq!(summary.indexes, 1);
        assert_eq!(summary.bytes, 300);
    }
}
