//! DBeaver's Grid/Record view (记录视图): the selected record(s) shown as columns and the visible
//! fields as rows, so one row reads top-to-bottom as a field/value list.
//!
//! DBeaver toggles between the grid and this view with Tab (and a button on the result viewer).
//! DBear gives Tab to the next cell, so the toggle lives on the footer button, the grid context
//! menu, and Ctrl+Alt+F7. Record view coordinates are transposed: `row` indexes the visible
//! fields (display columns) and `col` indexes the selected records. Editing, undo, saving and
//! the row clipboard stay on the grid's own logical cells — only the coordinates shown and
//! clicked are transposed.

use super::grid::filtered_row_origin;
use super::grid_input::GridJump;
use super::grid_view::scrolling_column_group;
use super::*;
use gpui::HitboxBehavior;

/// The grid's Record view state: the selected rows shown as columns, the transposed selection,
/// and the horizontal pan of the record columns.
pub(super) struct RecordView {
    /// Display row indices shown as columns, in row order.
    pub(super) records: Vec<usize>,
    /// Selection in record-view coordinates: row = visible field (display column), col = index
    /// into `records`.
    pub(super) selection: Option<CellSelection>,
    /// Horizontal pan of the record columns in px.
    pub(super) scroll: f32,
    /// The grid's own horizontal scroll offset before record view took over the scroll handle,
    /// restored when the view switches back.
    saved_hscroll_x: f32,
    /// Cached per-record color-rule results (see [`RecordRuleColorsCache`]); `None` until the
    /// first render.
    rule_colors_cache: Option<RecordRuleColorsCache>,
}

/// Everything the per-record color-rule evaluation reads, kept alongside its result so scrolling,
/// hovering and selecting frames reuse it instead of re-parsing every selected record's fields
/// each frame (整页选中时每帧 O(记录×字段) 的文本重建 + 规则匹配). Compare-by-content: every
/// input here changes rarely, and the comparisons are far cheaper than the evaluation itself.
pub(super) struct RecordRuleColorsCache {
    rows: Arc<Vec<Vec<CellValue>>>,
    /// The selection this evaluation covered (`colors` is indexed by record position).
    records: Vec<usize>,
    edits: BTreeMap<(usize, usize), Option<String>>,
    inserts: Vec<PendingInsert>,
    /// The Find All quick filter the evaluation resolved records through (pointer identity covers
    /// filter changes).
    quick_filter: Option<Arc<grid_find::QuickFilter>>,
    new_row_hints: Option<Arc<BTreeMap<String, grid::NewRowColumn>>>,
    /// Display column names the rules were evaluated against (field layout changes invalidate).
    columns_key: Vec<String>,
    column_order: Vec<usize>,
    field_count: usize,
    /// The compiled rules this evaluation ran against; a stable [`Arc`] handed out by
    /// `prepared_color_rules`, so pointer identity covers rule edits.
    color_rules: Arc<grid_colors::PreparedColorRules>,
    colors: Arc<Vec<grid_colors::RowRuleColors>>,
}

/// Evaluate the grid's color rules for every selected record, transposed to record view: one
/// [`grid_colors::RowRuleColors`] per record over the visible fields. Built once and cached by
/// [`RecordRuleColorsCache`], not per frame.
#[allow(clippy::too_many_arguments)]
fn compute_record_rule_colors(
    records: &[usize],
    inserts: &[PendingInsert],
    rows: &[Vec<CellValue>],
    quick_data_rows: Option<&[usize]>,
    edits: &BTreeMap<(usize, usize), Option<String>>,
    columns: &[ColumnInfo],
    column_order: &[usize],
    field_count: usize,
    new_row_hints: Option<&BTreeMap<String, grid::NewRowColumn>>,
    color_rules: &grid_colors::PreparedColorRules,
) -> Vec<grid_colors::RowRuleColors> {
    let data_rows = rows.len();
    records
        .iter()
        .map(|&display_row| {
            let origin = filtered_row_origin(quick_data_rows, inserts, data_rows, display_row);
            let data_row = match origin {
                Some(GridRow::Data(data)) => Some(data),
                _ => None,
            };
            let insert = match origin {
                Some(GridRow::Insert(index)) => inserts.get(index).map(|insert| &insert.values),
                _ => None,
            };
            let mut texts = Vec::with_capacity(field_count);
            let mut nulls = Vec::with_capacity(field_count);
            for field in 0..field_count {
                let column = &columns[field];
                let source = column_order.get(field).copied().unwrap_or(field);
                let staged = insert.and_then(|values| values.get(&field));
                let edited = data_row.and_then(|data| edits.get(&(data, field)));
                let is_null = if insert.is_some() {
                    !matches!(staged, Some(Some(_)))
                } else {
                    match edited {
                        Some(Some(_)) => false,
                        Some(None) => true,
                        None => rows
                            .get(data_row.unwrap_or(usize::MAX))
                            .and_then(|values| values.get(source))
                            .is_none_or(|cell| matches!(cell, CellValue::Null)),
                    }
                };
                let display = if insert.is_some() {
                    match staged {
                        Some(Some(value)) => value.clone(),
                        Some(None) => String::new(),
                        None => new_row_hints
                            .and_then(|hints| hints.get(&column.name))
                            .map(|column| column.hint.clone())
                            .unwrap_or_else(|| "(Null)".to_string()),
                    }
                } else {
                    match edited {
                        Some(Some(value)) => value.clone(),
                        Some(None) => String::new(),
                        None => {
                            if is_null {
                                String::new()
                            } else {
                                data_row
                                    .and_then(|data| {
                                        rows.get(data).and_then(|values| values.get(source))
                                    })
                                    .map(|cell| cell.as_display())
                                    .unwrap_or_default()
                            }
                        }
                    }
                };
                let display = if display.contains(['\r', '\n', '\t']) {
                    single_line(&display)
                } else {
                    display
                };
                texts.push(display);
                nulls.push(is_null);
            }
            color_rules.evaluate(&texts, &nulls)
        })
        .collect()
}

/// Translate a record-view selection into logical grid ranges: each selected record column
/// becomes one logical row range over the selected field span, so non-contiguous selected
/// records keep their exact cells.
pub(super) fn logical_ranges_for(
    records: &[usize],
    selection: &CellSelection,
    visible_columns: usize,
    display_rows: usize,
) -> Vec<CellRange> {
    let mut ranges = Vec::new();
    if visible_columns == 0 {
        return ranges;
    }
    for range in &selection.ranges {
        let (field_start, field_end) = range.rows();
        if field_start >= visible_columns {
            continue;
        }
        let field_end = field_end.min(visible_columns - 1);
        let (record_start, record_end) = range.cols();
        for record in record_start..=record_end {
            let Some(&row) = records.get(record) else {
                continue;
            };
            if row >= display_rows {
                continue;
            }
            ranges.push(CellRange {
                anchor: (row, field_start),
                cursor: (row, field_end),
            });
        }
    }
    ranges
}

/// The width of the field-name column: the longest visible field name plus padding.
fn record_name_width_for(columns: &[dbear_core::ColumnInfo], visible_columns: usize) -> f32 {
    let widest = columns
        .iter()
        .take(visible_columns)
        .map(|column| ui::approx_text_width(&column.name))
        .fold(0.0, f32::max);
    (widest + 22.0).clamp(112.0, 280.0)
}

/// The width of each record column for a given table viewport: one record stretches to fill the
/// pane; several share it, clamped so a wide selection scrolls horizontally instead of shrinking
/// every value to illegibility.
fn record_col_width_for(table_width: f32, name_width: f32, records: usize) -> f32 {
    let available = (table_width - name_width).max(0.0);
    match records {
        0 => 240.0,
        1 => available.max(240.0),
        count => (available / count as f32).clamp(180.0, 420.0),
    }
}

impl GridView {
    /// The number of rows the grid scrolls over: page rows normally, visible fields in record view.
    pub(super) fn scroll_row_count(&self) -> usize {
        if self.record_view.is_some() {
            self.state.visible_columns
        } else {
            self.display_row_count()
        }
    }

    pub(super) fn record_name_width(&self) -> f32 {
        record_name_width_for(&self.state.columns, self.state.visible_columns)
    }

    /// The table viewport width, falling back to the pane's last measured width on the first
    /// frame before the scroll handle has bounds.
    fn record_table_width(&self) -> f32 {
        let width = f32::from(self.hscroll.bounds().size.width);
        if width > 0.0 {
            return width;
        }
        let pane = f32::from(self.grid_pane_bounds.borrow().size.width);
        if pane > 0.0 { pane } else { 700.0 }
    }

    pub(super) fn record_col_width(&self) -> f32 {
        let records = self
            .record_view
            .as_ref()
            .map(|view| view.records.len())
            .unwrap_or(0);
        record_col_width_for(self.record_table_width(), self.record_name_width(), records)
    }

    pub(super) fn record_scroll_max(&self) -> f32 {
        let Some(view) = self.record_view.as_ref() else {
            return 0.0;
        };
        let viewport = (self.record_table_width() - self.record_name_width()).max(0.0);
        (self.record_col_width() * view.records.len() as f32 - viewport).max(0.0)
    }

    pub(super) fn record_scroll(&self) -> f32 {
        let Some(view) = self.record_view.as_ref() else {
            return 0.0;
        };
        view.scroll.clamp(0.0, self.record_scroll_max())
    }

    /// Keep record view consistent with the page after a reload, a field layout change or a
    /// save: drop records/selection cells that no longer exist and clamp the pan.
    pub(super) fn sync_record_view(&mut self) {
        let rows = self.display_row_count();
        let cols = self.state.visible_columns;
        if self.record_view.is_none() {
            return;
        }
        if rows == 0 || cols == 0 || self.state.columns.is_empty() {
            self.record_view = None;
            return;
        }
        let table_width = self.record_table_width();
        let name_width = record_name_width_for(&self.state.columns, cols);
        let Some(view) = self.record_view.as_mut() else {
            return;
        };
        let mut seen = std::collections::HashSet::new();
        view.records.retain(|row| *row < rows && seen.insert(*row));
        if view.records.is_empty() {
            view.records.push(0);
        }
        let max_field = cols - 1;
        let max_record = view.records.len() - 1;
        match view.selection.as_mut() {
            Some(selection) => {
                for range in &mut selection.ranges {
                    range.anchor.0 = range.anchor.0.min(max_field);
                    range.cursor.0 = range.cursor.0.min(max_field);
                    range.anchor.1 = range.anchor.1.min(max_record);
                    range.cursor.1 = range.cursor.1.min(max_record);
                }
                if selection.ranges.is_empty() {
                    selection.ranges.push(CellRange::new(0, 0));
                    selection.active = 0;
                }
                selection.active = selection.active.min(selection.ranges.len() - 1);
            }
            None => view.selection = Some(CellSelection::new(0, 0)),
        }
        let viewport = (table_width - name_width).max(0.0);
        let col_width = record_col_width_for(table_width, name_width, view.records.len());
        let max_scroll = (col_width * view.records.len() as f32 - viewport).max(0.0);
        view.scroll = view.scroll.clamp(0.0, max_scroll);
    }

    /// The current selection translated into logical grid coordinates. In grid mode this is the
    /// grid's own selection; in record view each selected record column becomes a logical row
    /// range over the selected field span.
    pub(super) fn effective_logical_selection(&self) -> Option<CellSelection> {
        if let Some(view) = self.record_view.as_ref() {
            let selection = view.selection.as_ref()?;
            let ranges = logical_ranges_for(
                &view.records,
                selection,
                self.state.visible_columns,
                self.display_row_count(),
            );
            if ranges.is_empty() {
                return None;
            }
            return Some(CellSelection { ranges, active: 0 });
        }
        self.state.selection.clone()
    }

    /// Whether either the grid selection or the record-view selection holds cells.
    pub(super) fn has_effective_selection(&self) -> bool {
        if let Some(view) = self.record_view.as_ref() {
            view.selection.is_some()
        } else {
            self.state.selection.is_some()
        }
    }

    /// The page rows selected right now, in display-row coordinates, whichever view is active.
    pub(super) fn selected_display_rows(&self) -> Vec<usize> {
        if self.record_view.is_some() {
            self.record_selected_rows()
        } else {
            self.state
                .selection
                .as_ref()
                .map(CellSelection::row_indices)
                .unwrap_or_default()
        }
    }

    /// The page rows shown as columns that the record-view selection touches.
    pub(super) fn record_selected_rows(&self) -> Vec<usize> {
        let Some(view) = self.record_view.as_ref() else {
            return Vec::new();
        };
        let Some(selection) = view.selection.as_ref() else {
            return Vec::new();
        };
        let rows = self.display_row_count();
        selection
            .col_indices()
            .into_iter()
            .filter_map(|record| view.records.get(record).copied())
            .filter(|row| *row < rows)
            .collect()
    }

    /// The cell the active cursor points at, in logical grid coordinates (page row, display
    /// column), whichever view is active.
    pub(super) fn selection_cursor_logical(&self) -> Option<(usize, usize)> {
        if let Some(view) = self.record_view.as_ref() {
            let (field, record) = view.selection.as_ref()?.active_cursor();
            let row = *view.records.get(record)?;
            (field < self.state.visible_columns && row < self.display_row_count())
                .then_some((row, field))
        } else {
            let (row, col) = self.state.selection.as_ref()?.active_cursor();
            (row < self.display_row_count() && col < self.state.visible_columns)
                .then_some((row, col))
        }
    }

    /// A record-view cell as a logical grid cell (display row, display column).
    fn record_logical_cell(&self, field: usize, record: usize) -> Option<(usize, usize)> {
        let view = self.record_view.as_ref()?;
        let row = *view.records.get(record)?;
        (row < self.display_row_count() && field < self.state.visible_columns)
            .then_some((row, field))
    }

    /// Toggle DBeaver's Grid/Record view: enter on the selected rows (or the active row), leave
    /// by restoring the grid selection to the focused record/field.
    pub(super) fn toggle_record_view(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.record_view.is_some() {
            self.exit_record_view(cx);
            window.focus(&self.focus, cx);
            return;
        }
        if self.is_key_page()
            || self.state.all_columns.is_empty()
            || self.state.visible_columns == 0
            || self.display_row_count() == 0
        {
            return;
        }
        if self.cell_editor.is_some() {
            self.commit_editor(cx);
        }
        if self.value_editor.is_some() {
            self.save_value_editor(window, cx);
        }
        // Complex child rows exist only in the spreadsheet view; record view addresses base
        // records (DBeaver's record mode expands complex values per field instead).
        self.clear_complex_expansion();
        let rows = self.display_row_count();
        let active = self
            .state
            .selection
            .as_ref()
            .map(CellSelection::active_cursor);
        let mut records: Vec<usize> = self
            .state
            .selection
            .as_ref()
            .map(CellSelection::row_indices)
            .unwrap_or_default()
            .into_iter()
            .filter(|row| *row < rows)
            .collect();
        if records.is_empty() {
            records.push(active.map(|(row, _)| row.min(rows - 1)).unwrap_or(0));
        }
        records.sort_unstable();
        records.dedup();
        let field = active
            .map(|(_, col)| col.min(self.state.visible_columns - 1))
            .unwrap_or(0);
        let record = active
            .and_then(|(row, _)| records.iter().position(|candidate| *candidate == row))
            .unwrap_or(0);
        let saved_hscroll_x = f32::from(self.hscroll.offset().x);
        let hscroll_y = self.hscroll.offset().y;
        self.hscroll.set_offset(Point::new(px(0.0), hscroll_y));
        self.record_view = Some(RecordView {
            records,
            selection: Some(CellSelection::new(field, record)),
            scroll: 0.0,
            saved_hscroll_x,
            rule_colors_cache: None,
        });
        self.selecting_cells = false;
        self.select_pointer = None;
        self.select_autoscroll.stop();
        self.cell_press = None;
        self.cell_dragged = false;
        self.date_picker = None;
        self.enum_menu = None;
        self.value_filter_open = false;
        self.list_scroll
            .scroll_to_item(field, ScrollStrategy::Nearest);
        self.record_reveal_col(record);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(super) fn exit_record_view(&mut self, cx: &mut Context<'_, Self>) {
        if self.cell_editor.is_some() {
            self.commit_editor(cx);
        }
        let Some(view) = self.record_view.take() else {
            return;
        };
        let hscroll_y = self.hscroll.offset().y;
        self.hscroll
            .set_offset(Point::new(px(view.saved_hscroll_x), hscroll_y));
        self.selecting_cells = false;
        self.select_pointer = None;
        self.select_autoscroll.stop();
        self.cell_press = None;
        self.cell_dragged = false;
        self.date_picker = None;
        self.enum_menu = None;
        if let Some(selection) = view.selection.as_ref() {
            let (field, record) = selection.active_cursor();
            let cols = self.state.visible_columns;
            if cols > 0
                && let Some(&row) = view.records.get(record)
                && row < self.display_row_count()
            {
                let col = field.min(cols - 1);
                self.state.selection = Some(CellSelection::new(row, col));
                self.list_scroll
                    .scroll_to_item(row, ScrollStrategy::Nearest);
                self.reveal_column(col);
            }
        }
        cx.notify();
    }

    /// Scroll horizontally so record column `record` is fully visible.
    fn record_reveal_col(&mut self, record: usize) {
        let count = match self.record_view.as_ref() {
            Some(view) if record < view.records.len() => view.records.len(),
            _ => return,
        };
        let name_width = self.record_name_width();
        let viewport = (self.record_table_width() - name_width).max(0.0);
        let col_width = record_col_width_for(self.record_table_width(), name_width, count);
        let left = record as f32 * col_width;
        let right = left + col_width;
        let max = (col_width * count as f32 - viewport).max(0.0);
        let scroll = self
            .record_view
            .as_ref()
            .map(|view| view.scroll.clamp(0.0, max))
            .unwrap_or(0.0);
        let target = if left < scroll {
            left
        } else if right > scroll + viewport {
            right - viewport
        } else {
            return;
        };
        if let Some(view) = self.record_view.as_mut() {
            view.scroll = target.clamp(0.0, max);
        }
    }

    /// Select one whole record column (all visible fields of a record).
    pub(super) fn record_select_record_column(
        &mut self,
        record: usize,
        cx: &mut Context<'_, Self>,
    ) {
        let fields = self.state.visible_columns;
        let Some(view) = self.record_view.as_mut() else {
            return;
        };
        if fields == 0 || record >= view.records.len() {
            return;
        }
        view.selection = Some(CellSelection::single((0, record), (fields - 1, record)));
        self.cell_press = None;
        self.selecting_cells = false;
        self.record_reveal_col(record);
        cx.notify();
    }

    /// Select one record-view cell, extending from `anchor` when given, and scroll it into view.
    pub(super) fn record_select_cell(
        &mut self,
        (field, record): (usize, usize),
        anchor: Option<(usize, usize)>,
        cx: &mut Context<'_, Self>,
    ) {
        let field = field.min(self.state.visible_columns.saturating_sub(1));
        let record = {
            let count = self
                .record_view
                .as_ref()
                .map(|view| view.records.len())
                .unwrap_or(0);
            record.min(count.saturating_sub(1))
        };
        if let Some(view) = self.record_view.as_mut() {
            view.selection = Some(CellSelection::single(
                anchor.unwrap_or((field, record)),
                (field, record),
            ));
        }
        self.list_scroll
            .scroll_to_item(field, ScrollStrategy::Nearest);
        self.record_reveal_col(record);
        cx.notify();
    }

    /// Select every visible record-view cell (Ctrl+A).
    pub(super) fn record_select_all(&mut self, cx: &mut Context<'_, Self>) {
        let fields = self.state.visible_columns;
        let Some(view) = self.record_view.as_mut() else {
            return;
        };
        let records = view.records.len();
        if fields == 0 || records == 0 {
            return;
        }
        view.selection = Some(CellSelection::single((0, 0), (fields - 1, records - 1)));
        self.cell_press = None;
        self.selecting_cells = false;
        cx.notify();
    }

    /// Arrow / Delete / Enter / typing on the record-view selection.
    pub(super) fn record_key(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some((field, record)) = self
            .record_view
            .as_ref()
            .and_then(|view| view.selection.as_ref())
            .map(CellSelection::active_cursor)
        else {
            return;
        };
        let field_count = self.state.visible_columns;
        let record_count = self
            .record_view
            .as_ref()
            .map(|view| view.records.len())
            .unwrap_or(0);
        if field_count == 0 || record_count == 0 {
            return;
        }
        match keystroke.key.as_str() {
            "up" | "down" | "left" | "right" => {
                let (mut new_field, mut new_record) = (field, record);
                match keystroke.key.as_str() {
                    "up" => new_field = new_field.saturating_sub(1),
                    "down" => new_field = (new_field + 1).min(field_count - 1),
                    "left" => new_record = new_record.saturating_sub(1),
                    "right" => new_record = (new_record + 1).min(record_count - 1),
                    _ => {}
                }
                let anchor = keystroke.modifiers.shift.then(|| {
                    self.record_view
                        .as_ref()
                        .and_then(|view| view.selection.as_ref())
                        .map_or((field, record), |selection| selection.active().anchor)
                });
                self.record_select_cell((new_field, new_record), anchor, cx);
                cx.stop_propagation();
            }
            "delete" if !keystroke.modifiers.alt => {
                let cells = self
                    .effective_logical_selection()
                    .map(|selection| selection.cells())
                    .unwrap_or_default();
                self.set_cells_null(cells, cx);
                cx.stop_propagation();
            }
            "enter" => {
                self.record_begin_edit((field, record), None, window, cx);
                cx.stop_propagation();
            }
            _ => {
                if let Some(text) = keystroke.key_char.as_ref()
                    && let Some(character) = text.chars().next()
                    && !character.is_control()
                {
                    self.record_begin_edit((field, record), Some(character), window, cx);
                    cx.stop_propagation();
                }
            }
        }
    }

    pub(super) fn record_begin_edit(
        &mut self,
        (field, record): (usize, usize),
        initial: Option<char>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some((row, col)) = self.record_logical_cell(field, record) else {
            return;
        };
        self.begin_edit((row, col), initial, window, cx);
    }

    /// Keyboard jumps (Tab, Page Up/Down, Home/End, ...) over the transposed dimensions.
    pub(super) fn record_jump(&mut self, jump: GridJump, extend: bool, cx: &mut Context<'_, Self>) {
        let Some(view) = self.record_view.as_ref() else {
            return;
        };
        let fields = self.state.visible_columns;
        let records = view.records.len();
        if fields == 0 || records == 0 {
            return;
        }
        let (cursor, anchor) = match view.selection.as_ref() {
            Some(selection) => (selection.active_cursor(), selection.active().anchor),
            None => ((0, 0), (0, 0)),
        };
        let target = super::grid_input::grid_jump_target(
            cursor,
            fields,
            records,
            jump,
            self.grid_page_rows(),
        );
        self.record_select_cell(target, extend.then_some(anchor), cx);
    }

    /// The logical row/col of the cell being edited, as record-view (field, record) coordinates.
    fn record_editor_visual(&self, row: usize, col: usize) -> Option<(usize, usize)> {
        let view = self.record_view.as_ref()?;
        let record = view
            .records
            .iter()
            .position(|candidate| *candidate == row)?;
        Some((col, record))
    }

    /// Tab inside a record-view cell editor: stage the value and select the next/previous visual
    /// cell, wrapping across fields/records like the grid's own Tab.
    pub(super) fn record_editor_tab(
        &mut self,
        row: usize,
        col: usize,
        backwards: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some((field, record)) = self.record_editor_visual(row, col) else {
            return;
        };
        let fields = self.state.visible_columns;
        let records = self
            .record_view
            .as_ref()
            .map(|view| view.records.len())
            .unwrap_or(0);
        if fields == 0 || records == 0 {
            return;
        }
        let jump = if backwards {
            GridJump::Prev
        } else {
            GridJump::Next
        };
        let target = super::grid_input::grid_jump_target((field, record), fields, records, jump, 1);
        self.record_select_cell(target, None, cx);
        window.focus(&self.focus, cx);
    }

    /// Up/Down inside a record-view cell editor: stage the value and move to the adjacent visual
    /// cell (field on Up/Down, record column on Left/Right at the text edge).
    pub(super) fn record_editor_move(
        &mut self,
        row: usize,
        col: usize,
        d_row: isize,
        d_col: isize,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some((field, record)) = self.record_editor_visual(row, col) else {
            return;
        };
        let fields = self.state.visible_columns;
        let records = self
            .record_view
            .as_ref()
            .map(|view| view.records.len())
            .unwrap_or(0);
        if fields == 0 || records == 0 {
            return;
        }
        let next_field = (field as isize + d_row).clamp(0, fields as isize - 1) as usize;
        let next_record = (record as isize + d_col).clamp(0, records as isize - 1) as usize;
        self.record_select_cell((next_field, next_record), None, cx);
        window.focus(&self.focus, cx);
    }

    /// Hit-test the record table: `Gutter(field)` for the field-name column, `Cell(field, record)`
    /// for a value cell, in record-view coordinates.
    fn record_hit(&self, position: Point<Pixels>) -> Option<GridHit> {
        let view = self.record_view.as_ref()?;
        if view.records.is_empty() || self.state.visible_columns == 0 {
            return None;
        }
        let handle = self.list_scroll.0.borrow().base_handle.clone();
        let bounds = handle.bounds();
        if bounds.size.width <= px(0.0) || bounds.size.height <= px(0.0) {
            return None;
        }
        let viewport = self.hscroll.bounds();
        let local_x = if viewport.size.width > px(0.0) {
            f32::from(position.x) - f32::from(viewport.left())
        } else {
            f32::from(position.x) - f32::from(bounds.left())
        };
        let local_y =
            f32::from(position.y) - f32::from(bounds.top()) - f32::from(handle.offset().y);
        if local_x < 0.0 || local_y < 0.0 {
            return None;
        }
        let field = (local_y / GRID_ROW_HEIGHT).floor() as usize;
        if field >= self.state.visible_columns {
            return None;
        }
        let name_width = self.record_name_width();
        if local_x < name_width {
            return Some(GridHit::Gutter(field));
        }
        let col_width = self.record_col_width();
        if col_width <= 0.0 {
            return None;
        }
        let x = local_x - name_width + self.record_scroll();
        let record = (x / col_width).floor() as usize;
        if record >= view.records.len() {
            return None;
        }
        Some(GridHit::Cell(field, record))
    }

    pub(super) fn record_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.fill_drag = None;
        if self.cell_editor.is_some() {
            let editing_here = self
                .record_hit(event.position)
                .is_some_and(|hit| match hit {
                    GridHit::Cell(field, record) => self
                        .record_logical_cell(field, record)
                        .is_some_and(|(row, col)| {
                            self.cell_editor
                                .as_ref()
                                .is_some_and(|editor| editor.row == row && editor.col == col)
                        }),
                    GridHit::Gutter(_) => false,
                });
            if editing_here {
                self.cell_press = None;
                self.selecting_cells = false;
                self.select_autoscroll.stop();
                self.select_pointer = None;
                return;
            }
            self.finish_cell_editor(cx);
        }
        self.date_picker = None;
        self.select_autoscroll.stop();
        self.select_pointer = None;
        let Some(hit) = self.record_hit(event.position) else {
            self.cell_press = None;
            window.focus(&self.focus, cx);
            cx.notify();
            return;
        };
        let field_count = self.state.visible_columns;
        let record_count = self
            .record_view
            .as_ref()
            .map(|view| view.records.len())
            .unwrap_or(0);
        if field_count == 0 || record_count == 0 {
            return;
        }
        let ctrl = event.modifiers.control || event.modifiers.platform;
        self.cell_dragged = false;
        match hit {
            GridHit::Gutter(field) => {
                self.cell_press = None;
                self.select_rows = true;
                let last = record_count - 1;
                if event.modifiers.shift {
                    if let Some(selection) = self
                        .record_view
                        .as_mut()
                        .and_then(|view| view.selection.as_mut())
                    {
                        let active = &mut selection.ranges[selection.active];
                        active.cursor = (field, last);
                    } else if let Some(view) = self.record_view.as_mut() {
                        view.selection = Some(CellSelection::single((field, 0), (field, last)));
                    }
                } else if ctrl {
                    self.record_add_or_remove_range(field, 0, field, last);
                } else if let Some(view) = self.record_view.as_mut() {
                    view.selection = Some(CellSelection::single((field, 0), (field, last)));
                }
            }
            GridHit::Cell(field, record) => {
                self.select_rows = false;
                if event.modifiers.shift {
                    self.cell_press = None;
                    if let Some(selection) = self
                        .record_view
                        .as_mut()
                        .and_then(|view| view.selection.as_mut())
                    {
                        let active = &mut selection.ranges[selection.active];
                        active.cursor = (field, record);
                    } else if let Some(view) = self.record_view.as_mut() {
                        view.selection = Some(CellSelection::new(field, record));
                    }
                } else if ctrl {
                    self.cell_press = None;
                    self.record_add_or_remove_range(field, record, field, record);
                } else {
                    self.cell_press_reselect = self.record_view.as_ref().is_some_and(|view| {
                        view.selection.as_ref().is_some_and(|selection| {
                            selection.ranges.len() == 1
                                && selection.active().anchor == (field, record)
                                && selection.active().cursor == (field, record)
                        })
                    });
                    if let Some(view) = self.record_view.as_mut() {
                        view.selection = Some(CellSelection::new(field, record));
                    }
                    self.cell_press = Some((field, record));
                }
            }
        }
        self.selecting_cells = !ctrl || event.modifiers.shift;
        self.select_pointer = self.selecting_cells.then_some(event.position);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn record_add_or_remove_range(
        &mut self,
        anchor_field: usize,
        anchor_record: usize,
        cursor_field: usize,
        cursor_record: usize,
    ) {
        let Some(view) = self.record_view.as_mut() else {
            return;
        };
        let Some(selection) = view.selection.as_mut() else {
            view.selection = Some(CellSelection::single(
                (anchor_field, anchor_record),
                (cursor_field, cursor_record),
            ));
            return;
        };
        if !selection.contains(anchor_field, anchor_record) {
            selection.ranges.push(CellRange {
                anchor: (anchor_field, anchor_record),
                cursor: (cursor_field, cursor_record),
            });
            selection.active = selection.ranges.len() - 1;
            return;
        }
        selection.subtract(CellRange {
            anchor: (anchor_field, anchor_record),
            cursor: (cursor_field, cursor_record),
        });
        if selection.ranges.is_empty() {
            view.selection = None;
        }
    }

    /// Extend the record-view selection to the pointer during a drag.
    pub(super) fn record_select_move(
        &mut self,
        position: Point<Pixels>,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let Some(field) = self.grid_drag_row(position) else {
            return false;
        };
        let record_count = self
            .record_view
            .as_ref()
            .map(|view| view.records.len())
            .unwrap_or(0);
        if record_count == 0 {
            return false;
        }
        let record = self.grid_drag_col(position).min(record_count - 1);
        let mut changed = false;
        if self.select_rows {
            let anchor = self
                .record_view
                .as_ref()
                .and_then(|view| view.selection.as_ref())
                .map(|selection| selection.active().anchor.0)
                .unwrap_or(field);
            let next = CellSelection::single((anchor, 0), (field, record_count - 1));
            if self
                .record_view
                .as_ref()
                .and_then(|view| view.selection.as_ref())
                != Some(&next)
                && let Some(view) = self.record_view.as_mut()
            {
                view.selection = Some(next);
                changed = true;
            }
        } else if let Some(view) = self.record_view.as_mut()
            && let Some(selection) = view.selection.as_mut()
        {
            let active = &mut selection.ranges[selection.active];
            if active.cursor != (field, record) {
                active.cursor = (field, record);
                changed = true;
            }
        }
        if self
            .cell_press
            .is_some_and(|press| press != (field, record))
            && !self.cell_dragged
        {
            self.cell_dragged = true;
            changed = true;
        }
        if changed {
            cx.notify();
        }
        changed
    }

    /// Mouse-up over a record-view cell: a boolean cell toggles on the single click, otherwise a
    /// second click (or a double click) opens the in-place editor.
    pub(super) fn record_click_release(
        &mut self,
        click_count: usize,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let press = self.cell_press.take();
        let dragged = self.cell_dragged;
        self.cell_dragged = false;
        let Some((field, record)) = press else {
            return;
        };
        if dragged {
            return;
        }
        let Some((row, col)) = self.record_logical_cell(field, record) else {
            return;
        };
        if self.is_bool_cell(row, col, cx) {
            self.toggle_bool_cell((row, col), cx);
        } else {
            let reselect = std::mem::take(&mut self.cell_press_reselect);
            if click_count >= 2 {
                self.apply_cell_double_click((row, col), window, cx);
            } else if reselect {
                self.begin_edit((row, col), None, window, cx);
            }
        }
    }

    /// Right-click in record view: select the cell under the pointer when it is not already
    /// selected, then open the grid context menu with its logical cell (field filter still works).
    pub(super) fn record_right_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.cell_editor.is_some() {
            let editing_here = self
                .record_hit(event.position)
                .is_some_and(|hit| match hit {
                    GridHit::Cell(field, record) => self
                        .record_logical_cell(field, record)
                        .is_some_and(|(row, col)| {
                            self.cell_editor
                                .as_ref()
                                .is_some_and(|editor| editor.row == row && editor.col == col)
                        }),
                    GridHit::Gutter(_) => false,
                });
            if editing_here {
                return;
            }
            self.finish_cell_editor(cx);
        }
        let record_count = self
            .record_view
            .as_ref()
            .map(|view| view.records.len())
            .unwrap_or(0);
        let logical = if let Some(hit) = self.record_hit(event.position) {
            let inside = match hit {
                GridHit::Gutter(field) => self
                    .record_view
                    .as_ref()
                    .and_then(|view| view.selection.as_ref())
                    .is_some_and(|selection| {
                        let (start_row, end_row) = selection.rows();
                        let (start_col, end_col) = selection.cols();
                        field >= start_row
                            && field <= end_row
                            && start_col == 0
                            && end_col + 1 == record_count
                    }),
                GridHit::Cell(field, record) => self
                    .record_view
                    .as_ref()
                    .and_then(|view| view.selection.as_ref())
                    .is_some_and(|selection| selection.contains(field, record)),
            };
            if !inside {
                let selection = match hit {
                    GridHit::Gutter(field) => {
                        CellSelection::single((field, 0), (field, record_count.saturating_sub(1)))
                    }
                    GridHit::Cell(field, record) => CellSelection::new(field, record),
                };
                if let Some(view) = self.record_view.as_mut() {
                    view.selection = Some(selection);
                }
            }
            match hit {
                GridHit::Cell(field, record) => self.record_logical_cell(field, record),
                GridHit::Gutter(_) => None,
            }
        } else {
            None
        };
        self.open_grid_menu(event.position, logical, window, cx);
        cx.notify();
    }

    /// Paste a copied block into the record view in its displayed layout: block rows map to
    /// fields, block columns map to record columns, anchored at the selection's top-left cell.
    pub(super) fn paste_record_block(
        &mut self,
        block: &[Vec<Option<String>>],
        cx: &mut Context<'_, Self>,
    ) {
        if !self.state.editable {
            return;
        }
        let Some(view) = self.record_view.as_ref() else {
            return;
        };
        let Some(selection) = view.selection.clone() else {
            return;
        };
        let records = view.records.clone();
        let fields = self.state.visible_columns;
        if fields == 0 || records.is_empty() {
            return;
        }
        let mut action = Vec::new();
        let single_fill = !selection.is_single_cell()
            && block.len() == 1
            && block.first().is_some_and(|row| row.len() == 1);
        if single_fill {
            let value = &block[0][0];
            for (field, record) in selection.cells() {
                if let Some((row, col)) = self.record_logical_cell(field, record) {
                    self.stage_paste_cell(row, col, value, &mut action);
                }
            }
        } else {
            let range = selection.active();
            let start_field = range.rows().0;
            let start_record = range.cols().0;
            for (offset_row, values) in block.iter().enumerate() {
                let field = start_field + offset_row;
                if field >= fields {
                    break;
                }
                for (offset_col, value) in values.iter().enumerate() {
                    let record = start_record + offset_col;
                    let Some(&row) = records.get(record) else {
                        break;
                    };
                    if row >= self.display_row_count() {
                        continue;
                    }
                    self.stage_paste_cell(row, field, value, &mut action);
                }
            }
        }
        if !action.is_empty() {
            self.state.redo.clear();
            self.state.undo.push(action);
            if self.state.undo.len() > 256 {
                self.state.undo.remove(0);
            }
        }
        cx.notify();
    }

    /// The window-local origin and width of a record-view cell for overlays (date picker, ENUM
    /// list): `(left, cell_top, width)` relative to the table pane.
    pub(super) fn record_popup_anchor(&self, logical_row: usize, col: usize) -> (f32, f32, f32) {
        let Some(view) = self.record_view.as_ref() else {
            return (0.0, 0.0, 0.0);
        };
        let field = col.min(self.state.visible_columns.saturating_sub(1));
        let record = view
            .records
            .iter()
            .position(|row| *row == logical_row)
            .unwrap_or(0);
        let name_width = self.record_name_width();
        let col_width = self.record_col_width();
        let scroll = self.record_scroll();
        let handle = self.list_scroll.0.borrow().base_handle.clone();
        let offset_y = f32::from(handle.offset().y);
        let left = (name_width + record as f32 * col_width - scroll).max(0.0);
        let top = GRID_ROW_HEIGHT + field as f32 * GRID_ROW_HEIGHT + offset_y;
        (left, top, col_width)
    }

    /// The full content width of the record table (field names plus every record column).
    pub(super) fn record_content_width(&self) -> f32 {
        let Some(view) = self.record_view.as_ref() else {
            return 0.0;
        };
        self.record_name_width() + self.record_col_width() * view.records.len() as f32
    }

    /// Render the record view: DBeaver's tall field/value table with the selected records as
    /// columns. Keeps the grid's toolbar, filter popups, footer, overlays and shortcuts.
    pub(super) fn render_record_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let prefs = self.presentation_prefs(cx);
        let grid_id = self.state.id;
        let Some(view) = self.record_view.as_ref() else {
            return div().into_any_element();
        };
        let records = view.records.clone();
        let selection = view.selection.clone();
        let scroll = view.scroll.clamp(0.0, self.record_scroll_max());
        let field_count = self.state.visible_columns;
        let header_height = GRID_ROW_HEIGHT;
        let name_width = self.record_name_width();
        let col_width = self.record_col_width();

        // The top header: an empty corner over the field-name column, then one "Row #N" header
        // per selected record (DBeaver's record-mode column headers). Only the panned-in window
        // is built: with a whole page selected (Ctrl+A) the record columns far outnumber the
        // viewport, and off-window headers would be rebuilt every frame for nothing.
        let header_first = ((scroll / col_width).floor() as usize).saturating_sub(2);
        let header_window = ((self.record_table_width() - self.record_name_width()).max(0.0)
            / col_width)
            .ceil() as usize
            + 4;
        let header_last = (header_first + header_window).min(records.len());
        let mut header_cells: Vec<AnyElement> = Vec::with_capacity(header_last - header_first);
        for (record, &display_row) in records
            .iter()
            .enumerate()
            .skip(header_first)
            .take(header_last - header_first)
        {
            let deleted = matches!(self.row_at(display_row), Some(GridRow::Data(data)) if self.state.deletes.contains(&data));
            let insert = matches!(self.row_at(display_row), Some(GridRow::Insert(_)));
            let label = t!("grid.record.row_header", row = display_row + 1).to_string();
            header_cells.push(
                div()
                    .id(SharedString::from(format!(
                        "grid-record-head-{grid_id}-{record}"
                    )))
                    .flex()
                    .items_center()
                    .h(px(header_height))
                    .w(px(col_width))
                    .flex_none()
                    .px(px(6.0))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .border_r_1()
                    .border_color(rgb(theme.grid_line))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(if deleted {
                        theme.danger
                    } else if insert {
                        theme.primary
                    } else {
                        theme.text_muted
                    }))
                    .cursor_pointer()
                    .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                    .on_click(cx.listener(move |this, _event, window, cx| {
                        this.record_select_record_column(record, cx);
                        window.focus(&this.focus, cx);
                    }))
                    .child(label)
                    .into_any_element(),
            );
        }
        let header = div()
            .flex()
            .flex_row()
            .flex_none()
            .w_full()
            .bg(rgb(if self.inserts.is_empty() {
                theme.header_bg
            } else {
                theme.cell_edit_bg
            }))
            .border_b_1()
            .border_color(rgb(theme.border))
            .child(
                div()
                    .w(px(name_width))
                    .h(px(header_height))
                    .flex_none()
                    .border_r_1()
                    .border_color(rgb(theme.grid_line)),
            )
            .child(scrolling_column_group(
                header_cells,
                scroll - header_first as f32 * col_width,
                header_height,
            ));

        // Snapshot everything the virtualized row closure reads so it owns no borrow of `self`.
        let rows = self.state.rows.clone();
        let edits = self.state.edits.clone();
        let deletes = self.state.deletes.clone();
        let columns = Arc::new(self.state.columns.clone());
        let column_order = Arc::new(self.state.column_order.clone());
        let inserts = self.inserts.clone();
        let new_row_hints = self.new_row_columns.clone();
        let color_rules = self.prepared_color_rules(
            cx,
            &self.state.columns[..field_count.min(self.state.columns.len())],
        );
        // Color rules are row-oriented in the grid but transposed here: resolve every selected
        // record's field texts once so whole-row and per-field rules can be looked up per cell.
        // The result is cached against every input it reads ([`RecordRuleColorsCache`]), so
        // scrolling, selection and spinner frames reuse it instead of re-parsing every selected
        // record's fields each frame.
        let cached_rule_colors = self.record_view.as_ref().and_then(|view| {
            let cache = view.rule_colors_cache.as_ref()?;
            let columns_match = cache.columns_key.len() == field_count
                && cache
                    .columns_key
                    .iter()
                    .zip(self.state.columns.iter())
                    .all(|(name, info)| name == &info.name);
            (Arc::ptr_eq(&cache.rows, &rows)
                && cache.records.as_slice() == records.as_slice()
                && cache.edits == edits
                && cache.inserts == inserts
                && match (&cache.quick_filter, &self.find_quick_filter) {
                    (None, None) => true,
                    (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                    _ => false,
                }
                && match (&cache.new_row_hints, &new_row_hints) {
                    (None, None) => true,
                    (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                    _ => false,
                }
                && columns_match
                && cache.column_order.as_slice() == column_order.as_slice()
                && cache.field_count == field_count
                && Arc::ptr_eq(&cache.color_rules, &color_rules))
            .then(|| Arc::clone(&cache.colors))
        });
        let record_rule_colors = match cached_rule_colors {
            Some(colors) => colors,
            None => {
                let colors = Arc::new(compute_record_rule_colors(
                    &records,
                    &inserts,
                    &rows,
                    self.find_quick_filter
                        .as_ref()
                        .map(|filter| filter.data_rows.as_slice()),
                    &edits,
                    &columns,
                    &column_order,
                    field_count,
                    new_row_hints.as_deref(),
                    &color_rules,
                ));
                if let Some(view) = self.record_view.as_mut() {
                    view.rule_colors_cache = Some(RecordRuleColorsCache {
                        rows: Arc::clone(&rows),
                        // The results are indexed by record position, so the selection itself is
                        // part of the key (防御性:当前调用图下 rows/inserts 变化必然伴随它失效,
                        // 但直接改 view.records 的新路径会踩雷).
                        records: records.clone(),
                        edits: edits.clone(),
                        inserts: inserts.clone(),
                        quick_filter: self.find_quick_filter.clone(),
                        new_row_hints: new_row_hints.clone(),
                        columns_key: self.state.columns
                            [..field_count.min(self.state.columns.len())]
                            .iter()
                            .map(|info| info.name.clone())
                            .collect(),
                        column_order: column_order.as_ref().clone(),
                        field_count,
                        color_rules: Arc::clone(&color_rules),
                        colors: Arc::clone(&colors),
                    });
                }
                colors
            }
        };
        let record_columns = Arc::new(records);
        let selection = Arc::new(selection);
        let action_weak = self.self_weak.clone();
        let editing_cell = self
            .cell_editor
            .as_ref()
            .map(|editor| (editor.row, editor.col, editor.input.clone()));
        let editing_temporal = self.cell_editor.as_ref().and_then(|editor| {
            (!editor.readonly
                && self
                    .state
                    .columns
                    .get(editor.col)
                    .is_some_and(|column| is_temporal_type(&column.data_type)))
            .then_some((editor.row, editor.col))
        });
        let editing_enum = self
            .cell_editor
            .as_ref()
            .filter(|editor| editing_temporal.is_none() && !editor.readonly)
            .filter(|editor| !self.column_members(editor.col).is_empty())
            .map(|editor| (editor.row, editor.col));
        let pressed = self.cell_press;
        let dragged = self.cell_dragged;
        let column_aligns: Arc<Vec<GridColumnAlign>> = Arc::new(
            columns
                .iter()
                .map(|column| {
                    grid_column_alignment_with(
                        &column.data_type,
                        prefs.show_boolean_as_checkbox,
                        prefs.right_justify_numbers,
                        prefs.right_justify_datetime,
                    )
                })
                .collect(),
        );
        let data_rows = rows.len();
        let quick_filter = self.find_quick_filter.clone();
        let list = uniform_list(
            SharedString::from(format!("grid-record-rows-{grid_id}")),
            field_count,
            move |range, _window, _cx| {
                range
                    .map(|field| {
                        let column = &columns[field];
                        let align = column_aligns
                            .get(field)
                            .copied()
                            .unwrap_or(GridColumnAlign::Left);
                        let source = column_order.get(field).copied().unwrap_or(field);
                        let row_selected = selection.as_ref().as_ref().is_some_and(|selection| {
                            let (start_row, end_row) = selection.rows();
                            let (start_col, end_col) = selection.cols();
                            field >= start_row
                                && field <= end_row
                                && start_col == 0
                                && end_col + 1 == record_columns.len()
                        });
                        let mut tip = column.name.clone();
                        if !column.data_type.is_empty() {
                            tip.push_str(&format!(" · {}", column.data_type));
                        }
                        if !column.comment.is_empty() {
                            tip.push_str(&format!("\n{}", column.comment));
                        }
                        let mut name_cell = div()
                            .id(SharedString::from(format!(
                                "grid-record-name-{grid_id}-{field}"
                            )))
                            .flex()
                            .items_center()
                            .h(px(GRID_ROW_HEIGHT))
                            .w(px(name_width))
                            .flex_none()
                            .pl(px(8.0))
                            .pr(px(6.0))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .border_r_1()
                            .border_b_1()
                            .border_color(rgb(theme.grid_line))
                            .bg(rgb(if row_selected {
                                theme.grid_selection_bg
                            } else {
                                theme.header_bg
                            }))
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(if row_selected {
                                theme.grid_selection_text
                            } else {
                                theme.text
                            }))
                            .child(
                                div()
                                    .w_full()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .child(column.name.clone()),
                            );
                        if row_selected {
                            name_cell = name_cell.text_color(rgb(theme.grid_selection_text));
                        }
                        name_cell = name_cell.tooltip(ui::text_tooltip(tip));

                        let mut value_cells: Vec<AnyElement> =
                            Vec::with_capacity(record_columns.len());
                        for (record, &display_row) in record_columns.iter().enumerate() {
                            let origin = filtered_row_origin(
                                quick_filter
                                    .as_ref()
                                    .map(|filter| filter.data_rows.as_slice()),
                                &inserts,
                                data_rows,
                                display_row,
                            );
                            let data_row = match origin {
                                Some(GridRow::Data(data)) => Some(data),
                                _ => None,
                            };
                            let insert = match origin {
                                Some(GridRow::Insert(index)) => {
                                    inserts.get(index).map(|insert| &insert.values)
                                }
                                _ => None,
                            };
                            let row_deleted = data_row.is_some_and(|data| deletes.contains(&data));
                            let selected = selection
                                .as_ref()
                                .as_ref()
                                .is_some_and(|selection| selection.contains(field, record));
                            let staged = insert.and_then(|values| values.get(&field));
                            let edited = data_row.and_then(|data| edits.get(&(data, field)));
                            let editing_here = matches!(
                                &editing_cell,
                                Some((row, col, _)) if *row == display_row && *col == field
                            );
                            let pressing_here = !dragged && pressed == Some((field, record));
                            let base_background = if row_deleted {
                                theme.row_delete_bg
                            } else if insert.is_some() {
                                theme.row_insert_bg
                            } else {
                                theme.editor_bg
                            };
                            let record_rules = record_rule_colors.get(record);
                            let field_rules = record_rules
                                .and_then(|rules| rules.cells.get(field))
                                .copied()
                                .unwrap_or_default();
                            let rule_background = field_rules
                                .background
                                .or_else(|| record_rules.and_then(|rules| rules.row.background));
                            let rule_foreground = field_rules
                                .foreground
                                .or_else(|| record_rules.and_then(|rules| rules.row.foreground));
                            let cell_background = if editing_here || pressing_here {
                                theme.input_bg
                            } else if selected {
                                theme.grid_selection_bg
                            } else if edited.is_some() || staged.is_some() || insert.is_some() {
                                theme.cell_edit_bg
                            } else if !row_deleted && let Some(color) = rule_background {
                                color
                            } else {
                                base_background
                            };
                            let is_null = if insert.is_some() {
                                !matches!(staged, Some(Some(_)))
                            } else {
                                match edited {
                                    Some(Some(_)) => false,
                                    Some(None) => true,
                                    None => rows
                                        .get(data_row.unwrap_or(usize::MAX))
                                        .and_then(|values| values.get(source))
                                        .is_none_or(|cell| matches!(cell, CellValue::Null)),
                                }
                            };
                            let display = if insert.is_some() {
                                match staged {
                                    Some(Some(value)) => value.clone(),
                                    Some(None) => String::new(),
                                    None => new_row_hints
                                        .as_ref()
                                        .and_then(|hints| hints.get(&column.name))
                                        .map(|column| column.hint.clone())
                                        .unwrap_or_else(|| "(Null)".to_string()),
                                }
                            } else {
                                match edited {
                                    Some(Some(value)) => value.clone(),
                                    Some(None) => String::new(),
                                    None => {
                                        if is_null {
                                            String::new()
                                        } else {
                                            data_row
                                                .and_then(|data| {
                                                    rows.get(data)
                                                        .and_then(|values| values.get(source))
                                                })
                                                .map(|cell| cell.as_display())
                                                .unwrap_or_default()
                                        }
                                    }
                                }
                            };
                            let display = if display.contains(['\r', '\n', '\t']) {
                                single_line(&display)
                            } else {
                                display
                            };
                            let bool_glyph = prefs.show_boolean_as_checkbox
                                && matches!(align, GridColumnAlign::Center)
                                && !editing_here
                                && !pressing_here
                                && matches!(display.as_str(), "true" | "false");
                            let mut cell_element = div()
                                .flex()
                                .items_center()
                                .h(px(GRID_ROW_HEIGHT))
                                .w(px(col_width))
                                .flex_none()
                                .px(px(6.0))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .border_r_1()
                                .border_b_1()
                                .border_color(rgb(theme.grid_line))
                                .bg(rgb(cell_background));
                            if editing_temporal == Some((display_row, field)) {
                                let toggle_weak = action_weak.clone();
                                cell_element = cell_element.relative().pr(px(22.0)).child(
                                    div()
                                        .id(SharedString::from(format!(
                                            "date-toggle-{display_row}-{field}"
                                        )))
                                        .absolute()
                                        .right(px(1.0))
                                        .top(px(1.0))
                                        .bottom(px(1.0))
                                        .w(px(18.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(move |style| style.bg(rgb(theme.button_hover_bg)))
                                        .border_1()
                                        .border_color(rgb(theme.button_border))
                                        .bg(rgb(theme.button_bg))
                                        .text_size(px(11.0))
                                        .text_color(rgb(theme.text))
                                        .on_click(move |_event, window, cx| {
                                            let _ = toggle_weak.update(cx, |grid, cx| {
                                                grid.toggle_date_picker(
                                                    display_row,
                                                    field,
                                                    window,
                                                    cx,
                                                );
                                            });
                                        })
                                        .child("…"),
                                );
                            }
                            if editing_enum == Some((display_row, field)) {
                                let toggle_weak = action_weak.clone();
                                cell_element = cell_element.relative().pr(px(22.0)).child(
                                    div()
                                        .id(SharedString::from(format!(
                                            "enum-toggle-{display_row}-{field}"
                                        )))
                                        .absolute()
                                        .right(px(1.0))
                                        .top(px(1.0))
                                        .bottom(px(1.0))
                                        .w(px(18.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(move |style| style.bg(rgb(theme.button_hover_bg)))
                                        .border_1()
                                        .border_color(rgb(theme.button_border))
                                        .bg(rgb(theme.button_bg))
                                        .text_size(px(10.0))
                                        .text_color(rgb(theme.text))
                                        .on_mouse_down(MouseButton::Left, |_event, window, _cx| {
                                            window.prevent_default();
                                        })
                                        .on_click(move |_event, _window, cx| {
                                            let _ = toggle_weak.update(cx, |grid, cx| {
                                                grid.toggle_enum_menu(cx);
                                            });
                                        })
                                        .child("▾"),
                                );
                                let key_weak = action_weak.clone();
                                cell_element = cell_element.on_key_down(
                                    move |event: &KeyDownEvent, _window, cx| {
                                        let keystroke = &event.keystroke;
                                        let opens = keystroke.key == "f4"
                                            || (keystroke.modifiers.alt
                                                && (keystroke.key == "down"
                                                    || keystroke.key == "up"));
                                        if opens {
                                            let _ = key_weak.update(cx, |grid, cx| {
                                                grid.toggle_enum_menu(cx);
                                            });
                                            cx.stop_propagation();
                                        }
                                    },
                                );
                            }
                            if editing_here || pressing_here {
                                cell_element = cell_element.text_color(rgb(theme.text));
                            } else if selected {
                                cell_element =
                                    cell_element.text_color(rgb(theme.grid_selection_text));
                            } else if is_null {
                                cell_element = cell_element
                                    .text_color(rgb(theme.text_null))
                                    .font_weight(FontWeight::THIN);
                            } else if !row_deleted && let Some(color) = rule_foreground {
                                cell_element = cell_element.text_color(rgb(color));
                            }
                            if editing_here {
                                let next_weak = action_weak.clone();
                                let prev_weak = action_weak.clone();
                                let up_weak = action_weak.clone();
                                let down_weak = action_weak.clone();
                                cell_element = cell_element
                                    .key_context(GRID_CELL_CONTEXT)
                                    .on_action(move |_: &NextCell, window, cx| {
                                        let _ = next_weak.update(cx, |grid, cx| {
                                            grid.cell_editor_tab(false, window, cx);
                                        });
                                    })
                                    .on_action(move |_: &PrevCell, window, cx| {
                                        let _ = prev_weak.update(cx, |grid, cx| {
                                            grid.cell_editor_tab(true, window, cx);
                                        });
                                    })
                                    .on_action(move |_: &MoveCellUp, window, cx| {
                                        let _ = up_weak.update(cx, |grid, cx| {
                                            grid.cell_editor_move(-1, 0, window, cx);
                                        });
                                    })
                                    .on_action(move |_: &MoveCellDown, window, cx| {
                                        let _ = down_weak.update(cx, |grid, cx| {
                                            grid.cell_editor_move(1, 0, window, cx);
                                        });
                                    });
                            }
                            match &editing_cell {
                                Some((row, col, input)) if *row == display_row && *col == field => {
                                    cell_element = cell_element.child(input.clone());
                                }
                                _ => {
                                    if bool_glyph {
                                        let checked = display == "true";
                                        cell_element = cell_element.justify_center().child(
                                            div()
                                                .w(px(12.0))
                                                .h(px(12.0))
                                                .flex_none()
                                                .rounded(px(2.0))
                                                .border_1()
                                                .border_color(rgb(theme.button_border))
                                                .bg(rgb(theme.input_bg))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .when(checked, |box_| {
                                                    box_.child(
                                                        svg()
                                                            .path("icons/check.svg")
                                                            .w(px(9.0))
                                                            .h(px(9.0))
                                                            .flex_none()
                                                            .text_color(rgb(theme.primary)),
                                                    )
                                                }),
                                        );
                                    } else if matches!(align, GridColumnAlign::Right) {
                                        cell_element = cell_element
                                            .justify_end()
                                            .child(div().flex_none().child(display));
                                    } else {
                                        cell_element = cell_element.child(
                                            div()
                                                .w_full()
                                                .min_w(px(0.0))
                                                .overflow_hidden()
                                                .child(display),
                                        );
                                    }
                                }
                            }
                            value_cells.push(cell_element.into_any_element());
                        }
                        div()
                            .flex()
                            .flex_row()
                            .w_full()
                            .h(px(GRID_ROW_HEIGHT))
                            .bg(rgb(theme.editor_bg))
                            .child(name_cell)
                            .child(scrolling_column_group(value_cells, scroll, GRID_ROW_HEIGHT))
                    })
                    .collect::<Vec<_>>()
            },
        )
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::FitList)
        .track_scroll(&self.list_scroll)
        .flex_1()
        .min_h(px(0.0))
        .track_focus(&self.focus)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &MouseDownEvent, window, cx| {
                this.record_mouse_down(event, window, cx);
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|this, event: &MouseDownEvent, window, cx| {
                this.record_right_mouse_down(event, window, cx);
            }),
        );

        let table = div()
            .id("grid-record-hscroll")
            .flex_1()
            .min_h(px(0.0))
            .min_w(px(0.0))
            .overflow_hidden()
            .track_scroll(&self.hscroll)
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .h_full()
                    .w_full()
                    .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                        this.grid_mouse_move(event, cx);
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseUpEvent, window, cx| {
                            this.grid_select_end_drag(cx);
                            let click_count = event.click_count;
                            this.record_click_release(click_count, window, cx);
                            cx.notify();
                        }),
                    )
                    .child(header)
                    .child(list)
                    .child(self.render_date_picker(cx))
                    .child(self.render_enum_menu(cx)),
            );

        let mut root = div().relative().flex().flex_col().size_full();
        let (font, font_size) = self.grid_font(cx);
        root = root.text_size(px(font_size));
        if let Some(font) = font {
            root = root.font_family(font);
        }
        if self.state.show_toolbar {
            root = root.child(self.render_grid_toolbar(cx));
        }
        if self.state.show_toolbar && self.field_filter_open {
            root = root.child(self.render_field_filter_backdrop(cx));
            root = root.child(self.render_field_filter_popup(cx));
        }
        if self.show_sql_open {
            root = root.child(self.render_show_sql_backdrop(cx));
            root = root.child(self.render_show_sql_popup(cx));
        }
        if self.state.show_toolbar && self.page_size_menu_open {
            root = root.child(self.render_record_limit_backdrop(cx));
            root = root.child(self.render_record_limit_popup(cx));
        }
        let pane_bounds = self.grid_pane_bounds.clone();
        root = root.on_children_prepainted(move |bounds, _window, _cx| {
            let union = bounds.iter().copied().reduce(|a, b| a.union(&b));
            if let Some(union) = union {
                *pane_bounds.borrow_mut() = union;
            }
        });

        if self.selecting_cells {
            let select_weak = self.self_weak.clone();
            root = root.child(
                canvas(
                    |_bounds, _window, _cx| {},
                    move |_bounds, _hitbox, window, _cx| {
                        let move_weak = select_weak.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _window, cx| {
                            if phase != DispatchPhase::Capture {
                                return;
                            }
                            if event.pressed_button != Some(MouseButton::Left) {
                                let _ =
                                    move_weak.update(cx, |grid, cx| grid.grid_select_end_drag(cx));
                                return;
                            }
                            let position = event.position;
                            let _ = move_weak.update(cx, |grid, cx| {
                                grid.grid_select_pointer_moved(position, cx)
                            });
                        });
                        let up_weak = select_weak.clone();
                        window.on_mouse_event(move |_event: &MouseUpEvent, phase, _window, cx| {
                            if phase != DispatchPhase::Capture {
                                return;
                            }
                            let _ = up_weak.update(cx, |grid, cx| grid.grid_select_end_drag(cx));
                        });
                    },
                )
                .absolute()
                .inset_0(),
            );
        }
        if let Some(error) = self.state.error.clone() {
            root = root.child(
                div()
                    .id("grid-error")
                    .flex_none()
                    .px_3()
                    .py_1()
                    .bg(rgb(theme.danger))
                    .text_color(rgb(0xFFFFFF))
                    .text_size(px(12.0))
                    .child(error),
            );
        }
        let wheel_weak = cx.weak_entity();
        let wheel_focus = self.focus.clone();
        root = root.child(
            div()
                .relative()
                .flex()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .key_context(GRID_CONTEXT)
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    this.grid_key(event, window, cx);
                }))
                .on_action(cx.listener(|this, _: &GridRefresh, _window, cx| this.refresh(cx)))
                .on_action(cx.listener(|this, _: &GridInsertRow, window, cx| {
                    if this.cell_editor.is_none() && this.date_picker.is_none() {
                        this.add_insert_row(window, cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &GridInsertRowBefore, window, cx| {
                    if this.cell_editor.is_none() && this.date_picker.is_none() {
                        this.add_insert_row_before(window, cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &GridDuplicateRow, window, cx| {
                    this.duplicate_row(window, cx)
                }))
                .on_action(cx.listener(|this, _: &GridDuplicateRowBefore, window, cx| {
                    if this.cell_editor.is_none() && this.date_picker.is_none() {
                        this.duplicate_row_before(window, cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &GridDeleteRow, _window, cx| {
                    if this.cell_editor.is_none() && this.date_picker.is_none() {
                        this.stage_delete_rows(cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &GridCopyFromAbove, _window, cx| {
                    if this.cell_editor.is_none() && this.date_picker.is_none() {
                        this.copy_row_values(true, cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &GridCopyFromBelow, _window, cx| {
                    if this.cell_editor.is_none() && this.date_picker.is_none() {
                        this.copy_row_values(false, cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &GridCut, _window, cx| {
                    if this.cell_editor.is_none() && this.date_picker.is_none() {
                        this.cut_selection(cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &GridRejectChanges, _window, cx| {
                    if this.cell_editor.is_none() && this.date_picker.is_none() {
                        this.reject_changes(cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &GridSetDefault, _window, cx| {
                    if this.cell_editor.is_none() && this.date_picker.is_none() {
                        this.set_selection_default(cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &GridResetCell, _window, cx| {
                    if this.cell_editor.is_none() && this.date_picker.is_none() {
                        this.reset_selection_changes(cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &GridCopySpecial, _window, cx| {
                    if this.cell_editor.is_none() && this.date_picker.is_none() {
                        this.open_copy_special_dialog(cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &GridCopySpecialLast, _window, cx| {
                    if this.cell_editor.is_none() && this.date_picker.is_none() {
                        this.copy_special_with_last_settings(cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &GridPasteSpecial, _window, cx| {
                    if this.cell_editor.is_none() && this.date_picker.is_none() {
                        this.open_paste_special_dialog(cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &GridEditValue, window, cx| {
                    this.open_value_editor(window, cx)
                }))
                .on_action(cx.listener(|this, _: &GridCalcPanel, window, cx| {
                    this.toggle_calc_panel(window, cx)
                }))
                .on_action(cx.listener(|this, _: &GridRecordView, window, cx| {
                    this.toggle_record_view(window, cx)
                }))
                .on_action(cx.listener(|this, _: &GridGroupingPanel, window, cx| {
                    this.toggle_grouping_panel(window, cx)
                }))
                .on_action(cx.listener(|this, _: &GridPageUp, _window, cx| {
                    this.grid_jump(GridJump::PageUp, false, cx)
                }))
                .on_action(cx.listener(|this, _: &GridPageDown, _window, cx| {
                    this.grid_jump(GridJump::PageDown, false, cx)
                }))
                .on_action(cx.listener(|this, _: &GridSelectPageUp, _window, cx| {
                    this.grid_jump(GridJump::PageUp, true, cx)
                }))
                .on_action(cx.listener(|this, _: &GridSelectPageDown, _window, cx| {
                    this.grid_jump(GridJump::PageDown, true, cx)
                }))
                .on_action(cx.listener(|this, _: &GridRowStart, _window, cx| {
                    this.grid_jump(GridJump::RowStart, false, cx)
                }))
                .on_action(cx.listener(|this, _: &GridRowEnd, _window, cx| {
                    this.grid_jump(GridJump::RowEnd, false, cx)
                }))
                .on_action(cx.listener(|this, _: &GridFirstCell, _window, cx| {
                    this.grid_jump(GridJump::First, false, cx)
                }))
                .on_action(cx.listener(|this, _: &GridLastCell, _window, cx| {
                    this.grid_jump(GridJump::Last, false, cx)
                }))
                .on_action(cx.listener(|this, _: &GridNextCell, _window, cx| {
                    this.grid_jump(GridJump::Next, false, cx)
                }))
                .on_action(cx.listener(|this, _: &GridPrevCell, _window, cx| {
                    this.grid_jump(GridJump::Prev, false, cx)
                }))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_1()
                        .min_w(px(0.0))
                        .min_h(px(0.0))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w(px(0.0))
                                .min_h(px(0.0))
                                .child(table)
                                .child(self.render_grid_hscrollbar(cx)),
                        )
                        .child(self.render_grid_vscrollbar(cx)),
                )
                .child({
                    let weak = wheel_weak.clone();
                    let grid_focus = wheel_focus.clone();
                    let zoom_app = self.app.clone();
                    canvas(
                        |bounds, window, _cx| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                        move |_bounds, hitbox, window, _cx| {
                            let grid_focus = grid_focus.clone();
                            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                                if phase != DispatchPhase::Capture
                                    || !hitbox.should_handle_scroll(window)
                                {
                                    return;
                                }
                                if event.modifiers.control || event.modifiers.platform {
                                    let dy = match event.delta {
                                        ScrollDelta::Lines(delta) => delta.y,
                                        ScrollDelta::Pixels(delta) => f32::from(delta.y),
                                    };
                                    if dy != 0.0 {
                                        let app = zoom_app.clone();
                                        let consumed = app
                                            .update(cx, |app, cx| {
                                                app.zoom_grid_font(
                                                    if dy > 0.0 { 1.0 } else { -1.0 },
                                                    cx,
                                                )
                                            })
                                            .unwrap_or(false);
                                        if consumed {
                                            cx.stop_propagation();
                                        }
                                    }
                                    return;
                                }
                                let (dx, dy) = match event.delta {
                                    ScrollDelta::Lines(delta) => {
                                        (delta.x * GRID_ROW_HEIGHT, delta.y * GRID_ROW_HEIGHT)
                                    }
                                    ScrollDelta::Pixels(delta) => {
                                        (f32::from(delta.x), f32::from(delta.y))
                                    }
                                };
                                if dx == 0.0 && dy == 0.0 {
                                    return;
                                }
                                let consumed = weak
                                    .update(cx, |this, cx| {
                                        let horizontal = dx != 0.0;
                                        if horizontal {
                                            this.scroll_grid_columns(dx, cx);
                                        }
                                        let vertical = dy != 0.0 && this.scroll_grid_wheel(dy, cx);
                                        let consumed = horizontal || vertical;
                                        if consumed {
                                            cx.stop_propagation();
                                        }
                                        consumed
                                    })
                                    .unwrap_or(false);
                                if consumed {
                                    window.focus(&grid_focus, cx);
                                }
                            });
                        },
                    )
                    .absolute()
                    .inset_0()
                })
                .when(self.state.loading || self.busy.is_some(), |body| {
                    body.child(self.render_loading_overlay())
                }),
        );

        if let Some(panel) = self.render_value_editor(window, cx) {
            root = root.child(panel);
        }
        if let Some(panel) = self.render_calc_panel(cx) {
            root = root.child(panel);
        }
        if self.state.show_footer {
            root = root.child(self.render_grid_controls(cx));
        }

        root.on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
            this.grid_hscroll_drag(event, cx);
            this.grid_vscroll_drag(event, cx);
            this.field_filter_drag_move(event, cx);
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, _event: &MouseUpEvent, _window, cx| {
                let h = this.hscroll_grab.take().is_some();
                let v = this.vscroll_grab.take().is_some();
                if this.field_filter_drag.is_some() {
                    this.field_filter_drag = None;
                    cx.notify();
                }
                if h || v {
                    cx.notify();
                }
            }),
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_selection_maps_to_logical_rows_and_field_span() {
        let selection = CellSelection::single((1, 0), (3, 1));
        let ranges = logical_ranges_for(&[4, 7], &selection, 6, 10);
        assert_eq!(
            ranges,
            vec![
                CellRange {
                    anchor: (4, 1),
                    cursor: (4, 3)
                },
                CellRange {
                    anchor: (7, 1),
                    cursor: (7, 3)
                },
            ]
        );
    }

    #[test]
    fn record_selection_skips_out_of_range_cells() {
        let selection = CellSelection::single((0, 0), (9, 4));
        let ranges = logical_ranges_for(&[1, 12], &selection, 3, 10);
        assert_eq!(
            ranges,
            vec![CellRange {
                anchor: (1, 0),
                cursor: (1, 2)
            }]
        );
    }

    #[test]
    fn record_column_width_fills_single_and_clamps_many() {
        // One record stretches over the pane.
        assert_eq!(record_col_width_for(800.0, 160.0, 1), 640.0);
        // Two records share it evenly.
        assert_eq!(record_col_width_for(800.0, 160.0, 2), 320.0);
        // Many records stop shrinking at 180 and scroll instead.
        assert_eq!(record_col_width_for(800.0, 160.0, 10), 180.0);
        // A tiny pane keeps the minimum column width.
        assert_eq!(record_col_width_for(100.0, 160.0, 1), 240.0);
    }
}
