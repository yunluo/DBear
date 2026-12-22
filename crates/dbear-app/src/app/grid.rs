use super::*;

/// The table's first page as the driver returned it (before virtual-column sorting/filtering and
/// the field layout are applied), kept in memory so returning to 首页 — the 首页 button, 上一页
/// from page 2, the page box or session restore — reuses the fetched page instead of querying the
/// server again. An explicit refresh, a post-write reload, a structure change, or a change of
/// table/query shape (page size, sort, filter) drops the snapshot.
pub(super) struct FirstPageCache {
    database: String,
    table: String,
    page_size: u64,
    order_by: Vec<dbear_core::SortColumn>,
    filter: Vec<FilterNode>,
    page: dbear_core::TablePage,
}

impl FirstPageCache {
    fn matches(
        &self,
        database: &str,
        table: &str,
        page_size: u64,
        order_by: &[dbear_core::SortColumn],
        filter: &[FilterNode],
    ) -> bool {
        self.database == database
            && self.table == table
            && self.page_size == page_size
            && self.order_by == order_by
            && self.filter == filter
    }
}

/// The pager's page box: a digits-only [`TextInput`], so caret, mouse selection, clipboard and
/// IME all come from the shared field. Enter jumps to the typed page and Escape restores the
/// current one; the text stays in [`GridView::page_input`], which the navigation buttons rewrite.
pub(super) fn make_page_input(
    theme: Theme,
    text: String,
    weak: WeakEntity<GridView>,
    cx: &mut Context<'_, GridView>,
) -> Entity<TextInput> {
    let options = TextInputOptions {
        accepts: Some(Rc::new(|character: char| character.is_ascii_digit())),
        text_size: Some(12.0),
        bare: true,
        // DBeaver centers the page number in its box; the bare input otherwise hugs the left
        // edge of the box (分页数字位置).
        text_align: Some(gpui::TextAlign::Center),
        ..Default::default()
    };
    let change = weak.clone();
    let submit = weak.clone();
    let cancel = weak;
    cx.new(move |cx| {
        TextInput::new(theme, text, options, cx)
            .on_change(Rc::new(move |text, _window, cx| {
                let _ = change.update(cx, |grid, _cx| grid.page_input = text.to_string());
            }))
            .on_submit(Rc::new(move |_window, cx| {
                let _ = submit.update(cx, |grid, cx| grid.commit_page_input(cx));
            }))
            .on_cancel(Rc::new(move |_window, cx| {
                let _ = cancel.update(cx, |grid, cx| grid.sync_page_input(cx));
            }))
    })
}

/// The filter node at `path`, where each element indexes into the previous group's children.
impl AppView {
    pub(super) fn active_grid_id(&self, cx: &App) -> Option<u64> {
        self.active_grid
            .and_then(|index| self.grids.get(index))
            .map(|grid| grid.read(cx).state.id)
    }

    pub(super) fn close_grid(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        if index >= self.grids.len() {
            return;
        }
        self.grids.remove(index);
        self.prune_grid_state(cx);
        match self.active_grid {
            Some(active) if active == index => {
                self.active_grid = if self.grids.is_empty() {
                    None
                } else {
                    Some(index.min(self.grids.len() - 1))
                };
            }
            Some(active) if active > index => self.active_grid = Some(active - 1),
            _ => {}
        }
        self.settle_after_tab_closed(cx);
        cx.notify();
    }

    pub(super) fn close_connection_grids(&mut self, connection: &Arc<dyn Connection>, cx: &App) {
        let active_id = self.active_grid_id(cx);
        self.grids
            .retain(|grid| !Arc::ptr_eq(&grid.read(cx).state.connection, connection));
        self.prune_grid_state(cx);
        self.active_grid = active_id.and_then(|id| {
            self.grids
                .iter()
                .position(|grid| grid.read(cx).state.id == id)
        });
    }

    /// Drop the per-grid side state (sub-tab, DDL editor, property pages and cached properties)
    /// for every grid that is no longer open, so closing a tab does not hold onto them.
    pub(super) fn prune_grid_state(&mut self, cx: &App) {
        let live: std::collections::HashSet<u64> = self
            .grids
            .iter()
            .map(|grid| grid.read(cx).state.id)
            .collect();
        self.grid_sub_tabs.retain(|id, _| live.contains(id));
        self.grid_ddl.retain(|id, _| live.contains(id));
        self.grid_ddl_editors.retain(|id, _| live.contains(id));
        self.grid_props_pages.retain(|id, _| live.contains(id));
        self.grid_table_properties.retain(|id, _| live.contains(id));
        self.props_column_edits.retain(|id, _| live.contains(id));
        self.props_edit_pending.retain(|id, _| live.contains(id));
        if let Some(cell_edit) = &self.props_cell_edit
            && !live.contains(&cell_edit.grid_id)
        {
            self.props_cell_edit = None;
        }
        self.grid_props_header.retain(|id, _| live.contains(id));
        self.grid_props_roles.retain(|id, _| live.contains(id));
        self.grid_props_role.retain(|id, _| live.contains(id));
    }

    /// Close every table/key page opened from one database. Query result grids (`sql` is set)
    /// belong to their query tab, not to the database browser, so they stay open.
    pub(super) fn close_database_grids(
        &mut self,
        connection: &Arc<dyn Connection>,
        database: &str,
        cx: &App,
    ) {
        let active_id = self.active_grid_id(cx);
        self.grids.retain(|grid| {
            let grid = grid.read(cx);
            !(grid.state.sql.is_none()
                && grid.state.database == database
                && Arc::ptr_eq(&grid.state.connection, connection))
        });
        self.prune_grid_state(cx);
        self.active_grid = active_id.and_then(|id| {
            self.grids
                .iter()
                .position(|grid| grid.read(cx).state.id == id)
        });
    }

    pub(super) fn cancel_delete(&mut self, cx: &mut Context<'_, Self>) {
        self.delete_confirm = None;
        cx.notify();
    }

    pub(super) fn confirm_delete(&mut self, cx: &mut Context<'_, Self>) {
        let Some(confirm) = self.delete_confirm.take() else {
            return;
        };
        match confirm {
            DeleteConfirm::Connection { index } => self.delete_connection(index, cx),
            DeleteConfirm::Group { id } => self.delete_group(id, cx),
            DeleteConfirm::Database {
                connection_index,
                name,
            } => self.delete_database(connection_index, name, cx),
            DeleteConfirm::TreeSelection {
                connections,
                groups,
            } => self.delete_tree_selection(connections, groups, cx),
            DeleteConfirm::Table {
                connection_index,
                database_index,
                name,
                operation,
            } => self.run_table_operation(connection_index, database_index, name, operation, cx),
            DeleteConfirm::Tables {
                connection_index,
                database_index,
                names,
            } => self.run_drop_tables(connection_index, database_index, names, cx),
            DeleteConfirm::TablesOperation {
                connection_index,
                database_index,
                names,
                operation,
            } => self.run_table_operations(connection_index, database_index, names, operation, cx),
            DeleteConfirm::SavedQuery { index } => self.delete_saved_query(index, cx),
            DeleteConfirm::SavedQueries { indices } => self.delete_saved_queries(indices, cx),
            DeleteConfirm::BackupFile { index } => self.delete_backup_file(index, cx),
            DeleteConfirm::BackupConfig { index } => self.delete_backup_config(index, cx),
            DeleteConfirm::BackupEntries { files, configs } => {
                self.delete_backups(files, configs, cx)
            }
            DeleteConfirm::DesignRows { design_id, kind } => {
                let target = self
                    .designs
                    .iter()
                    .find(|design| design.read(cx).id == design_id)
                    .cloned();
                if let Some(design) = target {
                    design.update(cx, |design, cx| design.delete_selected(kind, cx));
                }
            }
            DeleteConfirm::User {
                connection_index,
                user,
                host,
                ..
            } => self.delete_user(connection_index, user, host, cx),
            DeleteConfirm::Routine {
                connection_index,
                database_index,
                name,
                kind,
                ..
            } => self.delete_routine(connection_index, database_index, name, kind, cx),
            DeleteConfirm::View {
                connection_index,
                database_index,
                name,
                ..
            } => self.delete_view(connection_index, database_index, name, cx),
            DeleteConfirm::Schema {
                connection_index,
                database_index,
                schema,
            } => self.delete_schema(connection_index, database_index, schema, cx),
            DeleteConfirm::ResourceEntry { target, .. } => self.delete_resource_entry(target, cx),
            DeleteConfirm::BackendAction { pid, cancel } => {
                self.catalog_backend_action(pid, cancel, cx)
            }
        }
        cx.notify();
    }
}

/// What a new row shows and checks for one column, derived from the table schema.
#[derive(Clone, Default)]
pub(super) struct NewRowColumn {
    /// The muted text an untouched new-row cell shows: the default, `(Auto)`, `(Null)`...
    pub(super) hint: String,
    /// The text the cell's editor starts with (an unquoted literal default).
    pub(super) prefill: String,
    /// A `CURRENT_TIMESTAMP`-style default: the editor starts with "now" in this format.
    pub(super) now_format: Option<&'static str>,
    /// `NOT NULL`, no default and not generated: a new row cannot be saved without it.
    pub(super) required: bool,
    /// An `ENUM` column's members, offered by the cell's drop-down. Empty for other types.
    pub(super) members: Vec<String>,
}

impl NewRowColumn {
    pub(super) fn from_def(def: &dbear_core::ColumnDef) -> Self {
        let mut column = Self::from_def_default(def);
        if dbear_core::is_member_list_type(&def.data_type) {
            column.members = dbear_core::parse_member_list(&def.length);
        }
        column
    }

    fn from_def_default(def: &dbear_core::ColumnDef) -> Self {
        if def.auto_increment || !def.identity.trim().is_empty() {
            return Self {
                hint: t!("grid.new_row_auto").to_string(),
                ..Self::default()
            };
        }
        if !def.generated.trim().is_empty() {
            return Self {
                hint: t!("grid.new_row_generated").to_string(),
                ..Self::default()
            };
        }
        let default = def.default.trim();
        if default.is_empty() || default.eq_ignore_ascii_case("null") {
            return Self {
                hint: if def.nullable {
                    "(Null)".to_string()
                } else {
                    String::new()
                },
                required: !def.nullable,
                ..Self::default()
            };
        }
        // A quoted literal ('active', MariaDB's style; '' for an empty string) is unquoted.
        if default.len() >= 2 && default.starts_with('\'') && default.ends_with('\'') {
            let literal = default[1..default.len() - 1].replace("''", "'");
            return Self {
                hint: literal.clone(),
                prefill: literal,
                ..Self::default()
            };
        }
        let lower = default.to_ascii_lowercase();
        if lower.starts_with("current_timestamp") || lower.starts_with("now(") {
            let data_type = def.data_type.to_ascii_lowercase();
            let format = if data_type == "date" {
                "%Y-%m-%d"
            } else if data_type == "time" {
                "%H:%M:%S"
            } else {
                "%Y-%m-%d %H:%M:%S"
            };
            return Self {
                hint: default.to_string(),
                now_format: Some(format),
                ..Self::default()
            };
        }
        // Any other expression (uuid(), a function call) is the server's to evaluate: shown as a
        // hint, never typed into the editor.
        let expression = default.contains('(');
        Self {
            hint: default.to_string(),
            prefill: if expression {
                String::new()
            } else {
                default.to_string()
            },
            ..Self::default()
        }
    }
}

impl GridView {
    /// The number of rows the grid paints without a Find All quick filter: the loaded page plus
    /// any pending insert rows.
    pub(super) fn base_display_row_count(&self) -> usize {
        self.state.rows.len() + self.inserts.len()
    }

    /// The number of rows the grid paints: the quick-filtered page rows followed by any pending
    /// inserts while Find All ("Show matching only") is active, or the whole page otherwise, plus
    /// the child rows of expanded complex cells.
    pub(super) fn display_row_count(&self) -> usize {
        let base = match self.filtered_data_rows.as_ref() {
            Some(rows) => rows.len() + self.inserts.len(),
            None => self.base_display_row_count(),
        };
        if !self.complex_enabled || self.complex_expanded.is_empty() {
            return base;
        }
        let blocks = self.complex_blocks();
        base + blocks.iter().map(|block| block.rows.len()).sum::<usize>()
    }

    /// The displayed row at `row`: a page row, a pending insert, or a child row of an expanded
    /// complex cell. While the Find All quick filter or a virtual-column filter is active, `row`
    /// indexes the filtered display (matching page rows, then pending inserts).
    pub(super) fn row_at(&self, row: usize) -> Option<GridRow> {
        let filtered = self.filtered_data_rows_slice();
        if !self.complex_enabled || self.complex_expanded.is_empty() {
            return filtered_row_origin(filtered, &self.inserts, self.state.rows.len(), row);
        }
        let blocks = self.complex_blocks();
        grid_complex::display_row_origin(
            filtered,
            &self.inserts,
            self.state.rows.len(),
            &blocks,
            row,
        )
    }

    /// The display position of pending insert `index` in the current (possibly filtered) view.
    pub(super) fn insert_display_row(&self, index: usize) -> Option<usize> {
        let base = match self.filtered_data_rows.as_ref() {
            Some(rows) => (index < self.inserts.len()).then(|| rows.len() + index)?,
            None => display_of_insert(&self.inserts, self.state.rows.len(), index)?,
        };
        if !self.complex_enabled || self.complex_expanded.is_empty() {
            return Some(base);
        }
        let shift: usize = self
            .complex_blocks()
            .iter()
            .filter(|block| block.base < base)
            .map(|block| block.rows.len())
            .sum();
        Some(base + shift)
    }

    /// The staged value of a cell, whether it is an existing row's pending edit or a pending
    /// insert row's value. `Some(None)` means an explicit `NULL`; `None` means no staged value.
    pub(super) fn staged_value(&self, row: usize, col: usize) -> Option<&Option<String>> {
        match self.row_at(row)? {
            GridRow::Data(data) => self.state.edits.get(&(data, col)),
            GridRow::Insert(index) => self.inserts.get(index)?.values.get(&col),
            GridRow::ComplexChild { .. } => None,
        }
    }

    /// Add a blank row after the selection (DBeaver's Add row, Alt+Insert) and reveal it.
    pub(super) fn add_insert_row(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.add_rows(false, false, window, cx);
    }

    /// Add a blank row before the selection (DBeaver's Add row (insert before), Shift+Alt+Insert).
    pub(super) fn add_insert_row_before(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.add_rows(true, false, window, cx);
    }

    /// 复制行: copy the selected record(s) right after them (DBeaver's Duplicate row,
    /// Ctrl+Alt+Insert), leaving auto-increment / generated columns unset so the engine assigns
    /// them, then open the in-place editor on the new row's first column.
    pub(super) fn duplicate_row(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.add_rows(false, true, window, cx);
    }

    /// Duplicate the selected record(s) right before them (DBeaver's Duplicate row (insert
    /// before), Ctrl+Shift+Alt+Insert).
    pub(super) fn duplicate_row_before(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.add_rows(true, true, window, cx);
    }

    /// DBeaver's `ResultSetViewer.addNewRow`: add a blank or copied pending row per selected row,
    /// placed in one block before or after each run of consecutive selected rows. `copy` leaves
    /// auto-increment/generated columns unset.
    fn add_rows(
        &mut self,
        before: bool,
        copy: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.state.editable
            || self.state.loading
            || self.busy.is_some()
            || self.state.visible_columns == 0
            || self.state.columns.is_empty()
        {
            return;
        }
        if copy && self.state.key_status.is_some() {
            return;
        }
        // Adding a record is a grid gesture: leave record view first so the new row appears on the
        // grid as usual.
        if self.record_view.is_some() {
            self.exit_record_view(cx);
        }
        // Stage the live editor first (without flushing it to the database), so a copy sees the
        // value the user just typed.
        if self.cell_editor.is_some() {
            if copy {
                self.commit_editor(cx);
            } else {
                self.finish_cell_editor(cx);
            }
        }
        let selected = self.selected_display_rows();
        let sources: Vec<GridRow> = selected
            .iter()
            .filter_map(|&row| self.row_at(row))
            .collect();
        if sources.is_empty() {
            if copy {
                return;
            }
            self.inserts.push(PendingInsert::appended());
            self.new_row_opened(cx);
            self.finish_new_rows(&[self.inserts.len() - 1], copy, window, cx);
            return;
        }
        // Group the selected rows into runs of consecutive display rows; DBeaver calls these
        // partitions and places one new row per selected row as a block before/after each run.
        let mut partitions: Vec<Vec<GridRow>> = Vec::new();
        let mut current: Vec<GridRow> = Vec::new();
        let mut previous: Option<usize> = None;
        for (&display_row, &origin) in selected.iter().zip(sources.iter()) {
            if previous.is_some_and(|prev| display_row != prev + 1) && !current.is_empty() {
                partitions.push(std::mem::take(&mut current));
            }
            current.push(origin);
            previous = Some(display_row);
        }
        if !current.is_empty() {
            partitions.push(current);
        }
        let mut created = Vec::new();
        for partition in partitions {
            let data_anchor = if before {
                partition.iter().find_map(|origin| match origin {
                    GridRow::Data(data) => Some(*data),
                    GridRow::Insert(_) | GridRow::ComplexChild { .. } => None,
                })
            } else {
                partition.iter().rev().find_map(|origin| match origin {
                    GridRow::Data(data) => Some(*data),
                    GridRow::Insert(_) | GridRow::ComplexChild { .. } => None,
                })
            };
            let mut new_rows = Vec::with_capacity(partition.len());
            for origin in partition {
                let values = if copy {
                    self.copy_origin_values(origin)
                } else {
                    BTreeMap::new()
                };
                let (after, row_before) = match (data_anchor, origin) {
                    (Some(data), _) => (Some(data), before),
                    (None, GridRow::Insert(index)) => self
                        .inserts
                        .get(index)
                        .map_or((None, false), |insert| (insert.after, insert.before)),
                    _ => (None, false),
                };
                // A complex child row is display-only; it never seeds a new pending row.
                new_rows.push((values, after, row_before));
            }
            for (values, after, row_before) in new_rows {
                self.inserts.push(PendingInsert {
                    values,
                    after,
                    before: row_before,
                });
                created.push(self.inserts.len() - 1);
            }
        }
        self.new_row_opened(cx);
        self.finish_new_rows(&created, copy, window, cx);
    }

    /// The column values a copied/duplicated row starts with, skipping auto-increment and
    /// generated columns (and binary cells, whose edit text would not round-trip).
    fn copy_origin_values(&self, origin: GridRow) -> BTreeMap<usize, Option<String>> {
        match origin {
            GridRow::Data(data) => duplicate_values(
                &self.state.columns,
                &self.state.column_order,
                &self.state.rows,
                data,
                &self.state.edits,
            ),
            GridRow::Insert(index) => {
                self.inserts
                    .get(index)
                    .map(|source| {
                        source
                            .values
                            .iter()
                            .filter(|(col, _)| {
                                self.state.columns.get(**col).is_none_or(|column| {
                                    !column.auto_increment && !column.generated
                                })
                            })
                            .map(|(col, value)| (*col, value.clone()))
                            .collect()
                    })
                    .unwrap_or_default()
            }
            GridRow::ComplexChild { .. } => BTreeMap::new(),
        }
    }

    /// Select the rows a row action just created, reveal them and (for a single duplicated row)
    /// open its first cell in place, matching the old 复制行 workflow.
    fn finish_new_rows(
        &mut self,
        created: &[usize],
        open_editor: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let mut rows: Vec<usize> = created
            .iter()
            .filter_map(|&index| self.insert_display_row(index))
            .collect();
        rows.sort_unstable();
        rows.dedup();
        let Some(&first) = rows.first() else {
            return;
        };
        let last = *rows.last().unwrap_or(&first);
        let columns = self.state.visible_columns;
        if rows.len() == 1 {
            self.state.selection = Some(CellSelection::new(first, 0));
        } else {
            self.state.selection = Some(CellSelection::single(
                (first, 0),
                (last, columns.saturating_sub(1)),
            ));
        }
        self.list_scroll
            .scroll_to_item(first, ScrollStrategy::Nearest);
        // The new row opens on its first column, so bring the pane back to it even if the user had
        // scrolled right.
        self.hscroll
            .set_offset(Point::new(px(0.0), self.hscroll.offset().y));
        window.focus(&self.focus, cx);
        if open_editor && rows.len() == 1 {
            self.begin_edit((first, 0), None, window, cx);
        }
        cx.notify();
    }

    /// Load the current page, resetting the scroll position (page navigation, sort, filter).
    pub(super) fn load_page(&mut self, cx: &mut Context<'_, Self>) {
        // A write in flight owns the rows; its own reload replaces them when it lands.
        if self.busy.is_some() {
            return;
        }
        // A page the user asked for is not the reload of a save: drop a new row that save was
        // going to open once it landed.
        self.open_row_after_save = None;
        self.load_page_inner(true, true, cx);
    }

    /// Reload the current page without moving the view after a successful write, so the user
    /// keeps their scroll position.
    pub(super) fn reload_after_write(&mut self, cx: &mut Context<'_, Self>) {
        // The write has landed, so its values are exactly what the page will hold. Fold them into
        // the page *before* the reload drops the staged edits: clearing them up front painted
        // every edited cell with its old value for the whole refetch, so a saved cell flashed
        // back and then jumped to the new text.
        let rows: &mut Vec<Vec<CellValue>> = Arc::make_mut(&mut self.state.rows);
        fold_written_edits(rows, &self.state.column_order, &self.state.edits);
        self.invalidate_row_count();
        self.load_page_inner(false, false, cx);
    }

    /// Forget the row total: a filter change, a refresh or a write means the count on screen may
    /// no longer describe the rows the next page comes from.
    fn invalidate_row_count(&mut self) {
        self.total_filter = None;
        self.count_epoch = self.count_epoch.wrapping_add(1);
        self.count_loading = false;
    }

    fn load_page_inner(&mut self, reset_scroll: bool, use_cache: bool, cx: &mut Context<'_, Self>) {
        if self.state.sql.is_some() {
            self.reload_query(reset_scroll, cx);
            return;
        }

        self.state.loading = true;
        self.state.error = None;
        // A reload replaces every row, so the row form's whole-document view must refetch too.
        self.state.document_json = None;
        self.state.document_key = None;
        self.state.document_loading = false;
        self.state.document_error = None;
        // A reload in place (Refresh / F5, after a write) keeps the selected cells.
        if reset_scroll {
            self.state.selection = None;
        }
        self.state.edits.clear();
        self.state.deletes.clear();
        self.state.document_edits.clear();
        self.inserts.clear();
        self.state.undo.clear();
        self.state.redo.clear();
        self.fill_drag = None;
        self.clear_complex_expansion();

        let connection = self.state.connection.clone();
        let database = self.state.database.clone();
        let table = self.state.table.clone();
        let page_index = self.state.page_index;
        let page_size = self.state.page_size;
        let order_by = self.state.sort_columns();
        let filter = self.state.filter_conditions();

        // The first page keeps a snapshot of the driver response, so returning to 首页 (or the
        // session restoring page 1) reuses it instead of running the page query again. A changed
        // table/query shape or a forced fresh load (refresh, post-write reload) drops the snapshot.
        let cache_matches = self
            .first_page_cache
            .as_ref()
            .is_some_and(|cache| cache.matches(&database, &table, page_size, &order_by, &filter));
        if !use_cache || !cache_matches {
            self.first_page_cache = None;
        }
        let cached_page = if use_cache && page_index == 0 {
            self.first_page_cache
                .as_ref()
                .map(|cache| cache.page.clone())
        } else {
            None
        };
        let from_cache = cached_page.is_some();

        // `COUNT(*)` can take tens of seconds on a large table (especially with a filter that has
        // no index), and DBeaver does not calculate the total automatically either. Every page is
        // requested with `skip_total`, so a table's first page paints as soon as that one query
        // returns; a short page (or an engine's inline count) still yields an exact total, and
        // clicking the row-count label runs `COUNT(*)` on demand.
        if self.total_filter.as_ref() != Some(&filter) {
            // The old total belongs to another filter; drop it rather than let the status line
            // claim a count that no longer describes these rows.
            self.state.total_rows = None;
            self.total_filter = None;
            // Abandon an on-demand count for the previous filter.
            self.count_epoch = self.count_epoch.wrapping_add(1);
            self.count_loading = false;
        }

        self.load_epoch = self.load_epoch.wrapping_add(1);
        let load_epoch = self.load_epoch;
        self.selecting_cells = false;
        self.cell_editor = None;
        self.cell_editor_blur_subscription = None;
        self.date_picker = None;
        self.enum_menu = None;
        self.hover_cell = None;
        // A page reload replaces every display row, so an open find session's selection and
        // scope no longer describe the grid.
        self.reset_find_state();
        cx.notify();

        let runtime = self.runtime.clone();
        let fetch_filter = filter.clone();
        let cache_order = order_by.clone();
        let started = std::time::Instant::now();
        cx.spawn(async move |this, cx| {
            let result = if let Some(page) = cached_page {
                Ok(page)
            } else {
                match runtime
                    .spawn(async move {
                        connection
                            .fetch_page(
                                &database,
                                &table,
                                PageRequest::new(page_index, page_size)
                                    .with_order_by(order_by)
                                    .with_filter(fetch_filter)
                                    .with_skip_total(true),
                            )
                            .await
                    })
                    .await
                {
                    Ok(inner) => inner,
                    Err(error) => Err(Error::other(error)),
                }
            };
            let elapsed = started.elapsed();

            let _ = this.update(cx, |grid, cx| {
                // A newer fetch (page turn, filter, refresh) owns the rows and the spinner now.
                if grid.load_epoch != load_epoch {
                    return;
                }
                grid.state.loading = false;
                grid.state.elapsed = Some(elapsed);
                // Consume the explicit-refresh marker now, so a fetch that replaces this one does
                // not leave a stale "refreshed" confirmation behind.
                let refreshed = std::mem::take(&mut grid.refresh_feedback);
                match result {
                    Ok(mut page) => {
                        let row_count = page.rows.len();
                        let inline_total = page.total_rows;
                        if page_index == 0 && !from_cache {
                            grid.first_page_cache = Some(FirstPageCache {
                                database: grid.state.database.clone(),
                                table: grid.state.table.clone(),
                                page_size,
                                order_by: cache_order,
                                filter: filter.clone(),
                                page: page.clone(),
                            });
                        }
                        // An empty page past the first means the requested offset is at or beyond
                        // the end. With no automatic total to clamp against, step back to the
                        // last real page instead of painting an empty grid: a sequential Next
                        // from the previous full page proves that page is the last one, and its
                        // offset is the exact total.
                        if row_count == 0 && page_index > 0 && grid.state.total_rows.is_none() {
                            let (target, total) =
                                recover_past_end_page(page_index, grid.loaded_page, page_size);
                            grid.state.page_index = target;
                            if let Some(total) = total {
                                grid.state.total_rows = Some(total);
                                grid.total_filter = Some(filter.clone());
                            }
                            grid.sync_page_input(cx);
                            grid.load_page(cx);
                            cx.notify();
                            return;
                        }
                        // DBeaver's client-side ordering for virtual (custom) attributes: sort the
                        // fetched page in memory before installing it, once the server ordering
                        // (if any) has produced the page.
                        grid.sort_page_by_virtual_columns(
                            &mut page.rows,
                            &mut page.row_keys,
                            &page.columns,
                        );
                        // The widths carry over by column name when the user has dragged column
                        // edges, so paging/sorting does not snap them back.
                        let previous_columns = grid.state.columns.clone();
                        let previous_widths = grid.state.column_widths.clone();
                        let manual = grid.state.manual_column_widths;
                        let widths = page_column_widths_with(
                            &page.columns,
                            &page.rows,
                            &previous_columns,
                            &previous_widths,
                            manual,
                            grid.presentation_prefs(cx).calc_column_width_by_values,
                        );
                        grid.state
                            .install_page(page.columns, page.rows, widths, page.row_keys);
                        // The virtual-column value filter is client-side over the loaded page, so
                        // a new page recomputes which rows it keeps.
                        grid.refresh_filtered_data_rows();
                        grid.open_requested_new_row(cx);
                        let grouping_rebuilt = grid.sync_grouping_with_base(cx);
                        // An explicit refresh or a post-write reload (no scroll reset) can change
                        // the rows under an unchanged filter, so the open grouping panel re-runs.
                        if !grouping_rebuilt
                            && !reset_scroll
                            && grid.grouping.open
                            && !grid.grouping.attributes.is_empty()
                        {
                            grid.grouping_rebuild(cx);
                        }
                        if row_count > 0 {
                            grid.loaded_page = Some(page_index);
                        }
                        // The page is fetched with `skip_total`; a short page still reveals the
                        // exact total without an extra scan (the common shape of a narrow filter),
                        // and an engine that counts inline wins too.
                        let total = inline_total.or_else(|| {
                            (row_count > 0 || page_index == 0)
                                .then(|| known_total_from_page(page_index, page_size, row_count))
                                .flatten()
                        });
                        if let Some(total) = total {
                            grid.state.total_rows = Some(total);
                            grid.total_filter = Some(filter.clone());
                            if grid.count_loading {
                                // A short page answered the total; drop the pending count.
                                grid.count_epoch = grid.count_epoch.wrapping_add(1);
                                grid.count_loading = false;
                            }
                        }
                        // Drop a kept selection that no longer fits the reloaded page.
                        let (rows, cols) = (grid.display_row_count(), grid.display_column_count());
                        if grid.state.selection.as_ref().is_some_and(|selection| {
                            selection.rows().1 >= rows || selection.cols().1 >= cols
                        }) {
                            grid.state.selection = None;
                        }
                        // A freshly loaded page opens with its first record selected, so the
                        // status bar and keyboard navigation start on real data instead of an
                        // empty grid. A kept selection (refresh / reload after a write) wins.
                        if grid.state.selection.is_none()
                            && !grid.state.rows.is_empty()
                            && grid.state.visible_columns > 0
                        {
                            grid.state.selection = Some(CellSelection::new(0, 0));
                        }
                        if grid.field_filter_open {
                            // Keep the in-progress draft, but fold in any field the table has
                            // gained since the popup opened so it is still listable.
                            grid.field_filter_draft.order = grid
                                .field_filter_draft
                                .resolved_order(&grid.state.all_columns);
                        }
                        grid.state.error = None;
                        // An empty page keeps the kit's empty state rather than opening with a
                        // blank insert row: the grid has nothing to paint until the user asks for
                        // a record (Insert / "+").
                        if reset_scroll {
                            grid.reset_scroll();
                        }
                        if refreshed {
                            grid.show_refresh_toast(
                                ToastKind::Success,
                                t!("grid.refreshed").to_string(),
                                cx,
                            );
                        }
                    }
                    Err(error) => {
                        grid.state.error = Some(error.to_string());
                    }
                }
                grid.sync_page_input(cx);
                cx.notify();
                // The scroll extents are only known after this frame's paint, so schedule one
                // more frame to reveal the scrollbars without waiting for a hover/resize.
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(32))
                        .await;
                    let _ = this.update(cx, |_, cx| cx.notify());
                })
                .detach();
            });
        })
        .detach();
    }

    /// DBeaver's row-count action: calculate the table's exact total row count on demand when the
    /// status line only has the fetched page count (`1,000+`).
    pub(super) fn calculate_row_count(&mut self, cx: &mut Context<'_, Self>) {
        if self.state.sql.is_some()
            || self.state.loading
            || self.state.total_rows.is_some()
            || self.state.rows.is_empty()
        {
            self.pending_jump_last = false;
            return;
        }
        if self.count_loading {
            // A count is already running: 末页's jump happens when that count lands.
            return;
        }
        let connection = self.state.connection.clone();
        let database = self.state.database.clone();
        let table = self.state.table.clone();
        let filter = self.state.filter_conditions();
        let counted_filter = filter.clone();
        let runtime = self.runtime.clone();
        self.count_loading = true;
        self.count_epoch = self.count_epoch.wrapping_add(1);
        let count_epoch = self.count_epoch;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = match runtime
                .spawn(async move { connection.count_rows(&database, &table, &filter).await })
                .await
            {
                Ok(inner) => inner,
                Err(error) => Err(Error::other(error)),
            };
            let _ = this.update(cx, |grid, cx| {
                if grid.count_epoch != count_epoch {
                    return;
                }
                grid.count_loading = false;
                match result {
                    Ok(Some(total)) => {
                        grid.state.total_rows = Some(total);
                        grid.total_filter = Some(counted_filter);
                        // 末页 clicked while the total was unknown: jump to the page the count
                        // just revealed.
                        if grid.pending_jump_last {
                            grid.pending_jump_last = false;
                            grid.jump_to_last_page(cx);
                        }
                    }
                    Ok(None) => {
                        grid.pending_jump_last = false;
                    }
                    Err(error) => {
                        grid.pending_jump_last = false;
                        grid.show_refresh_toast(
                            ToastKind::Error,
                            format!("{}: {error}", t!("grid.row_count_failed")),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Put the grid's rows back at the top. Used when the row set changes identity (page turn,
    /// sort/filter); `reload_after_write` skips it so a write or refresh does not jump the view.
    /// The horizontal position is deliberately kept: sorting or filtering reuses the same
    /// columns, and snapping them back to the first column made the user lose the width they
    /// had scrolled to. The handle clamps the offset itself when a new column set is narrower.
    ///
    /// The tracked handle is reused rather than replaced: a fresh handle knows no viewport until
    /// its first paint, and the scrollbar painted from that zero viewport a full-length thumb for
    /// a frame, which made applying a filter or a sort (or turning a page) flicker — even when the
    /// new rows all fit and no scrollbar was needed.
    fn reset_scroll(&mut self) {
        let mut scroll = self.list_scroll.0.borrow_mut();
        scroll.deferred_scroll_to_item = None;
        scroll.base_handle.set_offset(Point::default());
    }

    fn reload_query(&mut self, reset_scroll: bool, cx: &mut Context<'_, Self>) {
        let Some(sql) = self.state.sql.clone() else {
            return;
        };
        let connection = self.state.connection.clone();
        let database = self.state.database.clone();
        let table = self.state.table.clone();
        let editable = self.state.editable;
        self.state.loading = true;
        self.state.error = None;
        self.state.selection = None;
        self.state.document_json = None;
        self.state.document_key = None;
        self.state.document_loading = false;
        self.state.document_error = None;
        self.state.edits.clear();
        self.state.deletes.clear();
        self.state.document_edits.clear();
        self.inserts.clear();
        self.state.undo.clear();
        self.state.redo.clear();
        self.clear_complex_expansion();
        self.cell_editor = None;
        self.cell_editor_blur_subscription = None;
        self.date_picker = None;
        self.fill_drag = None;
        // The query result rows are about to be replaced, so the old display-row addresses
        // (selection, find overlay, quick filter) no longer describe the grid.
        self.reset_find_state();
        cx.notify();

        let runtime = self.runtime.clone();
        let started = std::time::Instant::now();
        cx.spawn(async move |this, cx| {
            let query_database = (!database.is_empty()).then(|| database.clone());
            let query_connection = connection.clone();
            let result = match runtime
                .spawn(async move {
                    query_connection
                        .execute_query(query_database.as_deref(), &sql)
                        .await
                })
                .await
            {
                Ok(inner) => inner,
                Err(error) => Err(Error::other(error)),
            };
            let elapsed = started.elapsed();

            // `execute_query` only returns result-set metadata, so re-attach the catalog's
            // primary-key/data-type flags. Without them a later edit would use every column as
            // the row key, binding `NULL` numeric columns as `''` (MySQL 1292).
            let catalog_columns = if editable && !table.is_empty() {
                let column_connection = connection.clone();
                let column_database = database.clone();
                let column_table = table.clone();
                match runtime
                    .spawn(async move {
                        column_connection
                            .columns(&column_database, &column_table)
                            .await
                    })
                    .await
                {
                    Ok(inner) => inner.ok(),
                    Err(_) => None,
                }
            } else {
                None
            };

            let _ = this.update(cx, |grid, cx| {
                grid.state.loading = false;
                grid.state.elapsed = Some(elapsed);
                let refreshed = std::mem::take(&mut grid.refresh_feedback);
                match result {
                    Ok(mut query_result) => {
                        if let Some(catalog_columns) = catalog_columns {
                            for column in query_result.columns.iter_mut() {
                                if let Some(found) = catalog_columns
                                    .iter()
                                    .find(|candidate| candidate.name == column.name)
                                {
                                    column.primary_key = found.primary_key;
                                    column.auto_increment = found.auto_increment;
                                    column.generated = found.generated;
                                    column.data_type = found.data_type.clone();
                                    column.complex = found.complex.clone();
                                }
                            }
                        }
                        let total = query_result.rows.len() as u64;
                        // A query grid has no table to key a field layout on, so it always shows
                        // every column in the statement's own order.
                        let widths = compute_column_widths_with(
                            &query_result.columns,
                            &query_result.rows,
                            grid.presentation_prefs(cx).calc_column_width_by_values,
                        );
                        grid.state.install_page(
                            query_result.columns,
                            query_result.rows,
                            widths,
                            Vec::new(),
                        );
                        grid.open_requested_new_row(cx);
                        let grouping_rebuilt = grid.sync_grouping_with_base(cx);
                        if !grouping_rebuilt
                            && grid.grouping.open
                            && !grid.grouping.attributes.is_empty()
                        {
                            grid.grouping_rebuild(cx);
                        }
                        grid.state.total_rows = Some(total);
                        grid.state.page_index = 0;
                        grid.state.page_size = total.max(1);
                        grid.state.error = None;
                        if reset_scroll {
                            grid.reset_scroll();
                        }
                        if refreshed {
                            grid.show_refresh_toast(
                                ToastKind::Success,
                                t!("grid.refreshed").to_string(),
                                cx,
                            );
                        }
                    }
                    Err(error) => grid.state.error = Some(error.to_string()),
                }
                grid.sync_page_input(cx);
                cx.notify();
                // Same as `load_page`: measure the scroll extents on a follow-up frame so the
                // scrollbars show up as soon as the results paint.
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(32))
                        .await;
                    let _ = this.update(cx, |_, cx| cx.notify());
                })
                .detach();
            });
        })
        .detach();
    }

    pub(super) fn next_page(&mut self, cx: &mut Context<'_, Self>) {
        if self.guard_pending(GridNav::Next, cx) {
            return;
        }
        self.next_page_now(cx);
    }

    pub(super) fn next_page_now(&mut self, cx: &mut Context<'_, Self>) {
        if self.state.has_next() {
            self.state.page_index += 1;
        }
        self.sync_page_input(cx);
        self.load_page(cx);
    }

    pub(super) fn prev_page(&mut self, cx: &mut Context<'_, Self>) {
        if self.guard_pending(GridNav::Prev, cx) {
            return;
        }
        self.prev_page_now(cx);
    }

    pub(super) fn prev_page_now(&mut self, cx: &mut Context<'_, Self>) {
        self.state.page_index = self.state.page_index.saturating_sub(1);
        self.sync_page_input(cx);
        self.load_page(cx);
    }

    pub(super) fn first_page(&mut self, cx: &mut Context<'_, Self>) {
        if self.guard_pending(GridNav::First, cx) {
            return;
        }
        self.first_page_now(cx);
    }

    pub(super) fn first_page_now(&mut self, cx: &mut Context<'_, Self>) {
        self.state.page_index = 0;
        self.sync_page_input(cx);
        self.load_page(cx);
    }

    pub(super) fn last_page(&mut self, cx: &mut Context<'_, Self>) {
        if self.guard_pending(GridNav::Last, cx) {
            return;
        }
        self.last_page_now(cx);
    }

    pub(super) fn last_page_now(&mut self, cx: &mut Context<'_, Self>) {
        if self.state.last_page().is_none() {
            // No known total yet: run the on-demand count (the same one the row-count label
            // runs) and jump to the last page it reveals once it lands. An empty page already
            // sits on the last one.
            if self.state.rows.is_empty() {
                return;
            }
            self.pending_jump_last = true;
            self.calculate_row_count(cx);
            return;
        }
        self.jump_to_last_page(cx);
    }

    fn jump_to_last_page(&mut self, cx: &mut Context<'_, Self>) {
        let Some(last) = self.state.last_page() else {
            return;
        };
        self.state.page_index = last;
        self.sync_page_input(cx);
        self.load_page(cx);
    }

    pub(super) fn sync_page_input(&mut self, cx: &mut Context<'_, Self>) {
        self.page_input = (self.state.page_index + 1).to_string();
        let text = self.page_input.clone();
        self.page_input_view
            .update(cx, |input, cx| input.set_text(text, cx));
    }

    /// The text the page box holds right now, including a keystroke the shared field has not
    /// flushed back to [`Self::page_input`] yet (Enter can arrive before the next render).
    fn page_text_now(&self, cx: &App) -> String {
        self.page_input_view
            .read(cx)
            .current_text(cx)
            .unwrap_or_else(|| self.page_input.clone())
    }

    pub(super) fn commit_page_input(&mut self, cx: &mut Context<'_, Self>) {
        self.page_input = self.page_text_now(cx);
        let requested = self.page_input.trim().parse::<u64>().unwrap_or(1).max(1);
        let target = match self.state.last_page() {
            Some(last) => (requested - 1).min(last),
            None => requested - 1,
        };
        if self.guard_pending(GridNav::Page(target), cx) {
            self.sync_page_input(cx);
            return;
        }
        self.state.page_index = target;
        self.sync_page_input(cx);
        self.load_page(cx);
    }

    pub(super) fn refresh(&mut self, cx: &mut Context<'_, Self>) {
        if self.busy.is_some() || self.guard_pending(GridNav::Refresh, cx) {
            return;
        }
        self.refresh_now(cx);
    }

    /// Run the fetch of an explicit refresh and remember to confirm it once it lands, so the
    /// toolbar / context-menu / F5 refresh never looks like a dropped click.
    fn refresh_now(&mut self, cx: &mut Context<'_, Self>) {
        self.refresh_feedback = true;
        // A plain refresh can land on a changed row set, so the old total is dropped; the fresh
        // page establishes it again if it is short, or the user can click the row count to count.
        self.invalidate_row_count();
        // A plain refresh discards staged edits instead of assuming they were written, so it goes
        // through the load path directly rather than the post-write reload that folds them in.
        self.load_page_inner(false, false, cx);
    }

    /// Drop the cached first page. Called when the table's structure or name changed elsewhere
    /// (designer/property saves, rename, truncate/empty) so the next page load reads it fresh.
    pub(super) fn invalidate_page_cache(&mut self) {
        self.first_page_cache = None;
    }

    /// Track which header cell the pointer is over so only that column reveals its sort badge.
    pub(super) fn set_sort_hover(
        &mut self,
        index: usize,
        hovered: bool,
        cx: &mut Context<'_, Self>,
    ) {
        let next = if hovered {
            Some(index)
        } else if self.sort_hover == Some(index) {
            None
        } else {
            self.sort_hover
        };
        if next != self.sort_hover {
            self.sort_hover = next;
            cx.notify();
        }
    }

    /// The grid header's sort badge, following DBeaver's `toggleSortOrder`: a column not in the
    /// `ORDER BY` is appended as the last ascending key, an ascending rule flips to descending,
    /// and a descending rule is dropped — so the third click on one column clears it again.
    /// Other columns keep their positions, so repeated header clicks build a multi-key sort.
    /// `force_descending` mirrors DBeaver's Ctrl/Alt click (`ColumnOrder.ASC` / `DESC`): it sets
    /// the direction directly (adding the column with that direction when it was unsorted).
    pub(super) fn toggle_column_sort(
        &mut self,
        column: String,
        force_descending: Option<bool>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.state.sql.is_some() {
            return;
        }
        let mut rules = self.state.sort_rules.clone();
        match rules
            .iter()
            .position(|rule| rule.enabled && rule.column == column)
        {
            None => {
                let mut rule = SortRule::new(column);
                rule.descending = force_descending.unwrap_or(false);
                rules.push(rule);
            }
            Some(index) => match force_descending {
                Some(descending) => rules[index].descending = descending,
                None => {
                    if !rules[index].descending {
                        rules[index].descending = true;
                    } else {
                        rules.remove(index);
                    }
                }
            },
        }
        self.apply_sort_rules(rules, cx);
    }

    /// Install a new `ORDER BY` (the header's sort badge or the column menu) and reload the first
    /// page, behind the unsaved-changes confirmation.
    pub(super) fn apply_sort_rules(&mut self, rules: Vec<SortRule>, cx: &mut Context<'_, Self>) {
        if rules == self.state.sort_rules {
            return;
        }
        if self.guard_pending(GridNav::HeaderSort(rules.clone()), cx) {
            return;
        }
        self.apply_sort_rules_now(rules, cx);
    }

    pub(super) fn apply_sort_rules_now(
        &mut self,
        rules: Vec<SortRule>,
        cx: &mut Context<'_, Self>,
    ) {
        self.state.sort_rules = rules;
        self.state.page_index = 0;
        self.sync_page_input(cx);
        self.load_page(cx);
    }

    /// Install a new filter tree (the 值清单 popup or the column menu) and reload the first page,
    /// behind the unsaved-changes confirmation.
    pub(super) fn apply_filter_nodes(
        &mut self,
        nodes: Vec<FilterNode>,
        cx: &mut Context<'_, Self>,
    ) {
        if nodes == self.state.effective_filter_nodes() {
            return;
        }
        if self.guard_pending(GridNav::ValueFilter(nodes.clone()), cx) {
            return;
        }
        self.apply_filter_nodes_now(nodes, cx);
    }

    pub(super) fn apply_filter_nodes_now(
        &mut self,
        nodes: Vec<FilterNode>,
        cx: &mut Context<'_, Self>,
    ) {
        // The structured tree becomes the one applied filter: any typed expression was already
        // folded into `nodes` by the action, and the bar mirrors the concrete SQL.
        self.state.filters = nodes;
        self.state.filter_expression.clear();
        self.sync_filter_expression_input(cx);
        self.state.page_index = 0;
        self.sync_page_input(cx);
        self.load_page(cx);
    }

    /// Apply the top filter bar's SQL expression (Enter or the run button): like DBeaver's
    /// result filter, the expression becomes the table's `WHERE` and clears the structured filter
    /// conditions. An empty expression clears every filter.
    pub(super) fn apply_filter_expression(&mut self, cx: &mut Context<'_, Self>) {
        if self.state.sql.is_some() || self.state.key_status.is_some() {
            return;
        }
        let expression = self
            .filter_expression_input
            .read(cx)
            .current_text(cx)
            .unwrap_or_else(|| self.filter_expression_text.clone())
            .trim()
            .to_string();
        self.filter_expression_text = expression.clone();
        if self.guard_pending(GridNav::FilterExpression(expression.clone()), cx) {
            return;
        }
        self.apply_filter_expression_now(expression, cx);
    }

    /// The top filter bar's clear button: drop the SQL expression and the filter conditions and
    /// reload the first page.
    pub(super) fn clear_grid_filter_expression(&mut self, cx: &mut Context<'_, Self>) {
        if self.state.sql.is_some() || self.state.key_status.is_some() {
            return;
        }
        if self.guard_pending(GridNav::FilterExpression(String::new()), cx) {
            return;
        }
        self.apply_filter_expression_now(String::new(), cx);
    }

    /// Install a raw SQL `WHERE` expression (empty clears every condition) and reload page 0.
    pub(super) fn apply_filter_expression_now(
        &mut self,
        expression: String,
        cx: &mut Context<'_, Self>,
    ) {
        let expression = expression.trim().to_string();
        self.state.filter_expression = expression;
        self.state.filters.clear();
        self.sync_filter_expression_input(cx);
        self.state.page_index = 0;
        self.sync_page_input(cx);
        self.load_page(cx);
    }

    /// Push the applied expression into the top filter bar's field without echoing it back as an
    /// edit. `pub(super)` because a table that opens with its saved default filter (tree.rs) syncs
    /// the field the same way.
    pub(super) fn sync_filter_expression_input(&mut self, cx: &mut Context<'_, Self>) {
        let text = self.state.filter_bar_text();
        self.filter_expression_text = text.clone();
        self.filter_expression_input
            .update(cx, |input, cx| input.set_text(text, cx));
    }

    pub(super) fn toggle_page_size_menu(&mut self, cx: &mut Context<'_, Self>) {
        if self.page_size_menu_open {
            self.page_size_menu_open = false;
            cx.notify();
            return;
        }
        if self.state.sql.is_some() {
            return;
        }
        self.page_size_menu_open = true;
        cx.notify();
    }

    pub(super) fn close_page_size_menu(&mut self, cx: &mut Context<'_, Self>) {
        if self.page_size_menu_open {
            self.page_size_menu_open = false;
            cx.notify();
        }
    }

    /// Pick a record limit from the pager's drop-up menu: `Some(size)` limits each page to that
    /// many records, `None` removes the limit. Applying refetches the first page, so pending edits
    /// go through the usual confirmation first.
    pub(super) fn choose_record_limit(&mut self, limit: Option<u64>, cx: &mut Context<'_, Self>) {
        if self.state.sql.is_some() {
            self.close_page_size_menu(cx);
            return;
        }
        let limit = limit.map(|size| size.clamp(1, NO_LIMIT_PAGE_SIZE));
        let same = match limit {
            Some(size) => self.limit_records(cx) && self.state.page_size == size,
            None => !self.limit_records(cx),
        };
        if same {
            self.close_page_size_menu(cx);
            return;
        }
        if self.guard_pending(GridNav::PageSize(limit), cx) {
            self.close_page_size_menu(cx);
            return;
        }
        self.apply_record_limit_now(limit, cx);
    }

    pub(super) fn apply_record_limit_now(
        &mut self,
        limit: Option<u64>,
        cx: &mut Context<'_, Self>,
    ) {
        let size = limit.unwrap_or(NO_LIMIT_PAGE_SIZE);
        self.state.page_size = size;
        self.state.page_index = 0;
        if let Some(app) = self.app.upgrade() {
            app.update(cx, |app, cx| {
                app.limit_records = limit.is_some();
                app.page_size = size;
                cx.notify();
            });
        }
        self.page_size_menu_open = false;
        self.sync_page_input(cx);
        self.load_page(cx);
    }

    /// Whether the grid holds edits, inserts or staged deletes that have not been written yet.
    pub(super) fn has_pending_edits(&self) -> bool {
        !self.state.edits.is_empty() || !self.inserts.is_empty() || !self.state.deletes.is_empty()
    }

    /// Up / Down leaving row `row`. Returns `true` when it handled the move itself, so the caller
    /// must not move the cursor:
    ///
    /// - Down on the last row opens a new row below it.
    /// - Up from a new row nothing was typed into removes it again; Down there does nothing.
    /// - Leaving a row never saves: every change waits for the explicit 保存 (a staged model, so
    ///   nothing reaches the database until the user confirms it).
    pub(super) fn leave_row_vertically(
        &mut self,
        row: usize,
        col: usize,
        down: bool,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if self.saving || self.busy.is_some() {
            // The reload that follows a save/delete replaces the rows: moving now would land on
            // stale ones.
            return true;
        }
        let last = self.display_row_count().saturating_sub(1);
        if let Some(GridRow::Insert(index)) = self.row_at(row) {
            let appended = self.inserts[index].after.is_none();
            if appended && self.inserts[index].values.is_empty() {
                if down {
                    return true;
                }
                self.inserts.remove(index);
                let count = self.display_row_count();
                if count > 0 {
                    self.grid_select_cell((row.saturating_sub(1).min(count - 1), col), None, cx);
                } else {
                    self.state.selection = None;
                }
                cx.notify();
                return true;
            }
            if down && row == last && appended {
                // The row stays pending and another new row opens below it.
                self.push_new_row(col, cx);
                return true;
            }
            return false;
        }
        if down && row == last && self.can_add_rows() {
            self.push_new_row(col, cx);
            return true;
        }
        false
    }

    /// Whether new rows can be added to this grid (the "+" button's condition).
    fn can_add_rows(&self) -> bool {
        self.state.editable
            && !self.state.loading
            && self.state.visible_columns > 0
            && !self
                .state
                .key_status
                .as_ref()
                .is_some_and(|status| matches!(status.engine.as_deref(), Some("string" | "json")))
    }

    /// What the table schema says about display column `col`, looked up by name so hiding,
    /// reordering or freezing fields cannot shift another column's default or ENUM members onto
    /// it.
    pub(super) fn new_row_column(&self, col: usize) -> Option<&NewRowColumn> {
        let name = &self.state.columns.get(col)?.name;
        let columns = self.new_row_columns.as_ref()?;
        columns.get(name).or_else(|| {
            columns
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, column)| column)
        })
    }

    /// Append an empty new row and put the cursor on it, in column `col`.
    fn push_new_row(&mut self, col: usize, cx: &mut Context<'_, Self>) {
        self.ensure_new_row_columns(cx);
        self.inserts.push(PendingInsert::appended());
        let row = self.display_row_count() - 1;
        let col = col.min(self.state.visible_columns.saturating_sub(1));
        self.grid_select_cell((row, col), None, cx);
    }

    /// Called right after a page is installed: open the new row a Down asked for while the row
    /// it left was being saved.
    pub(super) fn open_requested_new_row(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(col) = self.open_row_after_save.take()
            && self.can_add_rows_after_load()
        {
            self.push_new_row(col, cx);
        }
    }

    fn can_add_rows_after_load(&self) -> bool {
        self.state.editable && self.state.visible_columns > 0
    }

    /// The text a new row's untouched cell starts with when it is edited: the column's default,
    /// or the current date/time for a `CURRENT_TIMESTAMP` default.
    pub(super) fn new_row_prefill(&self, col: usize) -> String {
        let Some(column) = self.new_row_column(col) else {
            return String::new();
        };
        match column.now_format {
            Some(format) => chrono::Local::now().format(format).to_string(),
            None => column.prefill.clone(),
        }
    }

    /// Load the table's column defaults and requiredness from its schema, once.
    pub(super) fn ensure_new_row_columns(&mut self, cx: &mut Context<'_, Self>) {
        if self.new_row_columns.is_some() || self.new_row_columns_loading {
            return;
        }
        self.new_row_columns_loading = true;
        let connection = self.state.connection.clone();
        let database = self.state.database.clone();
        let table = self.state.table.clone();
        let runtime = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let result = match runtime
                .spawn(async move { connection.table_schema(&database, &table).await })
                .await
            {
                Ok(inner) => inner,
                Err(error) => Err(Error::other(error)),
            };
            let _ = this.update(cx, |grid, cx| {
                grid.new_row_columns_loading = false;
                // Without the schema a new row still works: no hints, and the server reports a
                // missing value itself.
                if let Ok(schema) = result {
                    let columns = schema
                        .columns
                        .iter()
                        .map(|def| (def.name.clone(), NewRowColumn::from_def(def)))
                        .collect();
                    grid.new_row_columns = Some(Arc::new(columns));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// A click that leaves a pending new record: an untouched appended row is dropped (as Up
    /// does), a filled one is saved when auto-save allows it, and a required field that is empty
    /// keeps the record and stops the click. Returns `true` when the click must not move the
    /// cursor.
    pub(super) fn save_new_row_on_click(
        &mut self,
        from_row: usize,
        to_row: usize,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if from_row == to_row || self.saving {
            return false;
        }
        let Some(GridRow::Insert(index)) = self.row_at(from_row) else {
            return false;
        };
        let appended = self
            .inserts
            .get(index)
            .is_some_and(|insert| insert.after.is_none());
        let empty = self
            .inserts
            .get(index)
            .is_some_and(|insert| insert.values.is_empty());
        if appended && empty {
            // The row never held anything: leaving it is the same as Up from an untouched new
            // record, and no other row index moves because an appended row is the last one.
            self.inserts.remove(index);
            cx.notify();
            return false;
        }
        false
    }

    /// The "+" button and Duplicate Row open a new row too, so they load the column defaults.
    pub(super) fn new_row_opened(&mut self, cx: &mut Context<'_, Self>) {
        self.ensure_new_row_columns(cx);
    }

    /// The Discard button and Esc: drop every pending edit and insert, after the same
    /// "Unsaved Changes" confirmation that guards paging and refreshing. With nothing staged
    /// (only an open, unchanged cell editor) it just closes the editor.
    pub(super) fn discard_edits(&mut self, cx: &mut Context<'_, Self>) {
        if !self.guard_pending(GridNav::Discard, cx) {
            self.cancel_edits(cx);
        }
    }

    /// If there are pending edits, ask the app to confirm before `nav` discards them. Returns
    /// `true` when the action was deferred (and must not run now).
    pub(super) fn guard_pending(&mut self, nav: GridNav, cx: &mut Context<'_, Self>) -> bool {
        if !self.has_pending_edits() {
            return false;
        }
        let app = self.app.clone();
        let grid_id = self.state.id;
        let _ = app.update(cx, |app, cx| {
            app.unsaved_confirm = Some(PendingAction::GridDiscard { grid_id, nav });
            cx.notify();
        });
        true
    }

    /// Apply a reference-navigation filter to this grid (referenced/referencing rows). The
    /// pending-edit confirmation is handled by the caller (`select_table_with_filters`) so this
    /// never re-enters `AppView` while it is already being updated.
    pub(super) fn apply_reference_filter_now(
        &mut self,
        filters: Vec<FilterNode>,
        cx: &mut Context<'_, Self>,
    ) {
        self.state.filters = filters;
        self.state.filter_expression.clear();
        self.sync_filter_expression_input(cx);
        self.state.page_index = 0;
        self.sync_page_input(cx);
        self.load_page(cx);
    }

    /// Run a deferred grid navigation after the user confirmed discarding pending edits.
    pub(super) fn run_grid_nav(&mut self, nav: GridNav, cx: &mut Context<'_, Self>) {
        match nav {
            GridNav::Discard => self.cancel_edits(cx),
            GridNav::First => self.first_page_now(cx),
            GridNav::Prev => self.prev_page_now(cx),
            GridNav::Next => self.next_page_now(cx),
            GridNav::Last => self.last_page_now(cx),
            GridNav::Page(target) => {
                self.state.page_index = target;
                self.sync_page_input(cx);
                self.load_page(cx);
            }
            GridNav::HeaderSort(rules) => self.apply_sort_rules_now(rules, cx),
            GridNav::VirtualSort(rules) => self.apply_virtual_sort_rules_now(rules, cx),
            GridNav::ValueFilter(nodes) => self.apply_filter_nodes_now(nodes, cx),
            GridNav::SetFilters(filters) => self.apply_reference_filter_now(filters, cx),
            GridNav::FilterExpression(expression) => {
                self.apply_filter_expression_now(expression, cx)
            }
            GridNav::CustomFilter { expression, rules } => {
                self.apply_filter_settings_now(expression, rules, cx)
            }
            GridNav::ClearFilters => self.clear_all_filters_and_sorts_now(cx),
            GridNav::Refresh => self.refresh_now(cx),
            GridNav::PageSize(limit) => self.apply_record_limit_now(limit, cx),
        }
    }
}

/// How many pending inserts are anchored inline (cloned under a data row).
fn inline_inserts(inserts: &[PendingInsert]) -> usize {
    inserts
        .iter()
        .filter(|insert| insert.after.is_some())
        .count()
}

/// How many inline inserts render before data row `data`.
fn inserts_before(inserts: &[PendingInsert], data: usize) -> usize {
    inserts
        .iter()
        .filter(|insert| {
            insert
                .after
                .is_some_and(|after| after < data || (after == data && insert.before))
        })
        .count()
}

/// Pending rows anchored before the data row `data`.
fn inserts_before_at(inserts: &[PendingInsert], data: usize) -> usize {
    inserts
        .iter()
        .filter(|insert| insert.after == Some(data) && insert.before)
        .count()
}

/// Pending rows anchored after the data row `data`.
fn inserts_after_at(inserts: &[PendingInsert], data: usize) -> usize {
    inserts
        .iter()
        .filter(|insert| insert.after == Some(data) && !insert.before)
        .count()
}

/// The `rank`-th pending row anchored at/past data row `anchor` (`before` chooses the group).
fn inline_insert_index(
    inserts: &[PendingInsert],
    anchor: usize,
    before: bool,
    mut rank: usize,
) -> Option<usize> {
    for (index, insert) in inserts.iter().enumerate() {
        if insert.after == Some(anchor) && insert.before == before {
            if rank == 0 {
                return Some(index);
            }
            rank -= 1;
        }
    }
    None
}

/// The exact row total a page proves on its own: a page that returned fewer rows than its size is
/// the last one, so its offset plus the rows it holds is the whole result. A full page proves
/// nothing, and its total needs a `COUNT(*)`.
fn known_total_from_page(page_index: u64, page_size: u64, row_count: usize) -> Option<u64> {
    (row_count < page_size as usize)
        .then(|| page_index.saturating_mul(page_size) + row_count as u64)
}

/// Recover a page request that came back empty past the first page while the total is unknown.
/// A sequential Next from the previous full page proves that page is the last one, so its offset
/// is the exact total and the grid returns to it. Any other jump (a typed page past the end, or a
/// refresh after rows shrank) falls back to the last page actually loaded, else the first page.
fn recover_past_end_page(
    page_index: u64,
    loaded_page: Option<u64>,
    page_size: u64,
) -> (u64, Option<u64>) {
    if page_index > 0 && loaded_page == Some(page_index - 1) {
        return (page_index - 1, Some(page_index.saturating_mul(page_size)));
    }
    let target = loaded_page.filter(|page| *page < page_index).unwrap_or(0);
    (target, None)
}

/// Map a displayed row position to its owner. Data rows and their cloned rows interleave; the
/// "+" rows (`after: None`) follow the whole page.
pub(super) fn row_origin(
    inserts: &[PendingInsert],
    data_rows: usize,
    display: usize,
) -> Option<GridRow> {
    let inline = inline_inserts(inserts);
    let appended_start = data_rows + inline;
    if display >= appended_start {
        // Appended inserts keep their push order after every data row and clone.
        let mut remaining = display - appended_start;
        for (index, insert) in inserts.iter().enumerate() {
            if insert.after.is_none() {
                if remaining == 0 {
                    return Some(GridRow::Insert(index));
                }
                remaining -= 1;
            }
        }
        return None;
    }
    if data_rows == 0 {
        return None;
    }
    // The first display position of data row d is `d + inserts_before(d)`; it grows strictly, so a
    // binary search finds the last data row whose position is at or before `display` (no row when
    // `display` lands in the rows inserted before row 0). The insert list is tiny, so counting
    // inline rows per probe stays cheap even for a million-row page.
    let mut low = 0usize;
    let mut high = data_rows;
    while low < high {
        let mid = (low + high) / 2;
        if mid + inserts_before(inserts, mid) <= display {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    if low == 0 {
        return inline_insert_index(inserts, 0, true, display).map(GridRow::Insert);
    }
    let found = low - 1;
    let start = found + inserts_before(inserts, found);
    if display == start {
        return Some(GridRow::Data(found));
    }
    let after_start = start + 1;
    let after_count = inserts_after_at(inserts, found);
    if display < after_start + after_count {
        return inline_insert_index(inserts, found, false, display - after_start)
            .map(GridRow::Insert);
    }
    let next = found + 1;
    if next < data_rows && display < after_start + after_count + inserts_before_at(inserts, next) {
        return inline_insert_index(inserts, next, true, display - after_start - after_count)
            .map(GridRow::Insert);
    }
    None
}

/// Map a display row to its owner with an optional Find All quick filter. DBeaver's
/// `ResultSetModel.filteredRows` holds the matching page rows and appends every pending insert
/// unconditionally (`addNewRow`), so the filtered display is the matching page rows in page
/// order followed by all inserts in their own order.
pub(super) fn filtered_row_origin(
    quick_data_rows: Option<&[usize]>,
    inserts: &[PendingInsert],
    data_rows: usize,
    display: usize,
) -> Option<GridRow> {
    let Some(rows) = quick_data_rows else {
        return row_origin(inserts, data_rows, display);
    };
    if let Some(&data) = rows.get(display) {
        Some(GridRow::Data(data))
    } else {
        let index = display.checked_sub(rows.len())?;
        (index < inserts.len()).then_some(GridRow::Insert(index))
    }
}

/// The display position of a row identity in the current view, the inverse of
/// [`filtered_row_origin`]. `None` when the row is not displayed (filtered out or stale).
pub(super) fn identity_display_row(
    identity: GridRow,
    quick_data_rows: Option<&[usize]>,
    inserts: &[PendingInsert],
    data_rows: usize,
) -> Option<usize> {
    let Some(rows) = quick_data_rows else {
        return match identity {
            GridRow::Data(data) if data < data_rows => Some(data + inserts_before(inserts, data)),
            GridRow::Insert(index) => display_of_insert(inserts, data_rows, index),
            _ => None,
        };
    };
    match identity {
        GridRow::Data(data) => rows.binary_search(&data).ok(),
        GridRow::Insert(index) => (index < inserts.len()).then(|| rows.len() + index),
        GridRow::ComplexChild { .. } => None,
    }
}

/// The display position of a pending insert, or `None` for a stale anchor.
pub(super) fn display_of_insert(
    inserts: &[PendingInsert],
    data_rows: usize,
    index: usize,
) -> Option<usize> {
    let insert = inserts.get(index)?;
    match insert.after {
        None => {
            let start = data_rows + inline_inserts(inserts);
            let mut rank = 0;
            for (other, candidate) in inserts.iter().enumerate() {
                if candidate.after.is_none() {
                    if other == index {
                        return Some(start + rank);
                    }
                    rank += 1;
                }
            }
            None
        }
        Some(data) if data < data_rows => {
            let start = if insert.before {
                data + inserts_before(inserts, data) - inserts_before_at(inserts, data)
            } else {
                data + inserts_before(inserts, data) + 1
            };
            let mut rank = 0;
            for (other, candidate) in inserts.iter().enumerate() {
                if candidate.after == Some(data) && candidate.before == insert.before {
                    if other == index {
                        return Some(start + rank);
                    }
                    rank += 1;
                }
            }
            None
        }
        Some(_) => None,
    }
}

/// Replace the loaded page's cells with the edits that were just written to the database.
///
/// The reload that follows a write refetches the page anyway, but it drops the staged edits
/// before starting that fetch. Without folding them in first the edited cells painted their old
/// values until the fresh page arrived — a saved cell visibly flashed back, then jumped to the
/// new text. `column_order` maps a display column to the row's engine-order cell.
fn fold_written_edits(
    rows: &mut [Vec<CellValue>],
    column_order: &[usize],
    edits: &BTreeMap<(usize, usize), Option<String>>,
) {
    if edits.is_empty() {
        return;
    }
    for (&(row, col), value) in edits {
        let source = column_order.get(col).copied().unwrap_or(col);
        let Some(cell) = rows.get_mut(row).and_then(|values| values.get_mut(source)) else {
            continue;
        };
        *cell = match value {
            Some(text) => CellValue::Text(text.clone()),
            None => CellValue::Null,
        };
    }
}

/// Build the pending insert row for a clone of `row`: every column's value, except the ones the
/// engine owns (auto-increment and generated columns stay unset, so the engine fills them) and
/// binary cells. The pending insert path carries text only, so writing a BLOB back as its hex
/// preview would corrupt it; leaving it out keeps that failure loud instead of silent. A staged
/// edit wins over the loaded value.
fn duplicate_values(
    columns: &[ColumnInfo],
    column_order: &[usize],
    rows: &[Vec<CellValue>],
    row: usize,
    edits: &BTreeMap<(usize, usize), Option<String>>,
) -> BTreeMap<usize, Option<String>> {
    let mut values = BTreeMap::new();
    let Some(cells) = rows.get(row) else {
        return values;
    };
    for (col, column) in columns.iter().enumerate() {
        if column.auto_increment || column.generated {
            continue;
        }
        if let Some(staged) = edits.get(&(row, col)) {
            values.insert(col, staged.clone());
            continue;
        }
        let Some(cell) = cells.get(column_order.get(col).copied().unwrap_or(col)) else {
            continue;
        };
        if matches!(cell, CellValue::Bytes(_)) {
            continue;
        }
        values.insert(col, cell.as_edit_value());
    }
    values
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(name: &str, auto_increment: bool, generated: bool) -> ColumnInfo {
        ColumnInfo {
            name: name.to_string(),
            data_type: "int".to_string(),
            nullable: false,
            primary_key: false,
            auto_increment,
            generated,
            comment: String::new(),
            complex: None,
        }
    }

    fn insert(after: Option<usize>) -> PendingInsert {
        PendingInsert {
            values: BTreeMap::new(),
            after,
            before: false,
        }
    }

    fn insert_before(after: usize) -> PendingInsert {
        PendingInsert {
            values: BTreeMap::new(),
            after: Some(after),
            before: true,
        }
    }

    fn def(data_type: &str, nullable: bool, default: &str) -> dbear_core::ColumnDef {
        dbear_core::ColumnDef {
            name: "c".to_string(),
            data_type: data_type.to_string(),
            nullable,
            default: default.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn the_first_page_cache_only_matches_its_own_table_and_query() {
        let cache = FirstPageCache {
            database: "db".to_string(),
            table: "users".to_string(),
            page_size: 200,
            order_by: vec![dbear_core::SortColumn {
                column: "id".to_string(),
                descending: false,
            }],
            filter: vec![FilterNode::Expression(dbear_core::FilterExpression::new(
                "id > 1",
            ))],
            page: dbear_core::TablePage {
                columns: Vec::new(),
                rows: Vec::new(),
                page: 0,
                page_size: 200,
                total_rows: None,
                row_keys: Vec::new(),
            },
        };
        let order = [dbear_core::SortColumn {
            column: "id".to_string(),
            descending: false,
        }];
        let filter = [FilterNode::Expression(dbear_core::FilterExpression::new(
            "id > 1",
        ))];
        assert!(cache.matches("db", "users", 200, &order, &filter));
        assert!(!cache.matches("other", "users", 200, &order, &filter));
        assert!(!cache.matches("db", "orders", 200, &order, &filter));
        assert!(!cache.matches("db", "users", 500, &order, &filter));
        assert!(!cache.matches("db", "users", 200, &[], &filter));
        assert!(!cache.matches("db", "users", 200, &order, &[]));
    }

    #[test]
    fn a_new_row_shows_each_kind_of_column_default() {
        let literal = NewRowColumn::from_def(&def("varchar", true, "'active'"));
        assert_eq!(
            (literal.hint.as_str(), literal.prefill.as_str()),
            ("active", "active")
        );
        let number = NewRowColumn::from_def(&def("int", false, "0"));
        assert_eq!(
            (
                number.hint.as_str(),
                number.prefill.as_str(),
                number.required
            ),
            ("0", "0", false)
        );
        let null = NewRowColumn::from_def(&def("int", true, ""));
        assert_eq!((null.hint.as_str(), null.required), ("(Null)", false));
        let required = NewRowColumn::from_def(&def("int", false, ""));
        assert!(required.required);
        let now = NewRowColumn::from_def(&def("datetime", false, "CURRENT_TIMESTAMP"));
        assert_eq!(now.now_format, Some("%Y-%m-%d %H:%M:%S"));
        let expression = NewRowColumn::from_def(&def("char", false, "uuid()"));
        assert_eq!(
            (expression.hint.as_str(), expression.prefill.as_str()),
            ("uuid()", "")
        );
        let mut auto = def("int", false, "");
        auto.auto_increment = true;
        assert!(!NewRowColumn::from_def(&auto).required);
    }

    #[test]
    fn an_enum_column_offers_its_members() {
        let mut column = def("enum", false, "'b'");
        column.length = "'a','b','it''s'".to_string();
        let column = NewRowColumn::from_def(&column);
        assert_eq!(column.members, vec!["a", "b", "it's"]);
        assert_eq!(column.prefill, "b");

        let mut set = def("set", false, "");
        set.length = "'read','write'".to_string();
        assert_eq!(NewRowColumn::from_def(&set).members, vec!["read", "write"]);
    }

    #[test]
    fn a_short_page_proves_the_total_without_a_count() {
        assert_eq!(known_total_from_page(0, 1000, 1), Some(1));
        assert_eq!(known_total_from_page(0, 1000, 0), Some(0));
        assert_eq!(known_total_from_page(2, 1000, 500), Some(2500));
        assert_eq!(known_total_from_page(1, 1000, 0), Some(1000));
    }

    #[test]
    fn a_full_page_leaves_the_total_to_the_count() {
        assert_eq!(known_total_from_page(0, 1000, 1000), None);
        assert_eq!(known_total_from_page(3, 500, 500), None);
    }

    #[test]
    fn an_empty_page_past_the_end_steps_back_to_real_rows() {
        // Sequential Next from the previous full page: that page is the last one, so its
        // offset is the exact total and the grid returns to it.
        assert_eq!(recover_past_end_page(2, Some(1), 1000), (1, Some(2000)));
        // A jump past the end returns to the last loaded page without inventing a total.
        assert_eq!(recover_past_end_page(99, Some(2), 1000), (2, None));
        // A refresh on a page whose rows all shrank away goes back to the first page.
        assert_eq!(recover_past_end_page(3, Some(3), 1000), (0, None));
        assert_eq!(recover_past_end_page(1, None, 1000), (0, None));
    }

    #[test]
    fn a_clone_renders_directly_under_its_source_row() {
        let inserts = vec![insert(Some(1))];
        assert_eq!(row_origin(&inserts, 3, 0), Some(GridRow::Data(0)));
        assert_eq!(row_origin(&inserts, 3, 1), Some(GridRow::Data(1)));
        assert_eq!(row_origin(&inserts, 3, 2), Some(GridRow::Insert(0)));
        assert_eq!(row_origin(&inserts, 3, 3), Some(GridRow::Data(2)));
        assert_eq!(row_origin(&inserts, 3, 4), None);
        assert_eq!(display_of_insert(&inserts, 3, 0), Some(2));
    }

    #[test]
    fn clones_of_the_same_row_stack_in_order() {
        let inserts = vec![insert(Some(1)), insert(Some(1)), insert(None)];
        assert_eq!(row_origin(&inserts, 3, 2), Some(GridRow::Insert(0)));
        assert_eq!(row_origin(&inserts, 3, 3), Some(GridRow::Insert(1)));
        assert_eq!(row_origin(&inserts, 3, 4), Some(GridRow::Data(2)));
        assert_eq!(row_origin(&inserts, 3, 5), Some(GridRow::Insert(2)));
        assert_eq!(display_of_insert(&inserts, 3, 1), Some(3));
        assert_eq!(display_of_insert(&inserts, 3, 2), Some(5));
    }

    #[test]
    fn before_anchored_inserts_precede_their_data_row() {
        // Insert 0 before data row 0, insert 1 before data row 1, insert 2 after data row 1:
        // sequence is I0, D0, I1, D1, I2, D2.
        let inserts = vec![insert_before(0), insert_before(1), insert(Some(1))];
        let expected = [
            Some(GridRow::Insert(0)),
            Some(GridRow::Data(0)),
            Some(GridRow::Insert(1)),
            Some(GridRow::Data(1)),
            Some(GridRow::Insert(2)),
            Some(GridRow::Data(2)),
        ];
        for (display, expected) in expected.into_iter().enumerate() {
            assert_eq!(
                row_origin(&inserts, 3, display),
                expected,
                "display {display}"
            );
        }
        assert_eq!(row_origin(&inserts, 3, 6), None);
        assert_eq!(display_of_insert(&inserts, 3, 0), Some(0));
        assert_eq!(display_of_insert(&inserts, 3, 1), Some(2));
        assert_eq!(display_of_insert(&inserts, 3, 2), Some(4));
        assert_eq!(
            identity_display_row(GridRow::Data(1), None, &inserts, 3),
            Some(3)
        );
    }

    #[test]
    fn quick_filter_displays_matching_rows_then_pending_inserts() {
        let inserts = vec![insert(Some(1)), insert(None)];
        let quick = [0usize, 2];
        assert_eq!(
            filtered_row_origin(Some(&quick), &inserts, 3, 0),
            Some(GridRow::Data(0))
        );
        assert_eq!(
            filtered_row_origin(Some(&quick), &inserts, 3, 1),
            Some(GridRow::Data(2))
        );
        assert_eq!(
            filtered_row_origin(Some(&quick), &inserts, 3, 2),
            Some(GridRow::Insert(0))
        );
        assert_eq!(
            filtered_row_origin(Some(&quick), &inserts, 3, 3),
            Some(GridRow::Insert(1))
        );
        assert_eq!(filtered_row_origin(Some(&quick), &inserts, 3, 4), None);

        assert_eq!(
            identity_display_row(GridRow::Data(2), Some(&quick), &inserts, 3),
            Some(1)
        );
        assert_eq!(
            identity_display_row(GridRow::Data(1), Some(&quick), &inserts, 3),
            None
        );
        assert_eq!(
            identity_display_row(GridRow::Insert(1), Some(&quick), &inserts, 3),
            Some(3)
        );

        // Without a filter the inverse follows the unfiltered interleaving.
        assert_eq!(
            identity_display_row(GridRow::Data(2), None, &inserts, 3),
            Some(3)
        );
        assert_eq!(
            identity_display_row(GridRow::Insert(0), None, &inserts, 3),
            Some(2)
        );
        assert_eq!(
            identity_display_row(GridRow::Insert(1), None, &inserts, 3),
            Some(4)
        );
    }

    #[test]
    fn plus_rows_stay_after_the_whole_page() {
        let inserts = vec![insert(None)];
        assert_eq!(row_origin(&inserts, 2, 0), Some(GridRow::Data(0)));
        assert_eq!(row_origin(&inserts, 2, 1), Some(GridRow::Data(1)));
        assert_eq!(row_origin(&inserts, 2, 2), Some(GridRow::Insert(0)));
        assert_eq!(row_origin(&inserts, 2, 3), None);
    }

    #[test]
    fn a_clone_skips_engine_owned_columns_and_binary_values() {
        let columns = vec![
            column("id", true, false),
            column("name", false, false),
            column("total", false, true),
            column("blob", false, false),
            column("note", false, false),
        ];
        let rows = vec![vec![
            CellValue::Int(7),
            CellValue::Text("alice".to_string()),
            CellValue::Int(3),
            CellValue::Bytes(vec![0, 1, 2]),
            CellValue::Null,
        ]];
        let values = duplicate_values(&columns, &[0, 1, 2, 3, 4], &rows, 0, &BTreeMap::new());
        assert_eq!(values.get(&0), None, "auto-increment must stay unset");
        assert_eq!(values.get(&1), Some(&Some("alice".to_string())));
        assert_eq!(values.get(&2), None, "generated columns cannot be written");
        assert_eq!(values.get(&3), None, "binary cells cannot round-trip");
        assert_eq!(values.get(&4), Some(&None), "NULL is copied as NULL");
    }

    #[test]
    fn a_clone_follows_the_field_layout_and_hidden_columns() {
        // Display order: "name" (engine 1), "id" (engine 0), "note" (engine 2).
        let columns = vec![
            column("name", false, false),
            column("id", true, false),
            column("note", false, false),
        ];
        let rows = vec![vec![
            CellValue::Int(7),
            CellValue::Text("alice".to_string()),
            CellValue::Text("hello".to_string()),
        ]];
        let values = duplicate_values(&columns, &[1, 0, 2], &rows, 0, &BTreeMap::new());
        assert_eq!(values.get(&0), Some(&Some("alice".to_string())));
        assert_eq!(values.get(&1), None);
        assert_eq!(values.get(&2), Some(&Some("hello".to_string())));
    }

    #[test]
    fn a_staged_edit_wins_over_the_loaded_value() {
        let columns = vec![column("name", false, false)];
        let rows = vec![vec![CellValue::Text("old".to_string())]];
        let mut edits = BTreeMap::new();
        edits.insert((0, 0), Some("new".to_string()));
        let values = duplicate_values(&columns, &[0], &rows, 0, &edits);
        assert_eq!(values.get(&0), Some(&Some("new".to_string())));
    }

    #[test]
    fn a_written_edit_replaces_the_loaded_value_in_the_page() {
        // Display order: "id" (engine 1), "name" (engine 0).
        let mut rows = vec![vec![CellValue::Text("old".to_string()), CellValue::Int(3)]];
        let mut edits = BTreeMap::new();
        edits.insert((0, 0), Some("new".to_string()));
        edits.insert((0, 1), None);
        fold_written_edits(&mut rows, &[1, 0], &edits);
        assert_eq!(rows[0][0].as_display(), "NULL");
        assert_eq!(rows[0][1].as_display(), "new");
    }
}
