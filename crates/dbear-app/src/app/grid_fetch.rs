//! DBeaver-aligned result-set segment loading for the data grid's bottom bar.
//!
//! DBeaver's LightGrid does not page by page number: it fetches a segment of
//! `RESULT_SET_MAX_ROWS` rows (default 200), shows `rowCount +` while more rows exist, reads the
//! next segment when scrolled to the last row (`ResultSetViewer.readNextSegment` /
//! `SpreadsheetPresentation.validateDataPresence`), and drains the rest on 获取所有数据
//! (`readAllData`). The bottom bar carries row navigation, 获取所有数据, the 配置 gear, the
//! 结果集提取大小 box, the row count and the selection/status labels (`ResultSetViewer.createStatusBar0`).
//!
//! This module holds that fetch-size box, the row navigation targets, segment continuation and
//! the scroll-to-end auto-fetch. Full reloads stay in `grid.rs::load_page_inner`.

use super::grid::identity_display_row;
use super::*;

/// Hard cap on rows a cumulative table grid keeps in memory. Far beyond normal browsing, but it
/// stops scroll-to-end auto-fetch or repeated 获取所有数据 from growing a single grid without
/// bound; the export wizard pages the server separately so exporting the full table is unaffected.
const MAX_LOADED_ROWS: usize = 1_000_000;

/// Keyset paging only applies to fully ascending sorts: every driver's seek clause is a plain
/// tuple `>` comparison, which positions rows *after* the seek key in ascending order only.
/// Under a descending (or mixed-direction) `ORDER BY` the rows satisfying the seek predicate sit
/// *above* the key — the already-loaded head of the table — so seeking there would append the
/// same rows again; such sorts keep the offset page instead.
fn seek_sort_supported(order_by: &[dbear_core::SortColumn]) -> bool {
    !order_by.iter().any(|sort| sort.descending)
}

/// The footer's 结果集提取大小 box (`ResultSetViewer.resultSetSize`): digits only, Enter commits
/// and Escape restores the applied value. Typing a valid positive number applies it right away,
/// like DBeaver's `ModifyListener`, so the next segment read uses the new size.
pub(super) fn make_fetch_size_input(
    theme: Theme,
    text: String,
    weak: WeakEntity<GridView>,
    cx: &mut Context<'_, GridView>,
) -> Entity<TextInput> {
    let options = TextInputOptions {
        accepts: Some(Rc::new(|character: char| character.is_ascii_digit())),
        text_size: Some(12.0),
        // The footer box is a compact 20px field: XSmall matches its height (the Small default
        // is 24px and pushed the digits against the bottom edge), and the value is centered
        // horizontally and vertically inside the box.
        size: Some(gpui_kit::component::Size::XSmall),
        text_align: Some(gpui::TextAlign::Center),
        bare: true,
        ..Default::default()
    };
    let change = weak.clone();
    let submit = weak.clone();
    let cancel = weak;
    cx.new(move |cx| {
        TextInput::new(theme, text, options, cx)
            .on_change(Rc::new(move |text, _window, cx| {
                let _ = change.update(cx, |grid, cx| grid.on_fetch_size_changed(text, cx));
            }))
            .on_submit(Rc::new(move |_window, cx| {
                let _ = submit.update(cx, |grid, cx| grid.commit_fetch_size(cx));
            }))
            .on_cancel(Rc::new(move |_window, cx| {
                let _ = cancel.update(cx, |grid, cx| grid.sync_fetch_size_input(cx));
            }))
    })
}

/// DBeaver's result-set row navigation commands (`row.first` / `row.previous` / `row.next` /
/// `row.last`): move the current row by one/first/last, keeping the current column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RowNav {
    First,
    Previous,
    Next,
    Last,
}

/// Target cursor for a grid row-navigation command: rows move, the column stays.
pub(super) fn grid_row_nav_target(
    (row, col): (usize, usize),
    rows: usize,
    cols: usize,
    nav: RowNav,
) -> Option<(usize, usize)> {
    if rows == 0 || cols == 0 {
        return None;
    }
    let last_row = rows - 1;
    let target_row = match nav {
        RowNav::First => 0,
        RowNav::Previous => row.saturating_sub(1),
        RowNav::Next => (row + 1).min(last_row),
        RowNav::Last => last_row,
    };
    Some((target_row, col.min(cols - 1)))
}

/// Target cursor for a record-view row-navigation command: the records are the columns in the
/// transposed record view (DBeaver's record mode current row), so the record moves and the field
/// row stays.
pub(super) fn record_row_nav_target(
    (field, record): (usize, usize),
    fields: usize,
    records: usize,
    nav: RowNav,
) -> Option<(usize, usize)> {
    if fields == 0 || records == 0 {
        return None;
    }
    let last_record = records - 1;
    let target_record = match nav {
        RowNav::First => 0,
        RowNav::Previous => record.saturating_sub(1),
        RowNav::Next => (record + 1).min(last_record),
        RowNav::Last => last_record,
    };
    Some((field.min(fields - 1), target_record))
}

/// The total and has-more flags after one fetch returned `returned` rows starting at the already
/// loaded count. A short (or empty) answer proves the loaded count is the exact total; a full
/// answer keeps `has_more` true unless a known total says the end was reached.
pub(super) fn segment_outcome(
    loaded_before: u64,
    returned: u64,
    requested: u64,
    inline_total: Option<u64>,
    existing_total: Option<u64>,
) -> (Option<u64>, bool) {
    let requested = requested.max(1);
    let loaded = loaded_before.saturating_add(returned);
    let mut total = inline_total.or(existing_total);
    let short = returned < requested || returned == 0;
    if short {
        total = Some(loaded);
    }
    let has_more = !short && total.map_or(true, |total| loaded < total);
    (total, has_more)
}

impl GridView {
    /// Whether this grid loads cumulative table segments (SQL tables and views). Query results
    /// are already loaded whole by the driver up to the query row limit, and key pages keep their
    /// own compact pager.
    pub(super) fn is_table_segment_grid(&self) -> bool {
        self.state.sql.is_none() && self.state.key_status.is_none() && !self.state.documents
    }

    /// Whether a next-segment / fetch-all request may start. DBeaver blocks the read while the
    /// Find All quick filter is active (`readNextSegment` checks `model.getQuickFilter()`).
    pub(super) fn can_fetch_more(&self) -> bool {
        self.is_table_segment_grid()
            && self.state.has_more
            && self.state.rows.len() < MAX_LOADED_ROWS
            && !self.state.loading
            && !self.loading_more
            && self.busy.is_none()
            && self.find_quick_filter.is_none()
    }

    fn loaded_row_limit_reached(&self) -> bool {
        self.is_table_segment_grid() && self.state.rows.len() >= MAX_LOADED_ROWS
    }

    fn toast_loaded_row_limit(&mut self, cx: &mut Context<'_, Self>) {
        self.show_refresh_toast(
            ToastKind::Info,
            t!("grid.loaded_rows_limit", limit = MAX_LOADED_ROWS).to_string(),
            cx,
        );
    }

    /// DBeaver's Fetch Next Page command (获取下一页): tables read the next segment; key pages
    /// advance their compact pager.
    pub(super) fn fetch_next_page(&mut self, cx: &mut Context<'_, Self>) {
        if self.state.key_status.is_some() {
            self.next_page(cx);
        } else {
            if self.loaded_row_limit_reached() {
                self.toast_loaded_row_limit(cx);
                return;
            }
            self.read_next_segment(cx);
        }
    }

    /// DBeaver's `ResultSetViewer.readNextSegment`: append one segment after the loaded rows.
    pub(super) fn read_next_segment(&mut self, cx: &mut Context<'_, Self>) {
        if !self.can_fetch_more() {
            return;
        }
        let remaining = MAX_LOADED_ROWS.saturating_sub(self.state.rows.len()) as u64;
        let requested = self
            .state
            .page_size
            .clamp(1, MAX_FETCH_SIZE)
            .min(remaining.max(1));
        let offset = self.state.rows.len() as u64;
        self.start_segment_fetch(offset, requested, cx);
    }

    /// DBeaver's `ResultSetViewer.readAllData`: append everything still behind the loaded rows.
    /// A single request is capped at [`MAX_FETCH_SIZE`] so a huge table cannot exhaust memory in
    /// one query; if the response fills that cap, `has_more` stays true and the command can be
    /// used again (and scrolling keeps loading segments).
    pub(super) fn read_all_data(&mut self, cx: &mut Context<'_, Self>) {
        if self.loaded_row_limit_reached() {
            self.toast_loaded_row_limit(cx);
            return;
        }
        if !self.can_fetch_more() {
            return;
        }
        let loaded = self.state.rows.len() as u64;
        let requested = match self.state.total_rows {
            Some(total) if total > loaded => total - loaded,
            Some(_) => return,
            None => MAX_FETCH_SIZE,
        };
        let remaining = MAX_LOADED_ROWS.saturating_sub(loaded as usize) as u64;
        let requested = requested.clamp(1, MAX_FETCH_SIZE).min(remaining.max(1));
        self.start_segment_fetch(loaded, requested, cx);
    }

    /// The keyset seek key for the next segment (DBeaver has no keyset — it re-reads a growing
    /// window from offset 0 by default; the offset page is DBear's fallback): the last loaded
    /// row's sort values followed by the primary-key tie-breakers, as `(column, value)` pairs.
    /// Empty when keyset paging does not apply: no user sort, a descending or mixed-direction
    /// sort (every driver's seek clause is a plain tuple `>` comparison, which only places rows
    /// *after* the key in ascending order — a DESC page would re-read rows above the key),
    /// no primary key, virtual-column sorting (rows are re-sorted client-side and a server
    /// seek would disagree), or a `NULL` in the last row's key values (a tuple comparison
    /// cannot place NULLs portably).
    pub(super) fn seek_key(
        &self,
        order_by: &[dbear_core::SortColumn],
    ) -> Vec<(String, Option<String>)> {
        if order_by.is_empty() || !seek_sort_supported(order_by) || !self.is_table_segment_grid() {
            return Vec::new();
        }
        let natural = if self.state.all_columns.is_empty() {
            &self.state.columns
        } else {
            &self.state.all_columns
        };
        if self
            .virtual_sort_order(self.state.rows.as_slice(), natural)
            .is_some()
        {
            return Vec::new();
        }
        let Some(last) = self.state.rows.last() else {
            return Vec::new();
        };
        let mut columns: Vec<String> = order_by.iter().map(|sort| sort.column.clone()).collect();
        for column in natural.iter().filter(|column| column.primary_key) {
            if !columns.contains(&column.name) {
                columns.push(column.name.clone());
            }
        }
        if columns.len() <= order_by.len() {
            // No tie-breaker: rows sharing sort values cannot be positioned by a seek.
            return Vec::new();
        }
        let mut seek = Vec::with_capacity(columns.len());
        for name in &columns {
            // Column name -> display position -> natural (row) index -> the cell's edit value.
            let Some(display) = self
                .state
                .columns
                .iter()
                .position(|column| &column.name == name)
            else {
                return Vec::new();
            };
            let Some(value) = last
                .get(self.state.source_col(display))
                .and_then(|value| value.as_edit_value())
            else {
                return Vec::new();
            };
            seek.push((name.clone(), Some(value)));
        }
        seek
    }

    fn start_segment_fetch(&mut self, offset: u64, requested: u64, cx: &mut Context<'_, Self>) {
        let connection = self.state.connection.clone();
        let database = self.state.database.clone();
        let table = self.state.table.clone();
        let order_by = self.state.sort_columns();
        let filter = self.state.filter_conditions();
        let fetch_filter = filter.clone();
        let seek = self.seek_key(&order_by);
        let runtime = self.runtime.clone();
        let epoch = self.load_epoch;
        let started = std::time::Instant::now();
        self.loading_more = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = match runtime
                .spawn(async move {
                    connection
                        .fetch_page(
                            &database,
                            &table,
                            PageRequest::new(0, requested)
                                .with_offset(offset)
                                .with_order_by(order_by)
                                .with_filter(fetch_filter)
                                .with_skip_total(true)
                                .with_seek(seek),
                        )
                        .await
                })
                .await
            {
                Ok(inner) => inner,
                Err(error) => Err(Error::other(error)),
            };
            let elapsed = started.elapsed();
            let _ = this.update(cx, |grid, cx| {
                // A full reload (filter, sort, refresh) superseded this segment.
                if grid.load_epoch != epoch {
                    return;
                }
                grid.loading_more = false;
                match result {
                    Ok(page) => {
                        grid.state.elapsed = Some(elapsed);
                        grid.install_segment(page, requested, &filter, cx)
                    }
                    Err(error) => {
                        grid.show_refresh_toast(
                            ToastKind::Error,
                            format!("{}: {error}", t!("grid.fetch_more_failed")),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Install one fetched segment: append its rows, re-sort combined rows when virtual columns
    /// drive the ordering, then recompute total/has-more and the client-side row filter.
    fn install_segment(
        &mut self,
        page: dbear_core::TablePage,
        requested: u64,
        filter: &[FilterNode],
        cx: &mut Context<'_, Self>,
    ) {
        let loaded_before = self.state.rows.len() as u64;
        let returned = page.rows.len() as u64;
        let inline_total = page.total_rows;
        // Appending data rows moves appended pending inserts (they render after all data rows);
        // remember the selection's row identities so the display coordinates can follow them.
        let selection_identities =
            if self.virtual_sort_rules.is_empty() && self.complex_expanded.is_empty() {
                self.state.selection.as_ref().map(|selection| {
                    selection
                        .ranges
                        .iter()
                        .map(|range| (self.row_at(range.anchor.0), self.row_at(range.cursor.0)))
                        .collect::<Vec<_>>()
                })
            } else {
                None
            };
        // Virtual columns with sort rules sort the whole loaded set client-side like DBeaver's
        // local ordering; the new segment joins and the combined rows are stably re-sorted.
        if !self.virtual_sort_rules.is_empty() {
            self.state.append_rows(page.rows, page.row_keys);
            self.resort_loaded_after_append();
        } else {
            self.state.append_rows(page.rows, page.row_keys);
        }
        let (total, has_more) = segment_outcome(
            loaded_before,
            returned,
            requested,
            inline_total,
            self.state.total_rows,
        );
        self.state.total_rows = total;
        self.state.has_more = has_more;
        if total.is_some() {
            self.total_filter = Some(filter.to_vec());
            if self.count_loading {
                self.count_epoch = self.count_epoch.wrapping_add(1);
                self.count_loading = false;
            }
        }
        let loaded_rows = self.state.rows.len() as u64;
        self.state.page_index = if loaded_rows == 0 {
            0
        } else {
            (loaded_rows - 1) / self.state.page_size.max(1)
        };
        self.refresh_filtered_data_rows();
        if let (Some(selection), Some(identities)) =
            (self.state.selection.as_mut(), selection_identities)
        {
            let filtered = self.filtered_data_rows.clone();
            let filtered_slice = filtered.as_deref().map(Vec::as_slice);
            let inserts = &self.inserts;
            let data_rows = self.state.rows.len();
            let mut remapped = Vec::with_capacity(identities.len());
            for (anchor, cursor) in identities {
                let map = |identity: Option<GridRow>| {
                    identity.and_then(|identity| {
                        identity_display_row(identity, filtered_slice, inserts, data_rows)
                    })
                };
                remapped.push((map(anchor), map(cursor)));
            }
            if remapped
                .iter()
                .all(|(anchor, cursor)| anchor.is_some() && cursor.is_some())
                && selection.ranges.len() == remapped.len()
            {
                for (range, (anchor, cursor)) in
                    selection.ranges.iter_mut().zip(remapped.into_iter())
                {
                    if let (Some(anchor), Some(cursor)) = (anchor, cursor) {
                        range.anchor.0 = anchor;
                        range.cursor.0 = cursor;
                    }
                }
            } else {
                self.state.selection = None;
            }
        }
        cx.notify();
    }

    /// Re-sort all loaded rows after appending a segment while virtual-column sort rules are
    /// active, remapping every row-indexed piece of grid state (edits, staged deletes, inserts,
    /// undo/redo history, expansion state and selection) through the permutation.
    fn resort_loaded_after_append(&mut self) {
        // Rows stay in the engine's natural column order; `state.columns` is display order, so
        // resolve virtual expressions against the natural column list.
        let natural = if self.state.all_columns.is_empty() {
            &self.state.columns
        } else {
            &self.state.all_columns
        };
        let Some(order) = self.virtual_sort_order(self.state.rows.as_slice(), natural) else {
            return;
        };
        // Reordering rows changes every row index; the value viewer's row address is stale.
        self.detach_value_editor();
        if order.len() != self.state.rows.len() {
            return;
        }
        let mut perm = vec![0usize; order.len()];
        for (new_index, &old_index) in order.iter().enumerate() {
            perm[old_index] = new_index;
        }
        {
            let rows_mut = Arc::make_mut(&mut self.state.rows);
            let old_rows = std::mem::take(rows_mut);
            let mut slots: Vec<Option<Vec<CellValue>>> = old_rows.into_iter().map(Some).collect();
            let mut new_rows = Vec::with_capacity(order.len());
            for &index in &order {
                if let Some(row) = slots[index].take() {
                    new_rows.push(row);
                }
            }
            *rows_mut = new_rows;
        }
        self.state.rows_version = self.state.rows_version.wrapping_add(1);
        if self.state.row_keys.len() == order.len() {
            let old_keys = std::mem::take(&mut self.state.row_keys);
            let mut slots: Vec<Option<Vec<(std::sync::Arc<str>, Option<String>)>>> =
                old_keys.into_iter().map(Some).collect();
            let mut new_keys = Vec::with_capacity(order.len());
            for &index in &order {
                if let Some(key) = slots[index].take() {
                    new_keys.push(key);
                }
            }
            self.state.row_keys = new_keys;
        }
        let map_row = |row: usize| perm.get(row).copied().unwrap_or(row);
        let old_edits = std::mem::take(&mut self.state.edits);
        self.state.edits = old_edits
            .into_iter()
            .map(|((row, col), value)| ((map_row(row), col), value))
            .collect();
        let old_deletes = std::mem::take(&mut self.state.deletes);
        self.state.deletes = old_deletes.into_iter().map(map_row).collect();
        for action in self.state.undo.iter_mut().chain(self.state.redo.iter_mut()) {
            for ((row, _), _) in action.iter_mut() {
                *row = map_row(*row);
            }
        }
        for insert in &mut self.inserts {
            if let Some(after) = insert.after {
                insert.after = Some(map_row(after));
            }
        }
        let old_expanded = std::mem::take(&mut self.complex_expanded);
        self.complex_expanded = old_expanded
            .into_iter()
            .map(|(row, columns)| (map_row(row), columns))
            .collect();
        self.complex_cache.borrow_mut().clear();
        // Display-row coordinates coincide with data-row indices only without pending inserts,
        // expanded children or a client-side row filter; otherwise clear the selection rather
        // than point it at the wrong row.
        if self.inserts.is_empty()
            && self.complex_expanded.is_empty()
            && self.filtered_data_rows.is_none()
        {
            if let Some(selection) = self.state.selection.as_mut() {
                for range in &mut selection.ranges {
                    range.anchor.0 = map_row(range.anchor.0);
                    range.cursor.0 = map_row(range.cursor.0);
                }
            }
            if let Some((row, col)) = self.find_origin {
                self.find_origin = Some((map_row(row), col));
            }
            if let Some((first, last)) = self.find_scoped {
                self.find_scoped = Some((map_row(first), map_row(last)));
            }
        } else {
            self.state.selection = None;
            self.find_scoped = None;
            self.find_origin = None;
        }
    }

    /// The current cursor in the active grid/record mode, for row navigation enablement.
    fn row_nav_cursor(&self) -> Option<(usize, usize)> {
        if let Some(view) = self.record_view.as_ref() {
            view.selection.as_ref().map(CellSelection::active_cursor)
        } else {
            self.state
                .selection
                .as_ref()
                .map(CellSelection::active_cursor)
        }
    }

    /// The cursor row navigation would select, or `None` when there are no rows/columns.
    fn row_nav_target(&self, nav: RowNav) -> Option<(usize, usize)> {
        let (row, col) = self.row_nav_cursor().unwrap_or((0, 0));
        if let Some(view) = self.record_view.as_ref() {
            record_row_nav_target((row, col), self.record_row_count(), view.records.len(), nav)
        } else {
            grid_row_nav_target(
                (row, col),
                self.display_row_count(),
                self.display_column_count(),
                nav,
            )
        }
    }

    /// Whether a footer/menu row-navigation command would move the cursor.
    pub(super) fn row_nav_enabled(&self, nav: RowNav) -> bool {
        if self.cell_editor.is_some()
            || self.date_picker.is_some()
            || self.state.loading
            || self.busy.is_some()
        {
            return false;
        }
        let Some(target) = self.row_nav_target(nav) else {
            return false;
        };
        Some(target) != self.row_nav_cursor()
    }

    /// DBeaver's row first/previous/next/last navigation: move the current row/record, keeping
    /// the current column/field.
    pub(super) fn grid_row_nav(&mut self, nav: RowNav, cx: &mut Context<'_, Self>) {
        if self.cell_editor.is_some() || self.date_picker.is_some() {
            return;
        }
        let Some(target) = self.row_nav_target(nav) else {
            return;
        };
        if self.record_view.is_some() {
            self.record_select_cell(target, None, cx);
        } else {
            self.grid_select_cell(target, None, cx);
        }
    }

    /// DBeaver's `SpreadsheetPresentation.validateDataPresence` trigger: when the last loaded row
    /// is visible at the end of the scroll and no fetch is running, schedule the next segment.
    /// DBeaver also skips auto-fetch when the fetch size is smaller than the visible row count,
    /// which would otherwise read endlessly while the last row stays on screen.
    fn auto_fetch_wanted(&self) -> bool {
        if self.record_view.is_some() || !self.can_fetch_more() {
            return false;
        }
        let rows = self.display_row_count();
        if rows == 0 {
            return false;
        }
        let handle = self.list_scroll.0.borrow().base_handle.clone();
        let viewport = f32::from(handle.bounds().size.height);
        if viewport <= 0.0 {
            return false;
        }
        let visible_rows = (viewport / GRID_ROW_HEIGHT).ceil().max(1.0) as u64;
        if self.state.page_size < visible_rows {
            return false;
        }
        let scroll = -f32::from(handle.offset().y);
        let last_top = (rows - 1) as f32 * GRID_ROW_HEIGHT;
        last_top < scroll + viewport - 0.5
    }

    /// Called from render: queue one deferred check so the scroll bounds are current after the
    /// frame's layout, then read the next segment if the last row is still visible.
    pub(super) fn maybe_schedule_auto_fetch(&mut self, cx: &mut Context<'_, Self>) {
        if self.auto_fetch_scheduled || !self.auto_fetch_wanted() {
            return;
        }
        self.auto_fetch_scheduled = true;
        let weak = self.self_weak.clone();
        cx.defer(move |cx| {
            let _ = weak.update(cx, |grid, cx| {
                grid.auto_fetch_scheduled = false;
                if grid.auto_fetch_wanted() {
                    grid.read_next_segment(cx);
                }
            });
        });
    }

    /// Typing in the 结果集提取大小 box: apply a valid positive size immediately (DBeaver's
    /// `ModifyListener`), clamped to a finite maximum.
    pub(super) fn on_fetch_size_changed(&mut self, text: &str, cx: &mut Context<'_, Self>) {
        self.fetch_size_text = text.to_string();
        if !self.is_table_segment_grid() {
            return;
        }
        if let Ok(size) = text.trim().parse::<u64>()
            && size > 0
        {
            self.apply_fetch_size(size.clamp(1, MAX_FETCH_SIZE), cx);
        }
    }

    /// Enter in the 结果集提取大小 box: commit the typed number (or restore the applied one when
    /// it is empty/zero) and normalize the box text.
    pub(super) fn commit_fetch_size(&mut self, cx: &mut Context<'_, Self>) {
        if self.is_table_segment_grid()
            && let Ok(size) = self.fetch_size_text.trim().parse::<u64>()
            && size > 0
        {
            self.apply_fetch_size(size.clamp(1, MAX_FETCH_SIZE), cx);
        }
        self.sync_fetch_size_input(cx);
    }

    /// Push the applied fetch size into the footer box (constructor, Enter, Escape).
    pub(super) fn sync_fetch_size_input(&mut self, cx: &mut Context<'_, Self>) {
        let text = self.state.page_size.max(1).to_string();
        self.fetch_size_text = text.clone();
        self.fetch_size_view
            .update(cx, |input, cx| input.set_text(text, cx));
    }

    fn apply_fetch_size(&mut self, size: u64, cx: &mut Context<'_, Self>) {
        if self.state.page_size == size {
            return;
        }
        self.state.page_size = size;
        // Keep the segment cursor consistent with the new size for refresh/session restore.
        let rows = self.state.rows.len() as u64;
        self.state.page_index = if rows == 0 {
            0
        } else {
            (rows - 1) / size.max(1)
        };
        if let Some(app) = self.app.upgrade() {
            app.update(cx, |app, cx| {
                app.page_size = size;
                cx.notify();
            });
        }
        cx.notify();
    }

    /// Open Options at the 表格 page — DBeaver's ConfigAction gear on the result-set status bar.
    pub(super) fn open_grid_config(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(app) = self.app.upgrade() {
            app.update(cx, |app, cx| {
                app.open_options_at(super::OptionsSection::Grid, "", cx);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segment_outcome_marks_short_and_empty_answers_as_complete() {
        assert_eq!(segment_outcome(0, 200, 200, None, None), (None, true));
        assert_eq!(segment_outcome(0, 120, 200, None, None), (Some(120), false));
        assert_eq!(segment_outcome(200, 0, 200, None, None), (Some(200), false));
        assert_eq!(
            segment_outcome(200, 50, 200, Some(250), None),
            (Some(250), false)
        );
        assert_eq!(
            segment_outcome(200, 200, 200, None, Some(400)),
            (Some(400), false)
        );
        assert_eq!(segment_outcome(0, 600, 600, None, None), (None, true));
    }

    #[test]
    fn seek_sort_rejects_descending_and_mixed_directions() {
        let asc = |name: &str| dbear_core::SortColumn {
            column: name.to_string(),
            descending: false,
        };
        let desc = |name: &str| dbear_core::SortColumn {
            column: name.to_string(),
            descending: true,
        };
        assert!(seek_sort_supported(&[asc("id")]));
        assert!(seek_sort_supported(&[asc("name"), asc("id")]));
        // A DESC page would re-read the already-loaded head of the table.
        assert!(!seek_sort_supported(&[desc("id")]));
        // Mixed directions cannot be expressed as one tuple `>` comparison either.
        assert!(!seek_sort_supported(&[asc("name"), desc("id")]));
    }

    #[test]
    fn grid_row_nav_moves_rows_keeping_the_column() {
        assert_eq!(
            grid_row_nav_target((3, 2), 10, 5, RowNav::First),
            Some((0, 2))
        );
        assert_eq!(
            grid_row_nav_target((3, 2), 10, 5, RowNav::Previous),
            Some((2, 2))
        );
        assert_eq!(
            grid_row_nav_target((3, 2), 10, 5, RowNav::Next),
            Some((4, 2))
        );
        assert_eq!(
            grid_row_nav_target((3, 2), 10, 5, RowNav::Last),
            Some((9, 2))
        );
        assert_eq!(grid_row_nav_target((0, 0), 0, 0, RowNav::Next), None);
    }

    #[test]
    fn record_row_nav_moves_records_keeping_the_field() {
        assert_eq!(
            record_row_nav_target((1, 2), 4, 6, RowNav::First),
            Some((1, 0))
        );
        assert_eq!(
            record_row_nav_target((1, 2), 4, 6, RowNav::Previous),
            Some((1, 1))
        );
        assert_eq!(
            record_row_nav_target((1, 2), 4, 6, RowNav::Next),
            Some((1, 3))
        );
        assert_eq!(
            record_row_nav_target((1, 2), 4, 6, RowNav::Last),
            Some((1, 5))
        );
        assert_eq!(record_row_nav_target((0, 0), 0, 0, RowNav::Next), None);
    }
}
