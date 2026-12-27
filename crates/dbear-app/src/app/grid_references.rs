//! DBeaver-style reference navigation (引用导航): jump from a foreign-key value to the referenced
//! row(s), or from the current row(s) to the tables that reference this table.
//!
//! Outgoing navigation reads the grid's table schema (loaded once when the table opens) and turns
//! the selected rows' foreign-key values into an equality filter on the referenced table. Reverse
//! navigation scans the database's tables for foreign keys that point at the current table (in a
//! background task while a small modal lists them) and navigates to the chosen referencing table
//! with the mapped columns. Both directions open the target through the normal table-tab path with
//! the generated filter already applied, so the target grid is editable/colorable like any table.

use super::dialogs::DIALOG_ENTRANCE;
use super::*;
use dbear_core::ForeignKeyDef;
use gpui_kit::component::WindowExt;
use gpui_kit::component::dialog::DialogButtonProps;

/// The most selected rows turned into one navigation filter. Past this, a cell context uses the
/// clicked row only — a thousand-row `OR` filter would be unusable (and most engines would choke).
const MAX_REFERENCE_ROWS: usize = 200;

/// Why a reference filter could not be built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ReferenceFilterError {
    /// The mapping needs referenced columns we could not resolve (for example an implicit SQLite
    /// foreign key on a table without a known primary key), or the column counts differ.
    MissingColumns,
    /// Every selected row had a `NULL` (or missing) value for the referenced columns.
    NoKeyValues,
}

/// Split a table name in DBear's display shape (`schema.table` or a bare table) into its schema
/// part and bare table part. The schema is `None` when the name has no dot.
pub(super) fn split_table_name(table: &str) -> (Option<&str>, &str) {
    match table.rsplit_once('.') {
        Some((schema, name)) if !schema.is_empty() && !name.is_empty() => (Some(schema), name),
        _ => (None, table),
    }
}

/// Whether `fk` (defined on some referencing table) points at `table` (in DBear's table-name
/// shape). Schema names are compared case-insensitively, and an unqualified name on either side
/// matches the other side.
pub(super) fn fk_references_table(fk: &ForeignKeyDef, table: &str) -> bool {
    let (source_schema, source_name) = split_table_name(table);
    let (fk_table_schema, fk_name) = split_table_name(&fk.referenced_table);
    if !fk_name.eq_ignore_ascii_case(source_name) {
        return false;
    }
    let fk_schema = if fk.referenced_schema.trim().is_empty() {
        fk_table_schema
    } else {
        Some(fk.referenced_schema.trim())
    };
    match (fk_schema, source_schema) {
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
        _ => true,
    }
}

/// The referenced table in DBear's table-name shape: `referenced_schema.referenced_table` when the
/// foreign key carries a schema and the driver returned the table bare; otherwise the table name
/// as the driver reported it.
pub(super) fn reference_target_table(fk: &ForeignKeyDef) -> String {
    let table = fk.referenced_table.trim();
    if table.is_empty() {
        return String::new();
    }
    let schema = fk.referenced_schema.trim();
    if schema.is_empty() || table.contains('.') {
        table.to_string()
    } else {
        format!("{schema}.{table}")
    }
}

/// Resolve an outgoing foreign key's `(source_columns, target_columns)`:
/// `source_columns` are the FK's columns on the current table, `target_columns` the referenced
/// columns on the target. Some engines (SQLite's `PRAGMA foreign_key_list`) omit the referenced
/// columns when the FK targets the primary key; then `target_pk_columns` supplies them.
pub(super) fn outgoing_columns(
    fk: &ForeignKeyDef,
    target_pk_columns: &[String],
) -> Result<(Vec<String>, Vec<String>), ReferenceFilterError> {
    let source = fk.columns.clone();
    let target =
        if !fk.referenced_columns.is_empty() && fk.referenced_columns.len() == fk.columns.len() {
            fk.referenced_columns.clone()
        } else {
            target_pk_columns.to_vec()
        };
    if source.is_empty() || source.len() != target.len() {
        return Err(ReferenceFilterError::MissingColumns);
    }
    Ok((source, target))
}

/// Resolve an incoming foreign key's `(source_columns, target_columns)` where the "source" is the
/// current table and the "target" is the referencing table: the current row's values on
/// `referenced_columns` (or the current table's primary key when the engine omitted them) become
/// the filter values for the referencing table's `fk.columns`.
pub(super) fn incoming_columns(
    fk: &ForeignKeyDef,
    source_pk_columns: &[String],
) -> Result<(Vec<String>, Vec<String>), ReferenceFilterError> {
    let source =
        if !fk.referenced_columns.is_empty() && fk.referenced_columns.len() == fk.columns.len() {
            fk.referenced_columns.clone()
        } else {
            source_pk_columns.to_vec()
        };
    let target = fk.columns.clone();
    if target.is_empty() || source.len() != target.len() {
        return Err(ReferenceFilterError::MissingColumns);
    }
    Ok((source, target))
}

/// Look up one column's non-null value in a row map, exact name first then case-insensitive.
fn row_value<'a>(row: &'a BTreeMap<String, Option<String>>, column: &str) -> Option<&'a String> {
    match row.get(column) {
        Some(Some(value)) => Some(value),
        Some(None) => None,
        None => row
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(column))
            .and_then(|(_, value)| value.as_ref()),
    }
}

/// Turn selected source rows into a filter tree for `target_columns`:
/// - each source row contributes an `AND` of `target_column = value` conditions;
/// - rows whose key value is missing or `NULL` are skipped (they cannot match any row);
/// - one valid row yields flat conditions, several rows become an `OR` of `AND` groups;
/// - duplicate value tuples (repeated rows) are collapsed so the filter stays small.
pub(super) fn build_reference_filters(
    row_maps: &[BTreeMap<String, Option<String>>],
    source_columns: &[String],
    target_columns: &[String],
) -> Result<Vec<FilterNode>, ReferenceFilterError> {
    if source_columns.is_empty() || source_columns.len() != target_columns.len() {
        return Err(ReferenceFilterError::MissingColumns);
    }
    let mut seen: BTreeSet<Vec<String>> = BTreeSet::new();
    let mut groups: Vec<Vec<FilterNode>> = Vec::new();
    for row in row_maps {
        let mut values = Vec::with_capacity(source_columns.len());
        let mut complete = true;
        for column in source_columns {
            match row_value(row, column) {
                // The filter engine treats an empty comparison value as an inactive condition,
                // which would silently drop the WHERE clause (and show the whole table). Skip such
                // rows instead; report NoKeyValues if no row has a usable key.
                Some(value) if !value.is_empty() => values.push(value.clone()),
                _ => {
                    complete = false;
                    break;
                }
            }
        }
        if !complete || !seen.insert(values.clone()) {
            continue;
        }
        let conditions = target_columns
            .iter()
            .zip(values)
            .map(|(column, value)| {
                FilterNode::Condition(FilterCondition {
                    column: column.clone(),
                    operator: FilterOperator::Equal,
                    value,
                    value2: String::new(),
                    values: Vec::new(),
                    conjunction: FilterConjunction::And,
                    enabled: true,
                })
            })
            .collect::<Vec<_>>();
        groups.push(conditions);
    }
    if groups.is_empty() {
        return Err(ReferenceFilterError::NoKeyValues);
    }
    if groups.len() == 1 {
        return Ok(groups.remove(0));
    }
    Ok(groups
        .into_iter()
        .enumerate()
        .map(|(index, children)| {
            FilterNode::Group(FilterGroup {
                conjunction: if index == 0 {
                    FilterConjunction::And
                } else {
                    FilterConjunction::Or
                },
                enabled: true,
                children,
            })
        })
        .collect())
}

/// One saved page row's values keyed by column name (`None` = SQL `NULL`).
pub(super) fn row_value_map(
    grid: &GridView,
    display_row: usize,
) -> Option<BTreeMap<String, Option<String>>> {
    let GridRow::Data(data) = grid.row_at(display_row)? else {
        return None;
    };
    let row = grid.state.rows.get(data)?;
    let mut map = BTreeMap::new();
    for (display_index, column) in grid.state.columns.iter().enumerate() {
        let source = grid.state.source_col(display_index);
        // A staged edit is the value the user currently sees in the cell; navigating with the
        // fetched value would disagree with the cell the arrow belongs to.
        let value = match grid.state.edits.get(&(data, display_index)) {
            Some(edited) => edited.clone(),
            None => row.get(source).and_then(CellValue::as_edit_value),
        };
        map.insert(column.name.clone(), value);
    }
    Some(map)
}

/// Snapshot the grid's selected rows (or the active row for a header/gutter right-click).
pub(super) fn selected_row_maps(
    grid: &GridView,
    cell: Option<(usize, usize)>,
) -> Vec<BTreeMap<String, Option<String>>> {
    let mut display_rows = grid.selected_display_rows();
    if cell.is_none() {
        display_rows = grid
            .selection_cursor_logical()
            .map(|(row, _)| vec![row])
            .unwrap_or_default();
    }
    if display_rows.len() > MAX_REFERENCE_ROWS {
        display_rows = cell
            .map(|(row, _)| vec![row])
            .or_else(|| grid.selection_cursor_logical().map(|(row, _)| vec![row]))
            .unwrap_or_default();
    }
    let mut maps = Vec::new();
    for display_row in display_rows {
        if let Some(map) = row_value_map(grid, display_row) {
            maps.push(map);
        }
    }
    if maps.is_empty()
        && let Some((row, _)) = cell
        && let Some(map) = row_value_map(grid, row)
    {
        maps.push(map);
    }
    maps
}

/// The current grid's row-identity columns (the database primary key, else the first usable
/// virtual unique key), in table order — used when an FK omits its referenced columns, e.g.
/// SQLite's implicit primary-key reference.
pub(super) fn primary_key_columns(grid: &GridView) -> Vec<String> {
    grid.effective_key_names()
}

/// Start loading a table grid's foreign keys once, when the table opens.
pub(super) fn load_foreign_keys(
    grid: Entity<GridView>,
    connection: Arc<dyn Connection>,
    database: String,
    table: String,
    runtime: Arc<Runtime>,
    cx: &mut Context<'_, AppView>,
) {
    grid.update(cx, |grid, cx| {
        grid.foreign_keys = Some(Loadable::Loading);
        cx.notify();
    });
    cx.spawn(async move |_this, cx| {
        // Opening a table gives its first page priority: wait for the grid's fetch to finish
        // before the schema query shares the connection with it.
        while grid.update(cx, |grid, _| grid.state.loading) {
            cx.background_executor()
                .timer(Duration::from_millis(20))
                .await;
        }
        let result = runtime
            .spawn(async move { connection.table_schema(&database, &table).await })
            .await;
        let loaded = match result {
            Ok(Ok(schema)) => Loadable::Loaded(schema.foreign_keys),
            Ok(Err(error)) => Loadable::Failed(error.to_string()),
            Err(error) => Loadable::Failed(error.to_string()),
        };
        grid.update(cx, |grid, cx| {
            grid.foreign_keys = Some(loaded);
            cx.notify();
        });
    })
    .detach();
}

/// One referencing table found by the reverse lookup.
#[derive(Clone)]
pub(super) struct ReferenceEntry {
    pub(super) table: String,
    pub(super) fk: ForeignKeyDef,
}

/// The 引用表 modal: loads the database's incoming foreign keys in the background and lists them.
pub(super) struct ReferencesDialog {
    pub(super) connection_index: usize,
    pub(super) database: String,
    pub(super) table: String,
    pub(super) rows: Vec<BTreeMap<String, Option<String>>>,
    pub(super) source_pk_columns: Vec<String>,
    pub(super) token: u64,
    pub(super) loading: bool,
    pub(super) loaded: bool,
    pub(super) error: Option<String>,
    pub(super) entries: Vec<ReferenceEntry>,
}

impl GridView {
    /// Every foreign key that can drive reference navigation: the physical constraints loaded from
    /// the table schema plus the client-side virtual foreign keys configured for this table.
    pub(super) fn all_foreign_keys(&self) -> Vec<ForeignKeyDef> {
        let mut fks = match &self.foreign_keys {
            Some(Loadable::Loaded(fks)) => fks.clone(),
            _ => Vec::new(),
        };
        for virtual_fk in &self.virtual_structure.foreign_keys {
            if let Some(definition) = super::grid_virtual::virtual_foreign_key_def(virtual_fk) {
                fks.push(definition);
            }
        }
        fks
    }

    /// Walk to the reference behind a foreign-key hint icon click. Deferred to the next frame
    /// because the click runs inside this grid's update, and opening the target table reads the
    /// grid list (including this grid) on `AppView`.
    pub(super) fn navigate_fk_cell(
        &mut self,
        fk_index: usize,
        display_row: usize,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(fk) = self.all_foreign_keys().get(fk_index).cloned() else {
            return;
        };
        let Some(row_map) = row_value_map(self, display_row) else {
            return;
        };
        let connection = self.state.connection.clone();
        let database = self.state.database.clone();
        let Some(app) = self.app.upgrade() else {
            return;
        };
        window.defer(cx, move |_window, cx| {
            app.update(cx, |app, cx| {
                let Some(connection_index) = app.connection_index_of(&connection) else {
                    return;
                };
                app.navigate_foreign_key(connection_index, database, fk, vec![row_map], cx);
            });
        });
    }
}

impl AppView {
    fn reference_error_toast(&mut self, error: ReferenceFilterError, cx: &mut Context<'_, Self>) {
        let message = match error {
            ReferenceFilterError::MissingColumns => {
                t!("grid.references.missing_columns").to_string()
            }
            ReferenceFilterError::NoKeyValues => t!("grid.references.no_key_values").to_string(),
        };
        self.toast(ToastKind::Error, message, cx);
    }

    /// Navigate from the selected row(s) of the current table along an outgoing foreign key to the
    /// referenced table, opening (or reusing) its tab with the matching rows filtered.
    pub(super) fn navigate_foreign_key(
        &mut self,
        connection_index: usize,
        database: String,
        fk: ForeignKeyDef,
        row_maps: Vec<BTreeMap<String, Option<String>>>,
        cx: &mut Context<'_, Self>,
    ) {
        let target_table = reference_target_table(&fk);
        if target_table.is_empty() {
            self.toast(
                ToastKind::Error,
                t!("grid.references.missing_columns").to_string(),
                cx,
            );
            return;
        }
        if row_maps.is_empty() {
            self.reference_error_toast(ReferenceFilterError::NoKeyValues, cx);
            return;
        }
        if !fk.referenced_columns.is_empty() && fk.referenced_columns.len() == fk.columns.len() {
            let referenced = fk.referenced_columns.clone();
            self.finish_foreign_key_navigation(
                connection_index,
                database,
                target_table,
                fk,
                row_maps,
                referenced,
                cx,
            );
            return;
        }
        // The engine omitted the referenced columns (SQLite's implicit primary key reference):
        // fetch the target table's schema for its primary key first.
        let Some(connection) = self.connection_arc(connection_index) else {
            self.toast(
                ToastKind::Error,
                t!("grid.references.connection_lost").to_string(),
                cx,
            );
            return;
        };
        let runtime = self.runtime.clone();
        let weak = cx.weak_entity();
        let database_call = database.clone();
        let target_call = target_table.clone();
        cx.spawn(async move |_this, cx| {
            let schema = runtime
                .spawn(async move { connection.table_schema(&database_call, &target_call).await })
                .await;
            let pk_columns = match schema {
                Ok(Ok(schema)) => schema
                    .columns
                    .into_iter()
                    .filter(|column| column.primary_key)
                    .map(|column| column.name)
                    .collect::<Vec<_>>(),
                _ => Vec::new(),
            };
            let _ = weak.update(cx, |app, cx| {
                app.finish_foreign_key_navigation(
                    connection_index,
                    database,
                    target_table,
                    fk,
                    row_maps,
                    pk_columns,
                    cx,
                );
            });
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_foreign_key_navigation(
        &mut self,
        connection_index: usize,
        database: String,
        target_table: String,
        fk: ForeignKeyDef,
        row_maps: Vec<BTreeMap<String, Option<String>>>,
        target_pk_columns: Vec<String>,
        cx: &mut Context<'_, Self>,
    ) {
        let (source_columns, target_columns) = match outgoing_columns(&fk, &target_pk_columns) {
            Ok(columns) => columns,
            Err(error) => {
                self.reference_error_toast(error, cx);
                return;
            }
        };
        match build_reference_filters(&row_maps, &source_columns, &target_columns) {
            Ok(filters) => self.select_table_with_filters(
                connection_index,
                database,
                target_table,
                false,
                filters,
                cx,
            ),
            Err(error) => self.reference_error_toast(error, cx),
        }
    }

    /// Open the 引用表 modal for the current table and the row(s) a menu action was aimed at.
    pub(super) fn start_references_dialog(
        &mut self,
        connection_index: usize,
        database: String,
        table: String,
        rows: Vec<BTreeMap<String, Option<String>>>,
        source_pk_columns: Vec<String>,
        cx: &mut Context<'_, Self>,
    ) {
        if rows.is_empty() {
            self.reference_error_toast(ReferenceFilterError::NoKeyValues, cx);
            return;
        }
        let token = self.next_references_token.wrapping_add(1);
        self.next_references_token = token;
        self.references_dialog = Some(ReferencesDialog {
            connection_index,
            database: database.clone(),
            table: table.clone(),
            rows,
            source_pk_columns,
            token,
            loading: true,
            loaded: false,
            error: None,
            entries: Vec::new(),
        });
        let Some(connection) = self.connection_arc(connection_index) else {
            if let Some(dialog) = self.references_dialog.as_mut() {
                dialog.loading = false;
                dialog.loaded = true;
                dialog.error = Some(t!("grid.references.connection_lost").to_string());
            }
            cx.notify();
            return;
        };
        let runtime = self.runtime.clone();
        let connection_id = self
            .connections
            .get(connection_index)
            .map(|node| node.profile.id.clone())
            .unwrap_or_default();
        let virtual_structures = self.grid_virtual_structures.clone();
        cx.spawn(async move |this, cx| {
            let source_table = table.clone();
            let database_scan = database.clone();
            let connection_id_scan = connection_id.clone();
            let virtual_scan = virtual_structures.clone();
            let result = runtime
                .spawn(async move {
                    let tables = connection.list_tables(&database).await?;
                    let mut entries = Vec::new();
                    for table in tables {
                        if matches!(table.kind, dbear_core::ObjectKind::View) {
                            continue;
                        }
                        if let Ok(schema) = connection.table_schema(&database, &table.name).await {
                            for fk in schema.foreign_keys {
                                if fk_references_table(&fk, &source_table) {
                                    entries.push(ReferenceEntry {
                                        table: table.name.clone(),
                                        fk,
                                    });
                                }
                            }
                        }
                        if !connection_id_scan.is_empty() {
                            let key = format!(
                                "{connection_id_scan}\u{1f}{database_scan}\u{1f}{}",
                                table.name
                            );
                            if let Some(structure) = virtual_scan.get(&key) {
                                for virtual_fk in &structure.foreign_keys {
                                    let Some(fk) =
                                        super::grid_virtual::virtual_foreign_key_def(virtual_fk)
                                    else {
                                        continue;
                                    };
                                    if fk_references_table(&fk, &source_table) {
                                        entries.push(ReferenceEntry {
                                            table: table.name.clone(),
                                            fk,
                                        });
                                    }
                                }
                            }
                        }
                    }
                    Ok::<Vec<ReferenceEntry>, Error>(entries)
                })
                .await;
            let outcome = match result {
                Ok(Ok(entries)) => Ok(entries),
                Ok(Err(error)) => Err(error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            let _ = this.update(cx, |app, cx| {
                let Some(dialog) = app.references_dialog.as_mut() else {
                    return;
                };
                if dialog.token != token {
                    return;
                }
                dialog.loading = false;
                dialog.loaded = true;
                match outcome {
                    Ok(mut entries) => {
                        entries.sort_by(|a, b| {
                            a.table
                                .to_lowercase()
                                .cmp(&b.table.to_lowercase())
                                .then_with(|| a.fk.name.cmp(&b.fk.name))
                        });
                        dialog.entries = entries;
                        dialog.error = None;
                    }
                    Err(error) => dialog.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn close_references_dialog(&mut self, cx: &mut Context<'_, Self>) {
        if self.references_dialog.take().is_some() {
            cx.notify();
        }
    }

    fn select_reference_entry(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.references_dialog.as_ref() else {
            return;
        };
        let Some(entry) = dialog.entries.get(index).cloned() else {
            return;
        };
        let connection_index = dialog.connection_index;
        let database = dialog.database.clone();
        let rows = dialog.rows.clone();
        let source_pk_columns = dialog.source_pk_columns.clone();
        self.references_dialog = None;
        let (source_columns, target_columns) = match incoming_columns(&entry.fk, &source_pk_columns)
        {
            Ok(columns) => columns,
            Err(error) => {
                self.reference_error_toast(error, cx);
                cx.notify();
                return;
            }
        };
        match build_reference_filters(&rows, &source_columns, &target_columns) {
            Ok(filters) => self.select_table_with_filters(
                connection_index,
                database,
                entry.table,
                false,
                filters,
                cx,
            ),
            Err(error) => self.reference_error_toast(error, cx),
        }
        cx.notify();
    }

    /// The grid context menu's 引用导航 submenu: outgoing foreign keys of the current table plus
    /// the 引用本表的表… entry that opens the reverse-reference dialog.
    pub(super) fn grid_references_submenu_item(
        &self,
        grid: Entity<GridView>,
        cell: Option<(usize, usize)>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> PopupMenuItem {
        let (
            connection_index,
            database,
            table,
            row_maps,
            source_pk,
            foreign_keys,
            physical_state,
            clicked_column,
        ) = {
            let grid = grid.read(cx);
            let Some(connection_index) = self.connection_index_of(&grid.state.connection) else {
                return PopupMenuItem::new(t!("grid.references.menu").to_string()).disabled(true);
            };
            let clicked_column = cell
                .and_then(|(_, column)| grid.state.columns.get(column))
                .map(|column| column.name.clone());
            (
                connection_index,
                grid.state.database.clone(),
                grid.state.table.clone(),
                selected_row_maps(grid, cell),
                primary_key_columns(grid),
                grid.all_foreign_keys(),
                grid.foreign_keys.clone(),
                clicked_column,
            )
        };

        let mut items: Vec<PopupMenuItem> = Vec::new();
        if !foreign_keys.is_empty() {
            let mut ordered: Vec<ForeignKeyDef> = foreign_keys;
            if let Some(column) = clicked_column.as_ref() {
                ordered.sort_by_key(|fk| {
                    !fk.columns
                        .iter()
                        .any(|name| name.eq_ignore_ascii_case(column))
                });
            }
            for fk in ordered {
                let target = reference_target_table(&fk);
                let detail = if fk.name.trim().is_empty() {
                    fk.columns.join(", ")
                } else {
                    fk.name.clone()
                };
                let label = t!(
                    "grid.references.goto",
                    table = target.as_str(),
                    detail = detail.as_str()
                )
                .to_string();
                let database_call = database.clone();
                let row_maps_call = row_maps.clone();
                items.push(PopupMenuItem::new(label).on_click(cx.listener(
                    move |this, _event, _window, cx| {
                        this.context_menu = None;
                        this.navigate_foreign_key(
                            connection_index,
                            database_call.clone(),
                            fk.clone(),
                            row_maps_call.clone(),
                            cx,
                        );
                        cx.notify();
                    },
                )));
            }
        } else {
            match physical_state {
                Some(Loadable::Loaded(_)) => {
                    items.push(
                        PopupMenuItem::new(t!("grid.references.no_foreign_keys").to_string())
                            .disabled(true),
                    );
                }
                Some(Loadable::Failed(_)) => {
                    items.push(
                        PopupMenuItem::new(t!("grid.references.foreign_keys_failed").to_string())
                            .disabled(true),
                    );
                }
                _ => {
                    items.push(
                        PopupMenuItem::new(t!("grid.references.loading_foreign_keys").to_string())
                            .disabled(true),
                    );
                }
            }
        }
        items.push(PopupMenuItem::separator());
        let reverse_enabled = !row_maps.is_empty();
        let database_call = database.clone();
        let table_call = table.clone();
        let row_maps_call = row_maps.clone();
        let source_pk_call = source_pk.clone();
        let reverse = PopupMenuItem::new(t!("grid.references.open_reverse").to_string())
            .disabled(!reverse_enabled)
            .on_click(cx.listener(move |this, _event, _window, cx| {
                this.context_menu = None;
                this.start_references_dialog(
                    connection_index,
                    database_call.clone(),
                    table_call.clone(),
                    row_maps_call.clone(),
                    source_pk_call.clone(),
                    cx,
                );
                cx.notify();
            }));
        items.push(reverse);

        let menu = PopupMenu::build(window, cx, move |menu, _, _| {
            let mut menu = menu.min_w(px(230.0));
            for item in items {
                menu = menu.item(item);
            }
            menu
        });
        PopupMenuItem::submenu(t!("grid.references.menu").to_string(), menu)
    }

    pub(super) fn references_dialog_footer(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_end()
            .w_full()
            .h(px(46.0))
            .child(ui::button(
                "references-close",
                t!("common.close").to_string(),
                ButtonKind::Normal,
                theme,
                cx.listener(|this, _event, _window, cx| this.close_references_dialog(cx)),
            ))
    }

    pub(super) fn references_dialog_body(&self, cx: &mut Context<'_, Self>) -> AnyElement {
        let theme = self.theme;
        let Some(dialog) = self.references_dialog.as_ref() else {
            return div().into_any_element();
        };
        let mut body = div().flex().flex_col().gap_2().w_full();
        if let Some(error) = dialog.error.as_ref() {
            body = body.child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgb(theme.danger))
                    .child(t!("grid.references.error", error = error.as_str()).to_string()),
            );
        }
        if dialog.loading && dialog.entries.is_empty() {
            return body
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .h(px(140.0))
                        .w_full()
                        .text_size(px(12.0))
                        .text_color(rgb(theme.text_muted))
                        .child(t!("grid.references.loading").to_string()),
                )
                .into_any_element();
        }
        if dialog.entries.is_empty() {
            if dialog.error.is_none() {
                body = body.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .h(px(120.0))
                        .w_full()
                        .text_size(px(12.0))
                        .text_color(rgb(theme.text_muted))
                        .child(
                            t!("grid.references.none", table = dialog.table.as_str()).to_string(),
                        ),
                );
            }
            return body.into_any_element();
        }
        let mut list = div()
            .id("references-list")
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .max_h(px(320.0))
            .rounded_md()
            .border_1()
            .border_color(rgb(theme.border))
            .bg(rgb(theme.input_bg));
        for (index, entry) in dialog.entries.iter().enumerate() {
            let referenced = if entry.fk.referenced_columns.is_empty() {
                dialog.source_pk_columns.join(", ")
            } else {
                entry.fk.referenced_columns.join(", ")
            };
            let mapping = format!("{} → {}", entry.fk.columns.join(", "), referenced);
            let title = if entry.fk.name.trim().is_empty() {
                entry.table.clone()
            } else {
                format!("{} ({})", entry.table, entry.fk.name)
            };
            list = list.child(
                div()
                    .id(SharedString::from(format!("references-hit-{index}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .h(px(30.0))
                    .flex_none()
                    .cursor_pointer()
                    .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.select_reference_entry(index, cx);
                    }))
                    .child(tree_icon("icons/reference.svg", theme.primary))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(12.0))
                            .child(title),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.0))
                            .text_color(rgb(theme.text_muted))
                            .child(mapping),
                    ),
            );
        }
        body.child(list).into_any_element()
    }

    pub(super) fn open_references_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let app = cx.entity();
        window.open_dialog(cx, move |dialog, _window, cx| {
            let (title, footer) = app.update(cx, |app, cx| {
                let table = app
                    .references_dialog
                    .as_ref()
                    .map(|dialog| dialog.table.clone())
                    .unwrap_or_default();
                (
                    t!("grid.references.title", table = table).to_string(),
                    app.references_dialog_footer(cx).into_any_element(),
                )
            });
            let content_app = app.clone();
            let close_app = app.downgrade();
            let on_close = app.downgrade();
            dialog
                .entrance(DIALOG_ENTRANCE)
                .title(title)
                .w(px(640.0))
                .centered()
                .content(move |content, _window, cx| {
                    let body = content_app.update(cx, |app, cx| app.references_dialog_body(cx));
                    content.child(body)
                })
                .footer(footer)
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(t!("common.close").to_string())
                        .show_cancel(false)
                        .on_ok(move |_, _, cx| {
                            let _ = close_app.update(cx, |app, cx| app.close_references_dialog(cx));
                            true
                        }),
                )
                .on_close(move |_, _, cx| {
                    let _ = on_close.update(cx, |app, cx| app.close_references_dialog(cx));
                })
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fk(
        name: &str,
        columns: &[&str],
        schema: &str,
        table: &str,
        referenced: &[&str],
    ) -> ForeignKeyDef {
        ForeignKeyDef {
            name: name.to_string(),
            columns: columns.iter().map(|column| column.to_string()).collect(),
            referenced_schema: schema.to_string(),
            referenced_table: table.to_string(),
            referenced_columns: referenced.iter().map(|column| column.to_string()).collect(),
            on_delete: String::new(),
            on_update: String::new(),
        }
    }

    fn row(pairs: &[(&str, Option<&str>)]) -> BTreeMap<String, Option<String>> {
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.map(str::to_string)))
            .collect()
    }

    #[test]
    fn foreign_keys_match_schema_qualified_tables() {
        let order_fk = fk("fk_orders_user", &["user_id"], "public", "users", &["id"]);
        assert!(fk_references_table(&order_fk, "public.users"));
        assert!(fk_references_table(&order_fk, "users"));
        assert!(!fk_references_table(&order_fk, "public.orders"));
        assert!(!fk_references_table(&order_fk, "other.users"));
        let bare = fk("fk_a", &["a_id"], "", "parents", &["id"]);
        assert!(fk_references_table(&bare, "parents"));
        assert!(fk_references_table(&bare, "main.parents"));
    }

    #[test]
    fn target_table_qualification_keeps_schemas_and_existing_qualifiers() {
        let qualified = fk("fk", &["a"], "public", "users", &["id"]);
        assert_eq!(reference_target_table(&qualified), "public.users");
        let same_database = fk("fk", &["a"], "", "users", &["id"]);
        assert_eq!(reference_target_table(&same_database), "users");
        let already_qualified = fk("fk", &["a"], "public", "public.users", &["id"]);
        assert_eq!(reference_target_table(&already_qualified), "public.users");
    }

    #[test]
    fn implicit_referenced_columns_fall_back_to_primary_keys() {
        let implicit = fk("fk_1", &["user_id"], "", "users", &[]);
        assert_eq!(
            outgoing_columns(&implicit, &["id".to_string()]),
            Ok((vec!["user_id".to_string()], vec!["id".to_string()]))
        );
        assert_eq!(
            outgoing_columns(&implicit, &[]),
            Err(ReferenceFilterError::MissingColumns)
        );
        let explicit = fk("fk_2", &["a", "b"], "", "t", &["x", "y"]);
        assert_eq!(
            outgoing_columns(&explicit, &["pk".to_string()]),
            Ok((
                vec!["a".to_string(), "b".to_string()],
                vec!["x".to_string(), "y".to_string()]
            ))
        );
        assert_eq!(
            incoming_columns(&implicit, &["id".to_string()]),
            Ok((vec!["id".to_string()], vec!["user_id".to_string()]))
        );
    }

    #[test]
    fn filters_use_single_row_conditions_and_or_groups_for_many_rows() {
        let rows = vec![row(&[("user_id", Some("1"))])];
        let filters = build_reference_filters(&rows, &["user_id".to_string()], &["id".to_string()])
            .expect("filter");
        assert_eq!(
            filters,
            vec![FilterNode::Condition(FilterCondition {
                column: "id".to_string(),
                operator: FilterOperator::Equal,
                value: "1".to_string(),
                value2: String::new(),
                values: Vec::new(),
                conjunction: FilterConjunction::And,
                enabled: true,
            })]
        );

        let rows = vec![
            row(&[("a", Some("1")), ("b", Some("x"))]),
            row(&[("a", Some("2")), ("b", Some("y"))]),
            row(&[("a", Some("1")), ("b", Some("x"))]),
        ];
        let filters = build_reference_filters(
            &rows,
            &["a".to_string(), "b".to_string()],
            &["ta".to_string(), "tb".to_string()],
        )
        .expect("filter");
        assert_eq!(filters.len(), 2);
        match (&filters[0], &filters[1]) {
            (FilterNode::Group(first), FilterNode::Group(second)) => {
                assert_eq!(first.conjunction, FilterConjunction::And);
                assert_eq!(second.conjunction, FilterConjunction::Or);
                assert_eq!(first.children.len(), 2);
                assert_eq!(second.children.len(), 2);
            }
            other => panic!("expected two groups, got {other:?}"),
        }
    }

    #[test]
    fn null_keys_are_skipped_and_all_null_rows_report_no_key_values() {
        let rows = vec![row(&[("user_id", None)]), row(&[("user_id", Some("2"))])];
        let filters = build_reference_filters(&rows, &["user_id".to_string()], &["id".to_string()])
            .expect("filter");
        assert_eq!(filters.len(), 1);
        let only_null = vec![row(&[("user_id", None)])];
        assert_eq!(
            build_reference_filters(&only_null, &["user_id".to_string()], &["id".to_string()]),
            Err(ReferenceFilterError::NoKeyValues)
        );
        let empty = vec![row(&[("user_id", Some(""))])];
        assert_eq!(
            build_reference_filters(&empty, &["user_id".to_string()], &["id".to_string()]),
            Err(ReferenceFilterError::NoKeyValues)
        );
        assert_eq!(
            build_reference_filters(
                &rows,
                &["a".to_string(), "b".to_string()],
                &["x".to_string()]
            ),
            Err(ReferenceFilterError::MissingColumns)
        );
    }
}
