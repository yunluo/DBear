//! DBeaver's in-grid Find/Replace overlay (Ctrl+F).
//!
//! Mirrors DBeaver 26.0.2's `FindReplaceOverlay` / `ResultsetFindReplaceOverlay` /
//! `SpreadsheetFindReplaceTarget`: incremental row-major search over the displayed cells with
//! every matching cell highlighted while the overlay is open (DBeaver's `backgroundMatched`),
//! match-case / whole-word / regex / search-in-selection options, and replace / replace-all
//! staged as normal grid edits (undoable, saved with 保存).

use super::grid::{filtered_row_origin, identity_display_row};
use super::*;
use regex::{NoExpand, Regex, RegexBuilder};
use std::fmt::Write as _;

/// DBeaver's interactive Find All filter waits this long after the last search-field edit before
/// applying the quick filter (`ResultsetFindReplaceOverlay.filterSchedulingTimeoutMilliseconds`).
const QUICK_FILTER_DELAY_MS: u64 = 250;

/// The compiled search pattern and the options it was built from. Cached on the view so a
/// repaint reuses the regex instead of recompiling it per cell/frame.
pub(super) struct FindPatternCache {
    key: (String, bool, bool, bool),
    regex: Option<Regex>,
    invalid: bool,
}

/// DBeaver's `SearchQuickFilterInfo` + `ResultSetModel.filteredRows`: the active Find All
/// ("Show matching only") quick filter. The matching page rows are kept in page order; pending
/// inserts always follow them, like DBeaver's added rows.
pub(super) struct QuickFilter {
    /// Page data-row indices (ascending) whose values match the compiled pattern.
    pub(super) data_rows: Vec<usize>,
}

#[derive(Clone, Copy)]
enum FindToggle {
    CaseSensitive,
    WholeWord,
    Regex,
    InSelection,
}

fn grid_find_key(
    weak: &WeakEntity<GridView>,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<TextInput>,
    replace_field: bool,
) -> bool {
    let keystroke = &event.keystroke;
    let key = keystroke.key.as_str();
    let ctrl = keystroke.modifiers.control || keystroke.modifiers.platform;
    let shift = keystroke.modifiers.shift;
    if keystroke.modifiers.alt {
        return false;
    }
    if key == "escape" || (ctrl && !shift && key.eq_ignore_ascii_case("f")) {
        let _ = weak.update(cx, |grid, cx| grid.close_find(window, cx));
        return true;
    }
    if ctrl && shift {
        let toggle = match key.to_ascii_lowercase().as_str() {
            "c" => Some(FindToggle::CaseSensitive),
            "d" => Some(FindToggle::WholeWord),
            "p" => Some(FindToggle::Regex),
            "i" => Some(FindToggle::InSelection),
            _ => None,
        };
        if let Some(toggle) = toggle {
            let _ = weak.update(cx, |grid, cx| grid.find_toggle(toggle, cx));
            return true;
        }
    }
    if ctrl && !shift && key.eq_ignore_ascii_case("r") {
        let _ = weak.update(cx, |grid, cx| grid.toggle_find_replace(cx));
        return true;
    }
    if key == "enter" {
        if replace_field {
            if ctrl && !shift {
                let _ = weak.update(cx, |grid, cx| grid.find_replace_all(cx));
            } else {
                let _ = weak.update(cx, |grid, cx| grid.find_replace_current(window, cx));
            }
        } else if ctrl && !shift {
            // DBeaver binds Ctrl+Enter to the Find All checkbox: toggle "Show matching only".
            let _ = weak.update(cx, |grid, cx| grid.find_all_toggle(cx));
        } else if !ctrl {
            let forward = !shift;
            let _ = weak.update(cx, |grid, cx| grid.find_step(forward, false, cx));
        }
        return true;
    }
    false
}

pub(super) fn make_find_input(
    theme: Theme,
    weak: WeakEntity<GridView>,
    cx: &mut Context<'_, GridView>,
) -> Entity<TextInput> {
    let options = TextInputOptions {
        placeholder: t!("grid.find.placeholder").to_string().into(),
        icon: Some("icons/search.svg"),
        clearable: true,
        text_size: Some(12.0),
        size: Some(gpui_kit::component::Size::XSmall),
        ..Default::default()
    };
    let change = weak.clone();
    let cancel = weak.clone();
    let keys = weak;
    cx.new(move |cx| {
        TextInput::new(theme, "", options, cx)
            .on_change(Rc::new(move |text, _window, cx| {
                let text = text.to_string();
                let _ = change.update(cx, |grid, cx| grid.find_query_changed(text, cx));
            }))
            .on_cancel(Rc::new(move |window, cx| {
                let _ = cancel.update(cx, |grid, cx| grid.close_find(window, cx));
            }))
            .on_key(Rc::new(
                move |event: &KeyDownEvent,
                      window: &mut Window,
                      cx: &mut Context<'_, TextInput>| {
                    grid_find_key(&keys, event, window, cx, false)
                },
            ))
    })
}

pub(super) fn make_find_replace_input(
    theme: Theme,
    weak: WeakEntity<GridView>,
    cx: &mut Context<'_, GridView>,
) -> Entity<TextInput> {
    let options = TextInputOptions {
        placeholder: t!("grid.find.replace_placeholder").to_string().into(),
        clearable: true,
        text_size: Some(12.0),
        size: Some(gpui_kit::component::Size::XSmall),
        ..Default::default()
    };
    let change = weak.clone();
    let cancel = weak.clone();
    let keys = weak;
    cx.new(move |cx| {
        TextInput::new(theme, "", options, cx)
            .on_change(Rc::new(move |text, _window, cx| {
                let text = text.to_string();
                let _ = change.update(cx, |grid, cx| {
                    grid.find_replace_text = text;
                    cx.notify();
                });
            }))
            .on_cancel(Rc::new(move |window, cx| {
                let _ = cancel.update(cx, |grid, cx| grid.close_find(window, cx));
            }))
            .on_key(Rc::new(
                move |event: &KeyDownEvent,
                      window: &mut Window,
                      cx: &mut Context<'_, TextInput>| {
                    grid_find_key(&keys, event, window, cx, true)
                },
            ))
    })
}

impl GridView {
    /// Open/close the in-grid Find/Replace overlay (Ctrl+F). Opening seeds the search bar the way
    /// DBeaver's `updateFromTargetSelection` does: a single-cell selection without a line break
    /// becomes the query; a multi-line cell turns on 在选区内查找.
    pub(super) fn open_find(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.find_open {
            self.close_find(window, cx);
            return;
        }
        if self.record_view.is_some() || self.state.key_status.is_some() {
            return;
        }
        if self.cell_editor.is_some() {
            self.finish_cell_editor(cx);
        }
        // A quick filter only lives while the overlay is open; normalize any leftover state
        // before recording the selection to restore on close.
        self.drop_quick_filter();
        self.find_all_active = false;
        self.find_quick_job = self.find_quick_job.wrapping_add(1);
        self.find_open = true;
        self.find_original_selection = self.state.selection.clone();
        self.find_origin = self
            .state
            .selection
            .as_ref()
            .map(CellSelection::active_cursor)
            .or(Some((0, 0)));
        self.find_scoped = if self.find_in_selection {
            self.selection_row_scope()
        } else {
            None
        };
        if let Some((row, col)) = self
            .state
            .selection
            .as_ref()
            .map(CellSelection::active_cursor)
            && let Some(text) = self.find_cell_text(row, col)
        {
            if text.contains('\n') {
                self.find_in_selection = true;
                self.find_scoped = self.selection_row_scope();
            } else if !text.is_empty() {
                let text = text.into_owned();
                self.find_query = text.clone();
                self.find_input.update(cx, |input, cx| {
                    input.set_text(text, cx);
                    input.select_all(cx);
                });
            }
        }
        self.rebuild_find_pattern();
        self.find_focus_pending = true;
        cx.notify();
    }

    pub(super) fn close_find(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if !self.find_open {
            return;
        }
        let restore = self.find_original_selection.take();
        // DBeaver's onClose clears the quick filter when Find All was applied, and unchecks the
        // overlay toggle when the interactive filter is enabled.
        self.drop_quick_filter();
        self.find_open = false;
        self.find_all_active = false;
        self.find_quick_job = self.find_quick_job.wrapping_add(1);
        self.find_scoped = None;
        self.find_origin = None;
        self.find_pattern.borrow_mut().take();
        if restore.is_some() {
            self.state.selection = restore;
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Drop the find session without restoring the selection (a page reload invalidated the
    /// display rows the saved selection pointed at).
    pub(super) fn reset_find_state(&mut self) {
        self.drop_quick_filter();
        self.find_open = false;
        self.find_all_active = false;
        self.find_quick_job = self.find_quick_job.wrapping_add(1);
        self.find_scoped = None;
        self.find_origin = None;
        self.find_original_selection = None;
        self.find_pattern.borrow_mut().take();
    }

    /// Whether Find All re-applies the quick filter while typing (DBeaver's
    /// `isInteractiveFilterEnabled`, persisted from the Find All button's right-click menu).
    fn find_all_interactive_pref(&self, cx: &Context<'_, Self>) -> bool {
        self.app
            .upgrade()
            .map_or(true, |app| app.read(cx).find_all_interactive())
    }

    /// DBeaver's Find All checkbox (toolbar button / Ctrl+Enter in the search field):
    /// `ResultsetFindReplaceOverlay.performSelectAll`. With the interactive filter on, clicking
    /// toggles the filter on/off and typing re-applies it after a short debounce; with it off the
    /// filter is applied once from the current query and the checkbox does not stay checked.
    pub(super) fn find_all_toggle(&mut self, cx: &mut Context<'_, Self>) {
        if !self.find_open || self.record_view.is_some() {
            return;
        }
        if self.find_all_interactive_pref(cx) {
            self.find_all_active = !self.find_all_active;
            if self.find_all_active {
                self.schedule_quick_filter(cx);
            } else {
                self.clear_quick_filter(cx);
            }
        } else {
            self.find_all_active = false;
            self.apply_quick_filter_now(cx);
        }
        cx.notify();
    }

    /// Schedule the debounced interactive quick filter (`ResultsetFindReplaceOverlay.scheduleFilter`).
    fn schedule_quick_filter(&mut self, cx: &mut Context<'_, Self>) {
        self.find_quick_job = self.find_quick_job.wrapping_add(1);
        let job = self.find_quick_job;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(QUICK_FILTER_DELAY_MS))
                .await;
            let _ = this.update(cx, |grid, cx| {
                if grid.find_quick_job != job || !grid.find_open {
                    return;
                }
                if !grid.find_all_interactive_pref(cx) || !grid.find_all_active {
                    return;
                }
                if grid.apply_quick_filter_now(cx) {
                    grid.find_incremental_refresh(cx);
                }
            });
        })
        .detach();
    }

    /// Apply the current search text and options as the quick filter (DBeaver's
    /// `applyQuickFilter`). Empty text removes the filter; an invalid regex leaves the previous
    /// filter untouched, matching DBeaver's interactive job cancelling on `PatternSyntaxException`.
    /// Returns whether the filter was applied or cleared.
    fn apply_quick_filter_now(&mut self, cx: &mut Context<'_, Self>) -> bool {
        if self.find_query.is_empty() {
            self.clear_quick_filter(cx);
            return true;
        }
        let Ok(regex) = build_quick_filter_regex(
            &self.find_query,
            self.find_case_sensitive,
            self.find_regex,
            self.find_whole_word && !self.find_regex,
        ) else {
            cx.notify();
            return false;
        };
        // A quick-filter change renumbers display rows; drop complex expansion so row indices
        // and selection remapping stay on the base page rows.
        self.complex_expanded.clear();
        self.complex_cache.borrow_mut().clear();
        let data_rows = self.state.rows.len();
        let cols = self.state.visible_columns;
        let sources: Vec<usize> = (0..cols).map(|col| self.state.source_col(col)).collect();
        let mut matching = Vec::new();
        let mut scratch = String::new();
        for (data, values) in self.state.rows.iter().enumerate() {
            let mut matched = row_matches_quick_filter(
                &self.state.edits,
                data,
                values,
                &sources,
                &regex,
                &mut scratch,
            );
            if !matched && !self.virtual_structure.columns.is_empty() {
                let scratch_text = &mut scratch;
                for vindex in 0..self.virtual_structure.columns.len() {
                    let value = self.evaluate_virtual_on_data_row(data, vindex);
                    if matches!(value, CellValue::Null) {
                        continue;
                    }
                    scratch_text.clear();
                    scratch_text.push_str(&value.as_display());
                    if !scratch_text.is_empty() && regex.is_match(scratch_text) {
                        matched = true;
                        break;
                    }
                }
            }
            if matched {
                matching.push(data);
            }
        }
        // A virtual-column value filter may already be narrowing the page: the new quick filter
        // composes with it rather than replacing it.
        let virtual_rows = self
            .virtual_filter
            .clone()
            .map(|filter| self.virtual_filter_matching_rows(&filter));
        let combined: Vec<usize> = match virtual_rows {
            Some(rows) => {
                let passing: std::collections::BTreeSet<usize> = rows.into_iter().collect();
                matching
                    .iter()
                    .copied()
                    .filter(|row| passing.contains(row))
                    .collect()
            }
            None => matching.clone(),
        };
        let new_count = combined.len() + self.inserts.len();
        let old = self.filtered_data_rows.clone();
        let old_rows = old.as_deref().map(Vec::as_slice);
        let inserts = &self.inserts;
        self.state.selection = remap_selection_rows(
            self.state.selection.as_ref(),
            old_rows,
            Some(&combined),
            inserts,
            data_rows,
            new_count,
        );
        if let Some((first, last)) = self.find_scoped {
            self.find_scoped = Some(remap_row_span(
                old_rows,
                Some(&combined),
                inserts,
                data_rows,
                new_count,
                first,
                last,
            ));
        }
        if let Some((row, col)) = self.find_origin {
            self.find_origin = map_filter_row(
                row,
                old_rows,
                Some(&combined),
                inserts,
                data_rows,
                new_count,
            )
            .map(|row| (row, col.min(cols.saturating_sub(1))));
        }
        self.find_quick_filter = Some(Arc::new(QuickFilter {
            data_rows: matching,
        }));
        self.filtered_data_rows = Some(Arc::new(combined));
        cx.notify();
        true
    }

    /// Clear the active quick filter (unchecking Find All, emptying the query, or closing the
    /// overlay) and remap the selection back to the unfiltered rows.
    fn clear_quick_filter(&mut self, cx: &mut Context<'_, Self>) {
        if self.find_quick_filter.is_none() {
            return;
        }
        self.drop_quick_filter();
        cx.notify();
    }

    /// Remove the quick filter without notifying, mapping the selection, find scope and find
    /// origin back to the unfiltered display by row identity.
    fn drop_quick_filter(&mut self) {
        if self.find_quick_filter.take().is_none() {
            return;
        }
        self.complex_expanded.clear();
        self.complex_cache.borrow_mut().clear();
        let virtual_rows = self
            .virtual_filter
            .clone()
            .map(|filter| self.virtual_filter_matching_rows(&filter));
        let new_count = virtual_rows
            .as_ref()
            .map_or(self.base_display_row_count(), |rows| {
                rows.len() + self.inserts.len()
            });
        let inserts = &self.inserts;
        let data_rows = self.state.rows.len();
        let cols = self.state.visible_columns;
        let old = self.filtered_data_rows.clone();
        let old_rows = old.as_deref().map(Vec::as_slice);
        let new_rows = virtual_rows.as_deref();
        self.state.selection = remap_selection_rows(
            self.state.selection.as_ref(),
            old_rows,
            new_rows,
            inserts,
            data_rows,
            new_count,
        );
        if let Some((first, last)) = self.find_scoped {
            self.find_scoped = Some(remap_row_span(
                old_rows, new_rows, inserts, data_rows, new_count, first, last,
            ));
        }
        if let Some((row, col)) = self.find_origin {
            self.find_origin =
                map_filter_row(row, old_rows, new_rows, inserts, data_rows, new_count)
                    .map(|row| (row, col.min(cols.saturating_sub(1))));
        }
        self.filtered_data_rows = virtual_rows.map(Arc::new);
    }

    /// Right-click on the Find All button: open the interactive-filter configuration menu
    /// (DBeaver's context menu on the "Show matching only" checkbox).
    pub(super) fn open_find_all_config_menu(
        &mut self,
        position: Point<Pixels>,
        cx: &mut Context<'_, Self>,
    ) {
        let grid_id = self.state.id;
        if let Some(app) = self.app.upgrade() {
            app.update(cx, |app, cx| {
                app.context_menu = Some(ContextMenu {
                    target: ContextTarget::FindAllConfig { grid_id },
                    position,
                });
                cx.notify();
            });
        }
    }

    fn selection_row_scope(&self) -> Option<(usize, usize)> {
        let selection = self.state.selection.as_ref()?;
        Some(selection.rows())
    }

    pub(super) fn rebuild_find_pattern(&mut self) {
        let key = (
            self.find_query.clone(),
            self.find_case_sensitive,
            self.find_whole_word,
            self.find_regex,
        );
        if self
            .find_pattern
            .borrow()
            .as_ref()
            .is_some_and(|cached| cached.key == key)
        {
            return;
        }
        let (regex, invalid) = build_find_regex(
            &key.0,
            self.find_case_sensitive,
            self.find_whole_word,
            self.find_regex,
        );
        *self.find_pattern.borrow_mut() = Some(FindPatternCache {
            key,
            regex,
            invalid,
        });
    }

    pub(super) fn current_find_regex(&self) -> Option<Regex> {
        self.find_pattern
            .borrow()
            .as_ref()
            .and_then(|cached| cached.regex.clone())
    }

    fn find_pattern_invalid(&self) -> bool {
        self.find_pattern
            .borrow()
            .as_ref()
            .is_some_and(|cached| cached.invalid)
    }

    fn find_scope_bounds(&self, rows: usize) -> (usize, usize) {
        if let Some((first, last)) = self.find_scoped {
            let first = first.min(rows.saturating_sub(1));
            let last = last.min(rows.saturating_sub(1));
            if first <= last {
                return (first, last);
            }
        }
        (0, rows.saturating_sub(1))
    }

    /// The effective text of a displayed cell for matching and replacement: staged edits and
    /// pending inserts participate, SQL NULL reads as the empty string (DBeaver's
    /// `CommonUtils.toString(null)` / added-row values). Borrows the stored text when it can, so
    /// a search over a large grid does not allocate a string for every cell it examines.
    pub(super) fn find_cell_text(
        &self,
        row: usize,
        col: usize,
    ) -> Option<std::borrow::Cow<'_, str>> {
        match self.row_at(row)? {
            GridRow::Data(data) => {
                if let Some(staged) = self.state.edits.get(&(data, col)) {
                    return Some(std::borrow::Cow::Borrowed(staged.as_deref().unwrap_or("")));
                }
                let source = self.state.source_col(col);
                let cell = self
                    .state
                    .rows
                    .get(data)
                    .and_then(|values| values.get(source));
                Some(match cell {
                    None | Some(CellValue::Null) => std::borrow::Cow::Borrowed(""),
                    Some(CellValue::Text(text)) => std::borrow::Cow::Borrowed(text.as_str()),
                    Some(other) => std::borrow::Cow::Owned(other.as_display()),
                })
            }
            GridRow::Insert(index) => {
                let insert = self.inserts.get(index)?;
                Some(std::borrow::Cow::Borrowed(
                    insert
                        .values
                        .get(&col)
                        .and_then(|value| value.as_deref())
                        .unwrap_or(""),
                ))
            }
            GridRow::ComplexChild { .. } => None,
        }
    }

    /// Search row-major from `start` (which direction and whether `start` itself is a candidate)
    /// within the active scope, wrapping at the boundary once. Returns the matching cell.
    fn find_search_from(
        &self,
        start: (usize, usize),
        forward: bool,
        include_start: bool,
        regex: &Regex,
    ) -> Option<(usize, usize)> {
        let rows = self.display_row_count();
        let cols = self.state.visible_columns;
        if rows == 0 || cols == 0 {
            return None;
        }
        let (first, last) = self.find_scope_bounds(rows);
        if first > last {
            return None;
        }
        let total = (last - first + 1) * cols;
        let in_scope_start = start.0 >= first && start.0 <= last && start.1 < cols;
        let (mut row, mut col) = if in_scope_start {
            (start.0, start.1)
        } else if forward {
            (first, 0)
        } else {
            (last, cols - 1)
        };
        let advance = |row: &mut usize, col: &mut usize| {
            if forward {
                *col += 1;
                if *col >= cols {
                    *col = 0;
                    *row = if *row >= last { first } else { *row + 1 };
                }
            } else if *col == 0 {
                *col = cols - 1;
                *row = if *row <= first { last } else { *row - 1 };
            } else {
                *col -= 1;
            }
        };
        if in_scope_start && !include_start {
            advance(&mut row, &mut col);
        }
        for _ in 0..total {
            if let Some(text) = self.find_cell_text(row, col)
                && regex.is_match(&text)
            {
                return Some((row, col));
            }
            advance(&mut row, &mut col);
        }
        None
    }

    pub(super) fn find_query_changed(&mut self, text: String, cx: &mut Context<'_, Self>) {
        self.find_query = text;
        self.rebuild_find_pattern();
        if self.find_open {
            if self.find_all_active && self.find_all_interactive_pref(cx) {
                // DBeaver's ResultsetFindReplaceOverlay.onSearchFieldModified: with Find All on,
                // typing only schedules the debounced quick filter (which then also updates the
                // incremental search).
                self.schedule_quick_filter(cx);
            } else if !self.find_query.is_empty() {
                self.find_incremental_refresh(cx);
            }
        }
        cx.notify();
    }

    fn find_incremental_refresh(&mut self, cx: &mut Context<'_, Self>) {
        if !self.find_open || self.find_query.is_empty() {
            return;
        }
        let Some(regex) = self.current_find_regex() else {
            return;
        };
        let start = self.find_origin.or_else(|| {
            self.state
                .selection
                .as_ref()
                .map(CellSelection::active_cursor)
        });
        if let Some(start) = start
            && let Some(cell) = self.find_search_from(start, true, true, &regex)
        {
            self.grid_select_cell(cell, None, cx);
        }
    }

    fn find_toggle(&mut self, toggle: FindToggle, cx: &mut Context<'_, Self>) {
        match toggle {
            FindToggle::CaseSensitive => self.find_case_sensitive = !self.find_case_sensitive,
            FindToggle::WholeWord => {
                if !self.find_regex {
                    self.find_whole_word = !self.find_whole_word;
                }
            }
            FindToggle::Regex => self.find_regex = !self.find_regex,
            FindToggle::InSelection => {
                self.find_in_selection = !self.find_in_selection;
                self.find_scoped = if self.find_in_selection {
                    self.selection_row_scope()
                } else {
                    None
                };
            }
        }
        self.rebuild_find_pattern();
        self.find_incremental_refresh(cx);
        cx.notify();
    }

    pub(super) fn toggle_find_replace(&mut self, cx: &mut Context<'_, Self>) {
        if !self.state.editable || self.record_view.is_some() {
            return;
        }
        self.find_replace_open = !self.find_replace_open;
        cx.notify();
    }

    /// Find the next/previous match (Enter / Shift+Enter / the arrow buttons). A user-driven
    /// step always advances past the current cell, like DBeaver's non-incremental search.
    pub(super) fn find_step(
        &mut self,
        forward: bool,
        from_origin: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if self.record_view.is_some() {
            return;
        }
        self.rebuild_find_pattern();
        let Some(regex) = self.current_find_regex() else {
            cx.notify();
            return;
        };
        let start = if from_origin {
            self.find_origin
        } else {
            self.state
                .selection
                .as_ref()
                .map(CellSelection::active_cursor)
        };
        let (start, include) = match start {
            Some(start) => (start, from_origin),
            None => {
                let rows = self.display_row_count();
                let cols = self.state.visible_columns;
                if rows == 0 || cols == 0 {
                    return;
                }
                let (first, last) = self.find_scope_bounds(rows);
                (
                    if forward {
                        (first, 0)
                    } else {
                        (last, cols - 1)
                    },
                    true,
                )
            }
        };
        if let Some(cell) = self.find_search_from(start, forward, include, &regex) {
            self.grid_select_cell(cell, None, cx);
        }
        cx.notify();
    }

    /// Stage `new_text` into one cell, following the normal edit rules (generated columns and
    /// read-only grids are left alone; data rows go through the undoable edit map; pending
    /// inserts are updated in place).
    fn find_stage_cell_text(
        &mut self,
        row: usize,
        col: usize,
        new_text: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.state.editable || col >= self.state.visible_columns {
            return;
        }
        let Some(column) = self.state.columns.get(col) else {
            return;
        };
        if column.generated || self.state.key_status.is_some() {
            return;
        }
        let Some(origin) = self.row_at(row) else {
            return;
        };
        match origin {
            GridRow::Data(data) => {
                if self.state.deletes.contains(&data) {
                    return;
                }
                let previous = self.state.edits.get(&(data, col)).cloned();
                let original = match &previous {
                    Some(value) => value.clone(),
                    None => match self
                        .state
                        .rows
                        .get(data)
                        .and_then(|values| values.get(self.state.source_col(col)))
                    {
                        Some(CellValue::Null) | None => None,
                        Some(cell) => Some(cell.as_edit_string()),
                    },
                };
                let desired = if new_text.is_empty() && original.is_none() {
                    None
                } else {
                    Some(new_text.to_string())
                };
                if original == desired {
                    return;
                }
                self.state.redo.clear();
                self.state.undo.push(vec![((data, col), previous)]);
                if self.state.undo.len() > 256 {
                    self.state.undo.remove(0);
                }
                self.state.edits.insert((data, col), desired);
                cx.notify();
            }
            GridRow::Insert(index) => {
                if let Some(insert) = self.inserts.get_mut(index) {
                    let desired = if new_text.is_empty() {
                        None
                    } else {
                        Some(new_text.to_string())
                    };
                    insert.values.insert(col, desired);
                    cx.notify();
                }
            }
            GridRow::ComplexChild { .. } => {}
        }
    }

    /// Replace button / Enter in the replace field: replace every match in the current cell (like
    /// DBeaver's `replaceSelection`, which applies `Matcher.replaceAll` to the cell's value) and
    /// move to the next match. When the current cell does not match, it just moves on.
    pub(super) fn find_replace_current(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.record_view.is_some() || !self.state.editable {
            return;
        }
        self.rebuild_find_pattern();
        let Some(regex) = self.current_find_regex() else {
            return;
        };
        if let Some((row, col)) = self
            .state
            .selection
            .as_ref()
            .map(CellSelection::active_cursor)
            && let Some(old) = self.find_cell_text(row, col)
            && regex.is_match(&old)
        {
            let new_text = regex_replace(
                &regex,
                &old,
                &self.find_replace_text.clone(),
                self.find_regex,
            );
            if new_text.as_str() != old.as_ref() {
                self.find_stage_cell_text(row, col, &new_text, cx);
            }
            self.find_step(true, false, cx);
        } else {
            self.find_step(true, false, cx);
        }
    }

    /// Replace All (button / Ctrl+Enter in the replace field): apply the replacement to every
    /// matching cell in the active scope as one undo step.
    pub(super) fn find_replace_all(&mut self, cx: &mut Context<'_, Self>) {
        if self.record_view.is_some() || !self.state.editable {
            return;
        }
        self.rebuild_find_pattern();
        let Some(regex) = self.current_find_regex() else {
            return;
        };
        let rows = self.display_row_count();
        let cols = self.state.visible_columns;
        if rows == 0 || cols == 0 {
            return;
        }
        let (first, last) = self.find_scope_bounds(rows);
        let replacement = self.find_replace_text.clone();
        let is_regex = self.find_regex;
        let mut action: EditAction = Vec::new();
        let mut changed = false;
        for row in first..=last {
            for col in 0..cols {
                let Some(column) = self.state.columns.get(col) else {
                    continue;
                };
                if column.generated || self.state.key_status.is_some() {
                    continue;
                }
                let Some(old) = self.find_cell_text(row, col) else {
                    continue;
                };
                if !regex.is_match(&old) {
                    continue;
                }
                let new_text = regex_replace(&regex, &old, &replacement, is_regex);
                if new_text.as_str() == old.as_ref() {
                    continue;
                }
                match self.row_at(row) {
                    Some(GridRow::Data(data)) => {
                        if self.state.deletes.contains(&data) {
                            continue;
                        }
                        let previous = self.state.edits.get(&(data, col)).cloned();
                        let original = match &previous {
                            Some(value) => value.clone(),
                            None => match self
                                .state
                                .rows
                                .get(data)
                                .and_then(|values| values.get(self.state.source_col(col)))
                            {
                                Some(CellValue::Null) | None => None,
                                Some(cell) => Some(cell.as_edit_string()),
                            },
                        };
                        let desired = if new_text.is_empty() && original.is_none() {
                            None
                        } else {
                            Some(new_text)
                        };
                        if original == desired {
                            continue;
                        }
                        action.push(((data, col), previous));
                        self.state.edits.insert((data, col), desired);
                        changed = true;
                    }
                    Some(GridRow::Insert(index)) => {
                        if let Some(insert) = self.inserts.get_mut(index) {
                            let desired = if new_text.is_empty() {
                                None
                            } else {
                                Some(new_text)
                            };
                            if insert.values.get(&col) != Some(&desired) {
                                insert.values.insert(col, desired);
                                changed = true;
                            }
                        }
                    }
                    Some(GridRow::ComplexChild { .. }) | None => {}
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
        if changed {
            cx.notify();
        }
    }

    /// The floating Find/Replace bar, anchored under the column header at the grid's top-right
    /// corner like DBeaver's overlay.
    pub(super) fn render_find_overlay(
        &self,
        header_height: f32,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let weak = self.self_weak.clone();
        let id = self.state.id;
        let editable = self.state.editable;
        let invalid = self.find_pattern_invalid();

        let mut search_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.0))
            .px(px(6.0))
            .py(px(4.0));
        {
            let weak = weak.clone();
            let icon = if self.find_replace_open {
                "icons/find/close_replace.svg"
            } else {
                "icons/find/open_replace.svg"
            };
            let active = self.find_replace_open.then_some(true);
            search_row = search_row.child(find_icon_button(
                theme,
                ui::grid_element_id(b"gftg", id, 0, 0),
                icon,
                active,
                editable,
                SharedString::from(t!("grid.find.toggle_replace").to_string()),
                move |_event, _window, cx| {
                    let _ = weak.update(cx, |grid, cx| grid.toggle_find_replace(cx));
                },
            ));
        }
        search_row = search_row.child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .h(px(20.0))
                .child(self.find_input.clone()),
        );
        if invalid {
            search_row = search_row.child(
                div()
                    .id(ui::grid_element_id(b"gfer", id, 0, 0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(14.0))
                    .h(px(20.0))
                    .flex_none()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(theme.danger))
                    .tooltip(ui::text_tooltip(SharedString::from(
                        t!("grid.find.invalid_regex").to_string(),
                    )))
                    .child("!"),
            );
        }
        let option_specs: &[(&[u8; 4], &'static str, bool, bool, &'static str, FindToggle)] = &[
            (
                b"gfcs",
                "icons/find/match_case.svg",
                self.find_case_sensitive,
                false,
                "grid.find.case_sensitive",
                FindToggle::CaseSensitive,
            ),
            (
                b"gfrx",
                "icons/find/march_regex.svg",
                self.find_regex,
                false,
                "grid.find.regex",
                FindToggle::Regex,
            ),
            (
                b"gfww",
                "icons/find/match_word.svg",
                self.find_whole_word && !self.find_regex,
                self.find_regex,
                "grid.find.whole_word",
                FindToggle::WholeWord,
            ),
            (
                b"gfis",
                "icons/find/match_in_selection.svg",
                self.find_in_selection,
                false,
                "grid.find.in_selection",
                FindToggle::InSelection,
            ),
        ];
        for &(tag, icon, active, disabled, label_key, toggle) in option_specs {
            let weak = weak.clone();
            search_row = search_row.child(find_icon_button(
                theme,
                ui::grid_element_id(tag, id, 0, 0),
                icon,
                Some(active),
                !disabled,
                SharedString::from(t!(label_key).to_string()),
                move |_event, _window, cx| {
                    let _ = weak.update(cx, |grid, cx| grid.find_toggle(toggle, cx));
                },
            ));
        }
        search_row = search_row.child(find_vertical_separator(theme));
        {
            let weak = weak.clone();
            search_row = search_row.child(find_icon_button(
                theme,
                ui::grid_element_id(b"gfpr", id, 0, 0),
                "icons/find/find_prev.svg",
                None,
                true,
                SharedString::from(t!("grid.find.prev").to_string()),
                move |_event, _window, cx| {
                    let _ = weak.update(cx, |grid, cx| grid.find_step(false, false, cx));
                },
            ));
        }
        {
            let weak = weak.clone();
            search_row = search_row.child(find_icon_button(
                theme,
                ui::grid_element_id(b"gfnx", id, 0, 0),
                "icons/find/find_next.svg",
                None,
                true,
                SharedString::from(t!("grid.find.next").to_string()),
                move |_event, _window, cx| {
                    let _ = weak.update(cx, |grid, cx| grid.find_step(true, false, cx));
                },
            ));
        }
        {
            // DBeaver's Find All checkbox ("Show matching only", Ctrl+Enter): a filter icon that
            // toggles the quick filter; right-clicking opens the interactive-filter menu.
            let weak = weak.clone();
            let find_all = find_icon_button(
                theme,
                ui::grid_element_id(b"gfal", id, 0, 0),
                "icons/find/filter.svg",
                Some(self.find_all_active),
                true,
                SharedString::from(t!("grid.find.show_matching").to_string()),
                move |_event, _window, cx| {
                    let _ = weak.update(cx, |grid, cx| grid.find_all_toggle(cx));
                },
            );
            search_row = search_row.child(
                div()
                    .id(ui::grid_element_id(b"gflw", id, 0, 0))
                    .flex_none()
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                            cx.stop_propagation();
                            this.open_find_all_config_menu(event.position, cx);
                        }),
                    )
                    .child(find_all),
            );
        }
        {
            let weak = weak.clone();
            search_row = search_row.child(find_icon_button(
                theme,
                ui::grid_element_id(b"gfcl", id, 0, 0),
                "icons/find/close.svg",
                None,
                true,
                SharedString::from(t!("grid.find.close").to_string()),
                move |_event, window, cx| {
                    let _ = weak.update(cx, |grid, cx| grid.close_find(window, cx));
                },
            ));
        }

        let mut panel = ui::popup_panel(theme)
            .top(px(header_height))
            .right(px(if self.grid_scroll_max() > 0.0 {
                GRID_SCROLLBAR_THICKNESS
            } else {
                0.0
            }))
            .w(px(460.0))
            .rounded(px(3.0))
            .child(search_row);
        if self.find_replace_open && editable {
            let mut replace_row = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(2.0))
                .pl(px(28.0))
                .pr(px(6.0))
                .pb(px(4.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .h(px(20.0))
                        .child(self.find_replace_input.clone()),
                );
            {
                let weak = weak.clone();
                replace_row = replace_row.child(find_icon_button(
                    theme,
                    ui::grid_element_id(b"gfrc", id, 0, 0),
                    "icons/find/replace.svg",
                    None,
                    true,
                    SharedString::from(t!("grid.find.replace").to_string()),
                    move |_event, window, cx| {
                        let _ = weak.update(cx, |grid, cx| grid.find_replace_current(window, cx));
                    },
                ));
            }
            {
                let weak = weak.clone();
                replace_row = replace_row.child(find_icon_button(
                    theme,
                    ui::grid_element_id(b"gfra", id, 0, 0),
                    "icons/find/replace_all.svg",
                    None,
                    true,
                    SharedString::from(t!("grid.find.replace_all").to_string()),
                    move |_event, _window, cx| {
                        let _ = weak.update(cx, |grid, cx| grid.find_replace_all(cx));
                    },
                ));
            }
            panel = panel.child(replace_row);
        }
        if self.find_quick_filter.is_some() {
            // DBeaver's ResultsetFindReplaceOverlay adds this info label below the search/replace
            // rows while the quick filter is active (it disables automatic row fetching).
            panel = panel.child(
                div()
                    .id(ui::grid_element_id(b"gfin", id, 0, 0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .px(px(6.0))
                    .pb(px(4.0))
                    .flex_none()
                    .tooltip(ui::text_tooltip(SharedString::from(
                        t!("grid.find.auto_fetch_disabled_hint").to_string(),
                    )))
                    .child(img("icons/info.svg").w(px(12.0)).h(px(12.0)).flex_none())
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(rgb(theme.text_muted))
                            .child(t!("grid.find.auto_fetch_disabled").to_string()),
                    ),
            );
        }
        panel.into_any_element()
    }
}

/// Build the Find All quick-filter pattern like DBeaver's `SearchQuickFilterInfo`: the query is
/// quoted unless regex mode is on, an optional `\b` is added only when the query actually starts
/// or ends with a letter/digit, and matching is case-insensitive unless Match case is on.
fn build_quick_filter_regex(
    query: &str,
    case_sensitive: bool,
    regex_mode: bool,
    whole_word: bool,
) -> Result<Regex, regex::Error> {
    let mut pattern = if regex_mode {
        query.to_string()
    } else {
        regex::escape(query)
    };
    if whole_word && !query.is_empty() {
        if query.chars().next().is_some_and(char::is_alphanumeric) {
            pattern.insert_str(0, "\\b");
        }
        if query.chars().last().is_some_and(char::is_alphanumeric) {
            pattern.push_str("\\b");
        }
    }
    RegexBuilder::new(&pattern)
        .case_insensitive(!case_sensitive)
        .build()
}

/// Whether one cell's displayed text is non-empty and matches the quick filter (DBeaver's
/// `ResultSetModel.rowMatchesQuickFilter` skips SQL NULLs and empty strings). Numeric, boolean
/// and binary cells format into `scratch` so a filter pass does not allocate per cell.
fn cell_matches_quick_filter(cell: &CellValue, regex: &Regex, scratch: &mut String) -> bool {
    match cell {
        CellValue::Null => false,
        CellValue::Text(text) => !text.is_empty() && regex.is_match(text),
        CellValue::Bool(value) => regex.is_match(if *value { "true" } else { "false" }),
        CellValue::Int(value) => {
            scratch.clear();
            let _ = write!(scratch, "{value}");
            regex.is_match(scratch)
        }
        CellValue::Uint(value) => {
            scratch.clear();
            let _ = write!(scratch, "{value}");
            regex.is_match(scratch)
        }
        CellValue::Float(value) => {
            scratch.clear();
            let _ = write!(scratch, "{value}");
            regex.is_match(scratch)
        }
        CellValue::Bytes(bytes) => {
            scratch.clear();
            for byte in bytes {
                let _ = write!(scratch, "{byte:02x}");
            }
            !scratch.is_empty() && regex.is_match(scratch)
        }
    }
}

/// Whether a page row matches the Find All quick filter: any visible cell (staged edits first,
/// nulls skipped) matches. Pending inserts are not tested here; the filtered display always
/// appends them, like DBeaver's added rows.
fn row_matches_quick_filter(
    edits: &BTreeMap<(usize, usize), Option<String>>,
    data: usize,
    values: &[CellValue],
    sources: &[usize],
    regex: &Regex,
    scratch: &mut String,
) -> bool {
    for (col, &source) in sources.iter().enumerate() {
        match edits.get(&(data, col)) {
            Some(Some(text)) => {
                if !text.is_empty() && regex.is_match(text) {
                    return true;
                }
            }
            Some(None) => {}
            None => {
                if let Some(cell) = values.get(source)
                    && cell_matches_quick_filter(cell, regex, scratch)
                {
                    return true;
                }
            }
        }
    }
    false
}

/// Map one display row from the old quick filter's view to the new one by row identity; when the
/// row disappeared (filtered out) fall back to the clamped position like a plain index remap.
fn map_filter_row(
    display_row: usize,
    old_rows: Option<&[usize]>,
    new_rows: Option<&[usize]>,
    inserts: &[PendingInsert],
    data_rows: usize,
    new_count: usize,
) -> Option<usize> {
    if new_count == 0 {
        return None;
    }
    let clamped = display_row.min(new_count - 1);
    filtered_row_origin(old_rows, inserts, data_rows, display_row)
        .and_then(|identity| identity_display_row(identity, new_rows, inserts, data_rows))
        .map(|row| row.min(new_count - 1))
        .or(Some(clamped))
}

/// Remap a selection across a quick-filter change. Rows follow their underlying data row or
/// pending insert; columns are untouched (vertical filtering only).
fn remap_selection_rows(
    selection: Option<&CellSelection>,
    old_rows: Option<&[usize]>,
    new_rows: Option<&[usize]>,
    inserts: &[PendingInsert],
    data_rows: usize,
    new_count: usize,
) -> Option<CellSelection> {
    if new_count == 0 {
        return None;
    }
    let selection = selection?;
    let ranges: Vec<CellRange> = selection
        .ranges
        .iter()
        .map(|range| CellRange {
            anchor: (
                map_filter_row(
                    range.anchor.0,
                    old_rows,
                    new_rows,
                    inserts,
                    data_rows,
                    new_count,
                )
                .unwrap_or(range.anchor.0.min(new_count - 1)),
                range.anchor.1,
            ),
            cursor: (
                map_filter_row(
                    range.cursor.0,
                    old_rows,
                    new_rows,
                    inserts,
                    data_rows,
                    new_count,
                )
                .unwrap_or(range.cursor.0.min(new_count - 1)),
                range.cursor.1,
            ),
        })
        .collect();
    if ranges.is_empty() {
        return None;
    }
    let active = selection.active.min(ranges.len() - 1);
    Some(CellSelection { ranges, active })
}

/// Remap a row span (the find-in-selection scope) across a quick-filter change.
fn remap_row_span(
    old_rows: Option<&[usize]>,
    new_rows: Option<&[usize]>,
    inserts: &[PendingInsert],
    data_rows: usize,
    new_count: usize,
    first: usize,
    last: usize,
) -> (usize, usize) {
    if new_count == 0 {
        return (0, 0);
    }
    let a = map_filter_row(first, old_rows, new_rows, inserts, data_rows, new_count)
        .unwrap_or(0)
        .min(new_count - 1);
    let b = map_filter_row(last, old_rows, new_rows, inserts, data_rows, new_count)
        .unwrap_or(0)
        .min(new_count - 1);
    if a <= b { (a, b) } else { (b, a) }
}

/// Build the cell-matching regex from the overlay's options (DBeaver's `createSearchPattern`):
/// regex mode uses the query as-is (ignoring whole-word), otherwise the query is quoted and an
/// optional `\b…\b` wraps it; matching is case-insensitive unless Match case is on. Returns
/// `(None, true)` when the pattern does not compile.
fn build_find_regex(
    query: &str,
    case_sensitive: bool,
    whole_word: bool,
    regex_mode: bool,
) -> (Option<Regex>, bool) {
    if query.is_empty() {
        return (None, false);
    }
    let pattern = if regex_mode {
        query.to_string()
    } else {
        let escaped = regex::escape(query);
        if whole_word {
            format!("\\b{escaped}\\b")
        } else {
            escaped
        }
    };
    match RegexBuilder::new(&pattern)
        .case_insensitive(!case_sensitive)
        .build()
    {
        Ok(regex) => (Some(regex), false),
        Err(_) => (None, true),
    }
}

/// Replace every match in `old` with `replacement`. Regex mode keeps `$1`-style group
/// references like Java's `Matcher.replaceAll`; literal search replaces the text verbatim.
fn regex_replace(regex: &Regex, old: &str, replacement: &str, is_regex: bool) -> String {
    if is_regex {
        regex.replace_all(old, replacement).into_owned()
    } else {
        regex.replace_all(old, NoExpand(replacement)).into_owned()
    }
}

fn find_vertical_separator(theme: Theme) -> Div {
    div()
        .w(px(1.0))
        .h(px(14.0))
        .flex_none()
        .mx(px(2.0))
        .bg(rgb(theme.border))
}

fn find_icon_button(
    theme: Theme,
    id: gpui::ElementId,
    icon: &'static str,
    active: Option<bool>,
    enabled: bool,
    tooltip: SharedString,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let mut button = div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .w(px(20.0))
        .h(px(20.0))
        .flex_none()
        .rounded(px(3.0));
    if enabled {
        button = button
            .cursor_pointer()
            .tooltip(ui::text_tooltip(tooltip))
            .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
            .on_click(on_click)
            .child(
                svg()
                    .path(icon)
                    .w(px(13.0))
                    .h(px(13.0))
                    .flex_none()
                    .text_color(rgb(if active == Some(true) {
                        theme.primary
                    } else {
                        theme.text_muted
                    })),
            );
        if active == Some(true) {
            button = button
                .bg(rgb(theme.tree_selected_bg))
                .border_1()
                .border_color(rgb(theme.primary));
        }
    } else {
        button = button.child(
            svg()
                .path(icon)
                .w(px(13.0))
                .h(px(13.0))
                .flex_none()
                .text_color(rgb(theme.text_null))
                .opacity(0.5),
        );
    }
    button.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_pattern_options_match_dbeaver_rules() {
        let (regex, invalid) = build_find_regex("alice", false, false, false);
        assert!(!invalid);
        let regex = regex.unwrap();
        assert!(regex.is_match("Alice"));
        assert!(regex.is_match("malice"));

        let (regex, _) = build_find_regex("alice", true, false, false);
        let regex = regex.unwrap();
        assert!(!regex.is_match("Alice"));
        assert!(regex.is_match("alice"));

        let (regex, _) = build_find_regex("cat", false, true, false);
        let regex = regex.unwrap();
        assert!(regex.is_match("a Cat!"));
        assert!(!regex.is_match("concatenate"));

        let (regex, invalid) = build_find_regex("(", false, false, true);
        assert!(regex.is_none() && invalid);

        let (regex, invalid) = build_find_regex("a.c", false, false, true);
        assert!(!invalid);
        assert!(regex.unwrap().is_match("abc"));

        let (regex, _) = build_find_regex("cat", false, true, true);
        assert!(regex.unwrap().is_match("concatenate"));

        let (regex, _) = build_find_regex("a.c", false, false, false);
        let regex = regex.unwrap();
        assert!(regex.is_match("a.c"));
        assert!(!regex.is_match("abc"));
    }

    #[test]
    fn quick_filter_pattern_matches_dbeaver_search_quick_filter_info() {
        let regex = build_quick_filter_regex("alice", false, false, false).unwrap();
        assert!(regex.is_match("Alice"));
        assert!(regex.is_match("malice"));

        let regex = build_quick_filter_regex("alice", true, false, false).unwrap();
        assert!(!regex.is_match("Alice"));
        assert!(regex.is_match("alice"));

        // Literal text is quoted unless regex mode is on.
        let regex = build_quick_filter_regex("a.c", false, false, false).unwrap();
        assert!(regex.is_match("a.c"));
        assert!(!regex.is_match("abc"));
        let regex = build_quick_filter_regex("a.c", false, true, false).unwrap();
        assert!(regex.is_match("abc"));
        assert!(build_quick_filter_regex("(", false, true, false).is_err());

        // Whole word only wraps alphanumeric edges with \b.
        let regex = build_quick_filter_regex("cat", false, false, true).unwrap();
        assert!(regex.is_match("a Cat!"));
        assert!(!regex.is_match("concatenate"));
        let regex = build_quick_filter_regex("cat!", false, false, true).unwrap();
        assert!(regex.is_match("a cat!x"));
        assert!(!regex.is_match("bobcat!"));
    }

    #[test]
    fn quick_filter_matches_displayed_cell_values() {
        let mut scratch = String::new();
        let regex = build_quick_filter_regex("2", false, false, false).unwrap();
        assert!(cell_matches_quick_filter(
            &CellValue::Int(42),
            &regex,
            &mut scratch
        ));
        assert!(!cell_matches_quick_filter(
            &CellValue::Null,
            &regex,
            &mut scratch
        ));

        let regex = build_quick_filter_regex("true", true, false, false).unwrap();
        assert!(cell_matches_quick_filter(
            &CellValue::Bool(true),
            &regex,
            &mut scratch
        ));
        assert!(!cell_matches_quick_filter(
            &CellValue::Bool(false),
            &regex,
            &mut scratch
        ));

        let regex = build_quick_filter_regex("1.5", false, false, false).unwrap();
        assert!(cell_matches_quick_filter(
            &CellValue::Float(1.5),
            &regex,
            &mut scratch
        ));

        // Binary cells match their hex display text, case-insensitively by default.
        let regex = build_quick_filter_regex("0AFF", false, false, false).unwrap();
        assert!(cell_matches_quick_filter(
            &CellValue::Bytes(vec![0x0a, 0xff]),
            &regex,
            &mut scratch
        ));

        // DBeaver skips empty strings even when the pattern allows an empty match.
        let regex = build_quick_filter_regex(".*", false, true, false).unwrap();
        assert!(!cell_matches_quick_filter(
            &CellValue::Text(String::new()),
            &regex,
            &mut scratch
        ));
        assert!(cell_matches_quick_filter(
            &CellValue::Text("abc".to_string()),
            &regex,
            &mut scratch
        ));
    }

    #[test]
    fn quick_filter_row_scan_prefers_staged_edits_and_skips_nulls() {
        let mut edits = BTreeMap::new();
        edits.insert((0, 0), Some("world".to_string()));
        edits.insert((1, 0), None);
        let values = vec![
            vec![CellValue::Text("hello".to_string())],
            vec![CellValue::Text("hello".to_string())],
        ];
        let sources = [0usize];
        let mut scratch = String::new();
        let world = build_quick_filter_regex("world", false, false, false).unwrap();
        let hello = build_quick_filter_regex("hello", false, false, false).unwrap();
        // A staged edit shadows the page value.
        assert!(row_matches_quick_filter(
            &edits,
            0,
            &values[0],
            &sources,
            &world,
            &mut scratch
        ));
        assert!(!row_matches_quick_filter(
            &edits,
            0,
            &values[0],
            &sources,
            &hello,
            &mut scratch
        ));
        // A staged NULL hides the page value from the filter.
        assert!(!row_matches_quick_filter(
            &edits,
            1,
            &values[1],
            &sources,
            &hello,
            &mut scratch
        ));
    }

    #[test]
    fn quick_filter_remaps_selection_by_row_identity() {
        let inserts = vec![
            PendingInsert {
                values: BTreeMap::new(),
                after: Some(1),
                before: false,
            },
            PendingInsert {
                values: BTreeMap::new(),
                after: None,
                before: false,
            },
        ];
        // Unfiltered display: Data0, Data1, Insert0, Data2, Data3, Insert1.
        let selection = CellSelection::single((3, 2), (3, 2)); // Data2
        let filtered =
            remap_selection_rows(Some(&selection), None, Some(&[1, 2, 3]), &inserts, 4, 5)
                .expect("selection survives");
        // Filtered display: Data1, Data2, Data3, Insert0, Insert1.
        assert_eq!(filtered.active_cursor(), (1, 2));

        let insert_selection = CellSelection::single((2, 0), (2, 0)); // Insert0
        let filtered = remap_selection_rows(
            Some(&insert_selection),
            None,
            Some(&[1, 2, 3]),
            &inserts,
            4,
            5,
        )
        .expect("insert selection survives");
        assert_eq!(filtered.active_cursor(), (3, 0));

        // Clearing the filter maps the filtered position back to the unfiltered display.
        let cleared = remap_selection_rows(Some(&filtered), Some(&[1, 2, 3]), None, &inserts, 4, 6)
            .expect("selection survives clear");
        assert_eq!(cleared.active_cursor(), (2, 0));
    }

    #[test]
    fn replacement_handles_groups_and_literal_dollars() {
        let (regex, _) = build_find_regex("a(b)c", false, false, true);
        let regex = regex.unwrap();
        assert_eq!(regex_replace(&regex, "xabcx", "[$1]", true), "x[b]x");

        let (regex, _) = build_find_regex("price", false, false, false);
        let regex = regex.unwrap();
        assert_eq!(regex_replace(&regex, "price", "$price", false), "$price");
    }
}
