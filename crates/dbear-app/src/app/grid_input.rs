use super::*;

impl GridView {
    pub(super) fn grid_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.record_view.is_some() {
            self.record_mouse_down(event, window, cx);
            return;
        }
        self.fill_drag = None;
        if self.cell_editor.is_some() {
            // The in-place editor owns the mouse inside its own cell: let gpui-kit's input place
            // the caret and drag-select text instead of driving a cell selection under it.
            let editing_here = self.grid_hit(event.position).is_some_and(|hit| match hit {
                GridHit::Cell(row, col) => self
                    .cell_editor
                    .as_ref()
                    .is_some_and(|editor| editor.row == row && editor.col == col),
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

        let Some(hit) = self.grid_hit(event.position) else {
            self.cell_press = None;
            // A click below the last row (or over an empty table) still targets the grid, so its
            // shortcuts (Insert, F5) keep working from the empty state too.
            window.focus(&self.focus, cx);
            cx.notify();
            return;
        };
        // Clicking another row leaves the row whose changes are pending, so they are saved. A
        // pending new record is handled the same way a click leaves it: untouched ones are
        // dropped, filled ones saved, and an empty required field keeps it and stops the click.
        let clicked_row = match &hit {
            GridHit::Cell(row, _) | GridHit::Gutter(row) => *row,
        };
        if let Some((from_row, _)) = self
            .state
            .selection
            .as_ref()
            .map(CellSelection::active_cursor)
            && self.save_new_row_on_click(from_row, clicked_row, cx)
        {
            self.cell_press = None;
            self.selecting_cells = false;
            self.select_pointer = None;
            window.focus(&self.focus, cx);
            cx.notify();
            return;
        }
        let column_count = self.display_column_count();
        self.cell_dragged = false;
        let ctrl = event.modifiers.control || event.modifiers.platform;
        // A click that lands on a cell and moves the selection also tells the row form which field
        // to focus. The marker is only set when the selection actually changes, so the second
        // click on an already selected cell (which opens its in-place editor) leaves the form
        // alone instead of pulling the caret out of the editor.
        let selected_before = self
            .state
            .selection
            .as_ref()
            .map(CellSelection::active_cursor);
        match hit {
            GridHit::Gutter(row) => {
                self.cell_press = None;
                self.select_rows = true;
                if self.display_row_count() == 0 {
                    self.selecting_cells = false;
                    cx.notify();
                    return;
                }
                let last = column_count.saturating_sub(1);
                if event.modifiers.shift {
                    if let Some(selection) = self.state.selection.as_mut() {
                        let active = &mut selection.ranges[selection.active];
                        active.cursor = (row, last);
                    } else {
                        self.state.selection = Some(CellSelection::single((row, 0), (row, last)));
                    }
                } else if ctrl {
                    self.add_or_remove_range(row, 0, row, last);
                } else {
                    self.state.selection = Some(CellSelection::single((row, 0), (row, last)));
                }
            }
            GridHit::Cell(row, col) => {
                self.select_rows = false;
                if event.modifiers.shift {
                    self.cell_press = None;
                    if let Some(selection) = self.state.selection.as_mut() {
                        let active = &mut selection.ranges[selection.active];
                        active.cursor = (row, col);
                    } else {
                        self.state.selection = Some(CellSelection::new(row, col));
                    }
                } else if ctrl {
                    // Excel-like: Ctrl+click toggles the cell in/out of the selection.
                    self.cell_press = None;
                    self.add_or_remove_range(row, col, row, col);
                } else {
                    // A complex child row and a virtual (expression) column are read-only:
                    // selecting them never starts an editor.
                    let complex_child =
                        matches!(self.row_at(row), Some(GridRow::ComplexChild { .. }));
                    let virtual_column =
                        col >= self.state.visible_columns.min(self.state.columns.len());
                    // Clicking the cell that is already selected edits it (Navicat).
                    self.cell_press_reselect = !complex_child
                        && !virtual_column
                        && self.state.selection.as_ref().is_some_and(|selection| {
                            selection.ranges.len() == 1
                                && selection.active().anchor == (row, col)
                                && selection.active().cursor == (row, col)
                        });
                    self.state.selection = Some(CellSelection::new(row, col));
                    self.cell_press = (!complex_child && !virtual_column).then_some((row, col));
                }
            }
        }
        // A Ctrl+click toggles a range and must not start a drag: the smallest pointer jitter
        // would otherwise extend the active range again and undo the cell just removed.
        self.selecting_cells = !ctrl || event.modifiers.shift;
        self.select_pointer = self.selecting_cells.then_some(event.position);
        if let GridHit::Cell(row, col) = hit {
            let selected_after = self
                .state
                .selection
                .as_ref()
                .map(CellSelection::active_cursor);
            if selected_after != selected_before {
                self.column_menu_index = None;
                self.cell_click_serial = self.cell_click_serial.wrapping_add(1);
                self.cell_click_cell = Some((row, col));
            }
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Add a range spanning `(start_row, start_col)..=(end_row, end_col)` to the selection, or
    /// subtract it from the selection when it already contains that cell (Ctrl+click toggle).
    /// Subtracting a single cell from 全选's one big range splits the range around the cell, so
    /// Ctrl+click clears just that cell instead of dropping the whole selection.
    fn add_or_remove_range(
        &mut self,
        anchor_row: usize,
        anchor_col: usize,
        cursor_row: usize,
        cursor_col: usize,
    ) {
        let Some(selection) = self.state.selection.as_mut() else {
            self.state.selection = Some(CellSelection::single(
                (anchor_row, anchor_col),
                (cursor_row, cursor_col),
            ));
            return;
        };
        if !selection.contains(anchor_row, anchor_col) {
            selection.ranges.push(CellRange {
                anchor: (anchor_row, anchor_col),
                cursor: (cursor_row, cursor_col),
            });
            selection.active = selection.ranges.len() - 1;
            return;
        }
        selection.subtract(CellRange {
            anchor: (anchor_row, anchor_col),
            cursor: (cursor_row, cursor_col),
        });
        if selection.ranges.is_empty() {
            self.state.selection = None;
        }
    }

    pub(super) fn grid_mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<'_, Self>) {
        if !self.selecting_cells || event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        self.grid_select_pointer_moved(event.position, cx);
    }

    /// Track the cell under the pointer for DBeaver's hover highlight (tinted background and a
    /// contrast frame). Only a change repaints the grid, so moving over one cell stays silent.
    pub(super) fn update_hover_cell(
        &mut self,
        position: Point<Pixels>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.record_view.is_some()
            || self.cell_editor.is_some()
            || self.date_picker.is_some()
            || self.enum_menu.is_some()
            || self.field_filter_open
            || self.value_filter_open
            || self.show_sql_open
            || self.find_open
        {
            if self.hover_cell.take().is_some() {
                cx.notify();
            }
            return;
        }
        // Only positions inside the table viewport (below the header, above the footer) name a
        // cell: a pointer over the footer must not resolve to an off-screen row when the page is
        // scrollable.
        let viewport = self.hscroll.bounds();
        let list_bounds = self.list_scroll.0.borrow().base_handle.bounds();
        let inside = viewport.size.width > px(0.0)
            && position.x >= viewport.left()
            && position.x < viewport.right()
            && position.y >= list_bounds.top()
            && position.y < viewport.bottom();
        let next = if inside {
            match self.grid_hit(position) {
                Some(GridHit::Cell(row, col)) if col < self.display_column_count() => {
                    Some((row, col))
                }
                _ => None,
            }
        } else {
            None
        };
        if next != self.hover_cell {
            self.hover_cell = next;
            cx.notify();
        }
    }

    /// Double-clicking a column's edge fits the column the way DBeaver's `GridColumn.pack` does:
    /// wide enough for the header (name, or the comment line when 数据 shows comments) and for the
    /// widest value on the loaded rows, clamped to the grid's resize limits.
    pub(super) fn auto_fit_column(&mut self, col: usize, cx: &mut Context<'_, Self>) {
        if let Some((vindex, vcolumn)) = self.virtual_column_at(col) {
            let text_width = |text: &str| -> f32 {
                let line = text.lines().next().unwrap_or("");
                crate::session::display_width(line) as f32 * 7.5
            };
            let header_width = text_width(&vcolumn.name) + 48.0;
            let mut max_cell = 0.0f32;
            for data in 0..self.state.rows.len() {
                let value = self.evaluate_virtual_on_data_row(data, vindex);
                if !matches!(value, CellValue::Null) {
                    max_cell = max_cell.max(text_width(&value.as_display()));
                }
            }
            let width = header_width
                .max(max_cell + 16.0)
                .clamp(MIN_COLUMN_WIDTH, MAX_COLUMN_WIDTH);
            if self.virtual_column_widths.len() <= vindex {
                self.virtual_column_widths
                    .resize(vindex + 1, GRID_COLUMN_WIDTH);
            }
            if self.virtual_column_widths[vindex] != width {
                self.virtual_column_widths[vindex] = width;
                cx.notify();
            }
            return;
        }
        if col >= self.state.visible_columns {
            return;
        }
        let Some(column) = self.state.columns.get(col) else {
            return;
        };
        let text_width = |text: &str| -> f32 {
            let line = text.lines().next().unwrap_or("");
            let clipped = line
                .char_indices()
                .nth(1000)
                .map_or(line, |(index, _)| &line[..index]);
            crate::session::display_width(clipped) as f32 * 7.5
        };
        let comment_width = if self.show_column_comments(cx) && !column.comment.is_empty() {
            text_width(&column.comment)
        } else {
            0.0
        };
        // DBeaver's OPTION_EXCLUDE_COLUMN_NAME_FOR_WIDTH_CALC: when widths follow the values only,
        // the header contributes just the width of "X".
        let header_text_width = if self.presentation_prefs(cx).calc_column_width_by_values {
            text_width("X")
        } else {
            text_width(&column.name).max(comment_width)
        };
        let header_width = crate::session::header_chrome_width(column) + 4.0 + header_text_width;
        let source = self.state.source_col(col);
        let mut max_cell = 0.0f32;
        for (row, values) in self.state.rows.iter().enumerate() {
            let width = match self.state.edits.get(&(row, col)) {
                Some(Some(value)) => text_width(value),
                Some(None) => 0.0,
                None => match values.get(source) {
                    None | Some(CellValue::Null) => 0.0,
                    Some(CellValue::Text(text)) => text_width(text),
                    Some(cell) => text_width(&cell.as_display()),
                },
            };
            if width > max_cell {
                max_cell = width;
            }
        }
        for insert in &self.inserts {
            if let Some(Some(value)) = insert.values.get(&col) {
                max_cell = max_cell.max(text_width(value));
            }
        }
        let mut cell_width = max_cell + 12.0 + 4.0;
        if self
            .column_derivatives
            .as_ref()
            .is_some_and(|cached| cached.has_fk(col))
        {
            // A foreign-key cell overlays the reference arrow inside its right padding.
            cell_width += 15.0;
        }
        let width = header_width
            .max(cell_width)
            .clamp(MIN_COLUMN_WIDTH, MAX_COLUMN_WIDTH);
        if let Some(slot) = self.state.column_widths.get_mut(col)
            && *slot != width
        {
            *slot = width;
            self.state.manual_column_widths = true;
            cx.notify();
        }
    }

    /// The pointer moved during a selection drag. A window-level listener calls this while the
    /// button is held, so the selection also follows the pointer when it leaves the row strip
    /// (which is what lets a drag held past the bottom edge scroll the grid).
    pub(super) fn grid_select_pointer_moved(
        &mut self,
        position: Point<Pixels>,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.selecting_cells {
            return;
        }
        self.select_pointer = Some(position);
        self.grid_select_move(position, cx);
        // Edge auto-scroll: `compute_delta` returns 0 while the pointer is inside the rows and
        // ramps up a downward/upward delta once it enters (or passes) the top/bottom zone. The
        // shared timer ticks `grid_select_autoscroll_tick` until the pointer comes back inside
        // or the button is released.
        let handle = self.list_scroll.0.borrow().base_handle.clone();
        let delta = gpui_kit::base::AutoScroll::compute_delta(position.y, handle.bounds());
        self.select_autoscroll.last_drag_position = Some(position);
        self.select_autoscroll.set(delta, cx, |delta, grid, cx| {
            grid.grid_select_autoscroll_tick(delta, cx);
        });
    }

    /// Extend the active selection to the pointer, clamped to the rows that are on screen.
    /// `None` while the grid has no rows. A pointer beyond the top/bottom edge targets the first
    /// or last visible row: the auto-scroll tick then moves the viewport and calls this again, so
    /// the selection walks into the newly revealed rows instead of jumping to the page's end.
    fn grid_select_move(&mut self, position: Point<Pixels>, cx: &mut Context<'_, Self>) -> bool {
        if self.record_view.is_some() {
            return self.record_select_move(position, cx);
        }
        let Some(row) = self.grid_drag_row(position) else {
            return false;
        };
        let last_col = self.display_column_count().saturating_sub(1);
        let col = self.grid_drag_col(position).min(last_col);
        let mut changed = false;
        if self.select_rows {
            // Keep the row the drag started on (the range's anchor) as the fixed end, so dragging
            // upward past the anchor keeps extending the block instead of moving it.
            let anchor = self
                .state
                .selection
                .as_ref()
                .map(|selection| selection.active().anchor.0)
                .unwrap_or(row);
            let next = CellSelection::single((anchor, 0), (row, last_col));
            if self.state.selection.as_ref() != Some(&next) {
                self.state.selection = Some(next);
                changed = true;
            }
        } else if let Some(selection) = self.state.selection.as_mut() {
            let active = &mut selection.ranges[selection.active];
            if active.cursor != (row, col) {
                active.cursor = (row, col);
                changed = true;
            }
        }
        if self.cell_press.is_some_and(|press| press != (row, col)) && !self.cell_dragged {
            self.cell_dragged = true;
            changed = true;
        }
        // A pointer move within the same cell changes nothing on screen; only notify on a real
        // change so a drag does not re-render the whole window for every pixel.
        if changed {
            cx.notify();
        }
        changed
    }

    /// The row a drag targets. Inside the viewport this is the row under the pointer; above or
    /// below it, it is the first/last row currently visible, which is where the selection stops
    /// until the auto-scroll reveals the next one.
    pub(super) fn grid_drag_row(&self, position: Point<Pixels>) -> Option<usize> {
        let rows = self.scroll_row_count();
        if rows == 0 {
            return None;
        }
        let handle = self.list_scroll.0.borrow().base_handle.clone();
        let bounds = handle.bounds();
        let viewport = f32::from(bounds.size.height);
        if viewport <= 0.0 {
            return None;
        }
        let scroll = -f32::from(handle.offset().y);
        let first = (scroll / GRID_ROW_HEIGHT)
            .floor()
            .clamp(0.0, (rows - 1) as f32) as usize;
        let visible = (viewport / GRID_ROW_HEIGHT).ceil().max(1.0) as usize;
        let last = (first + visible - 1).min(rows - 1);
        let y = f32::from(position.y - bounds.top());
        Some(if y < 0.0 {
            first
        } else if y >= viewport {
            last
        } else {
            ((y + scroll) / GRID_ROW_HEIGHT)
                .floor()
                .clamp(0.0, last as f32) as usize
        })
    }

    /// The column a drag targets, clamped to the visible table width. A pointer past the gutter
    /// lands on column zero and one past the last column on the rightmost field, so a diagonal
    /// drag keeps extending instead of stopping at the pane edge.
    pub(super) fn grid_drag_col(&self, position: Point<Pixels>) -> usize {
        if let Some(view) = self.record_view.as_ref() {
            let last_col = view.records.len().saturating_sub(1);
            if last_col == 0 {
                return 0;
            }
            let viewport = self.hscroll.bounds();
            let left = if viewport.size.width > px(0.0) {
                f32::from(viewport.left())
            } else {
                f32::from(self.list_scroll.0.borrow().base_handle.bounds().left())
            };
            let local_x = (f32::from(position.x) - left).max(0.0);
            let name_width = self.record_name_width();
            if local_x <= name_width {
                return 0;
            }
            let col_width = self.record_col_width();
            if col_width <= 0.0 {
                return last_col;
            }
            let record =
                ((local_x - name_width + self.record_scroll()) / col_width).floor() as usize;
            return record.min(last_col);
        }
        let last_col = self.display_column_count().saturating_sub(1);
        if last_col == 0 {
            return 0;
        }
        let handle = self.list_scroll.0.borrow().base_handle.clone();
        let list = handle.bounds();
        if list.size.width <= px(0.0) || list.size.height <= px(0.0) {
            return last_col;
        }
        let viewport = self.hscroll.bounds();
        let (left, width) = if viewport.size.width > px(0.0) {
            (viewport.left(), viewport.size.width)
        } else {
            (list.left(), list.size.width)
        };
        let right = (left + width - px(1.0)).max(left + px(1.0));
        let x = position.x.clamp(left + px(1.0), right);
        // A y inside the first visible row, so only x decides the column (`grid_hit` maps the
        // frozen block and the horizontal pan itself).
        let y = list.top() + px(1.0);
        match self.grid_hit(Point::new(x, y)) {
            Some(GridHit::Cell(_, col)) => col.min(last_col),
            Some(GridHit::Gutter(_)) => 0,
            None => last_col,
        }
    }

    /// One auto-scroll tick while a selection drag is held past an edge: move the rows by `delta`
    /// and extend the selection to the row that just came into view.
    fn grid_select_autoscroll_tick(&mut self, delta: Pixels, cx: &mut Context<'_, Self>) {
        if !self.selecting_cells {
            return;
        }
        let Some(pointer) = self.select_pointer else {
            return;
        };
        // `AutoScroll` is positive toward the bottom; `scroll_grid_view` uses the wheel's
        // positive-toward-the-first-row convention.
        if self.scroll_grid_view(-f32::from(delta), cx) {
            self.grid_select_move(pointer, cx);
        }
    }

    /// End a selection drag (mouse released, possibly outside the grid): stop the edge
    /// auto-scroll and drop the remembered pointer. The press/drag flags stay untouched so a
    /// release over the grid's own handler can still decide whether it was a click or a drag.
    pub(super) fn grid_select_end_drag(&mut self, cx: &mut Context<'_, Self>) {
        self.select_autoscroll.stop();
        self.select_pointer = None;
        if self.selecting_cells {
            self.selecting_cells = false;
            cx.notify();
        }
    }

    /// Handle one wheel gesture: scroll the whole table (the rows) under the cursor, leaving the
    /// selection where it is — DBeaver's behaviour. `delta > 0` scrolls toward the first row.
    /// Returns `true` when the gesture was consumed (the table actually moved). At either edge the
    /// event is left to bubble, so gpui's own list scrolling (which is also at its edge there)
    /// takes it without visible effect.
    ///
    /// The wheel used to walk the *selection* row by row instead (so the cursor could be wheeled
    /// to the first/last row on short tables); that moved a highlight under a still table, which
    /// reads as "the grid does not scroll", so the wheel now always moves the table.
    pub(super) fn scroll_grid_wheel(&mut self, delta: f32, cx: &mut Context<'_, Self>) -> bool {
        self.end_transient_editing(cx);
        self.scroll_grid_view(delta, cx)
    }

    /// Scroll the rows by `delta` pixels (`> 0` scrolls toward the first row), leaving the
    /// selection where it is. This is the wheel's behaviour while a multi-cell range is selected:
    /// the range is what the user is reading, so the gesture must move the table under it instead
    /// of collapsing it to a cursor walk.
    fn scroll_grid_view(&mut self, delta: f32, cx: &mut Context<'_, Self>) -> bool {
        let handle = self.list_scroll.0.borrow().base_handle.clone();
        let viewport = f32::from(handle.bounds().size.height);
        let rows = self.scroll_row_count();
        let mut max = f32::from(handle.max_offset().y);
        if max <= 0.0 {
            max = (rows as f32 * GRID_ROW_HEIGHT - viewport).max(0.0);
        }
        if max <= 0.0 {
            return false;
        }
        let scroll = -f32::from(handle.offset().y);
        let new_scroll = (scroll - delta).clamp(0.0, max);
        if (new_scroll - scroll).abs() < 0.5 {
            return false;
        }
        let x = handle.offset().x;
        handle.set_offset(Point::new(x, px(-new_scroll)));
        cx.notify();
        true
    }

    /// A wheel gesture is an implicit "done": dismiss the date picker (an absolute overlay anchored
    /// to a row would otherwise float over unrelated rows) and close the in-place editor so it
    /// cannot stay anchored to a row that is moving away. The editor's value is only *staged*, not
    /// flushed: scrolling must never hit the database, and a flush would reload the page and drop
    /// the selection the wheel is about to move.
    fn end_transient_editing(&mut self, cx: &mut Context<'_, Self>) {
        self.date_picker = None;
        if self.cell_editor.is_some() {
            self.commit_editor(cx);
        }
    }

    /// Pan the columns by `delta` pixels (`> 0` scrolls toward the first column), for a horizontal
    /// trackpad swipe. A vertical wheel never pans the columns — the horizontal scrollbar (or a
    /// trackpad's horizontal swipe) is the way to reach off-screen columns.
    pub(super) fn scroll_grid_columns(&mut self, delta: f32, cx: &mut Context<'_, Self>) -> bool {
        self.end_transient_editing(cx);
        let max = self.grid_scroll_max();
        if max <= 0.0 {
            return false;
        }
        let scroll = self.grid_column_scroll();
        let new_scroll = (scroll - delta).clamp(0.0, max);
        if (new_scroll - scroll).abs() < 0.5 {
            return false;
        }
        self.set_grid_column_scroll(new_scroll);
        cx.notify();
        true
    }

    /// Start dragging the right edge of `col`; the width follows the pointer until mouse-up.
    pub(super) fn begin_column_resize(
        &mut self,
        col: usize,
        mouse_x: Pixels,
        cx: &mut Context<'_, Self>,
    ) {
        let width = if col < self.state.visible_columns {
            self.state.column_widths.get(col).copied()
        } else {
            self.virtual_column_at(col).map(|(vindex, _)| {
                self.virtual_column_widths
                    .get(vindex)
                    .copied()
                    .unwrap_or(GRID_COLUMN_WIDTH)
            })
        };
        let Some(width) = width else {
            return;
        };
        self.column_resize = Some(ColumnResize {
            col,
            start_x: f32::from(mouse_x),
            start_width: width,
        });
        cx.notify();
    }

    pub(super) fn grid_column_drag(&mut self, event: &MouseMoveEvent, cx: &mut Context<'_, Self>) {
        let Some(resize) = self.column_resize else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.column_resize = None;
            cx.notify();
            return;
        }
        let delta = f32::from(event.position.x) - resize.start_x;
        let width = (resize.start_width + delta).clamp(MIN_COLUMN_WIDTH, MAX_COLUMN_WIDTH);
        if resize.col < self.state.visible_columns {
            if let Some(slot) = self.state.column_widths.get_mut(resize.col)
                && *slot != width
            {
                *slot = width;
                self.state.manual_column_widths = true;
                cx.notify();
            }
        } else if let Some((vindex, _)) = self.virtual_column_at(resize.col) {
            if self.virtual_column_widths.len() <= vindex {
                self.virtual_column_widths
                    .resize(vindex + 1, GRID_COLUMN_WIDTH);
            }
            if self.virtual_column_widths[vindex] != width {
                self.virtual_column_widths[vindex] = width;
                cx.notify();
            }
        }
    }

    pub(super) fn grid_hit(&self, position: Point<Pixels>) -> Option<GridHit> {
        if self.display_row_count() == 0 {
            return None;
        }
        let handle = self.list_scroll.0.borrow().base_handle.clone();
        let bounds = handle.bounds();
        if bounds.size.width <= px(0.0) || bounds.size.height <= px(0.0) {
            return None;
        }
        // The list's own bounds are already translated by the parent's horizontal scroll, so the
        // horizontal offset must be applied against the scroll viewport instead — subtracting both
        // would double-count it and land the hit a few columns to the right when scrolled.
        let viewport = self.hscroll.bounds();
        let frozen_split = self.frozen_split();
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
        let gutter = self.gutter_width();
        let virtual_start = self.state.visible_columns.min(self.state.columns.len());
        let row = (local_y / GRID_ROW_HEIGHT).floor() as usize;
        if row >= self.display_row_count() {
            return None;
        }
        if frozen_split == 0 {
            // Without a frozen field the gutter scrolls with the whole content, exactly as the
            // tracked `hscroll` translates it.
            let local_x = local_x + self.grid_column_scroll();
            if local_x < gutter {
                return Some(GridHit::Gutter(row));
            }
            let mut accumulated = gutter;
            for (col, width) in self
                .state
                .column_widths
                .iter()
                .take(self.state.visible_columns)
                .enumerate()
            {
                if local_x < accumulated + width {
                    return Some(GridHit::Cell(row, col));
                }
                accumulated += width;
            }
            for vindex in 0..self.virtual_structure.columns.len() {
                let width = self
                    .virtual_column_widths
                    .get(vindex)
                    .copied()
                    .unwrap_or(GRID_COLUMN_WIDTH);
                if local_x < accumulated + width {
                    return Some(GridHit::Cell(row, virtual_start + vindex));
                }
                accumulated += width;
            }
            return None;
        }
        // A frozen grid pins its gutter and leading columns: map a hit inside the frozen block
        // without the horizontal pan, and only the columns after it through the scroll offset.
        if local_x < gutter {
            return Some(GridHit::Gutter(row));
        }
        let frozen_width = self.frozen_width();
        let (start, local_x) = if local_x < gutter + frozen_width {
            (0, local_x - gutter)
        } else {
            (
                frozen_split,
                local_x - gutter - frozen_width + self.grid_column_scroll(),
            )
        };
        let mut accumulated = 0.0;
        for (col, width) in self
            .state
            .column_widths
            .iter()
            .take(self.state.visible_columns)
            .skip(start)
            .enumerate()
        {
            if local_x < accumulated + width {
                return Some(GridHit::Cell(row, start + col));
            }
            accumulated += width;
        }
        for vindex in 0..self.virtual_structure.columns.len() {
            let width = self
                .virtual_column_widths
                .get(vindex)
                .copied()
                .unwrap_or(GRID_COLUMN_WIDTH);
            if local_x < accumulated + width {
                return Some(GridHit::Cell(row, virtual_start + vindex));
            }
            accumulated += width;
        }
        None
    }

    /// Press a column header: remember the column and the pointer so the root mouse-move can
    /// turn the press into a drag once it travels a few pixels. Query grids, the key page and
    /// frozen/hidden fields stay put (栏位拖动重排 only applies to table columns).
    pub(super) fn begin_column_header_drag(
        &mut self,
        index: usize,
        event: &MouseDownEvent,
        _cx: &mut Context<'_, Self>,
    ) {
        if self.state.key_status.is_some() || index >= self.state.visible_columns {
            return;
        }
        let Some(column) = self.state.columns.get(index) else {
            return;
        };
        let frozen = self
            .state
            .frozen_columns
            .iter()
            .any(|frozen| *frozen == column.name);
        let reorder = self.state.sql.is_none() && !frozen;
        if !reorder && !self.grouping.open {
            return;
        }
        self.column_header_drag = Some(ColumnHeaderDrag {
            from: index,
            insert_at: index,
            start_x: f32::from(event.position.x),
            start_y: f32::from(event.position.y),
            moved: false,
            reorder,
            grouping_drop: false,
        });
    }

    /// Track a header drag: cross the moved threshold once, then follow the pointer to the
    /// display position the field would insert at.
    pub(super) fn column_header_drag_move(
        &mut self,
        event: &MouseMoveEvent,
        cx: &mut Context<'_, Self>,
    ) {
        if !header_drag_pressed(event.pressed_button) {
            // A header control (funnel/sort badge) can stop mouse-up propagation before the grid's
            // own mouse-up listener clears the press. Once the left button is no longer held, a
            // plain pointer move must drop that stale press instead of turning it into a drag.
            if self.column_header_drag.take().is_some() {
                cx.notify();
            }
            return;
        }
        // Scope the borrow so the insert-position lookup can read the grid again.
        let (current, reorder, moved_now) = {
            let Some(drag) = self.column_header_drag.as_mut() else {
                return;
            };
            let mut moved_now = false;
            if !drag.moved {
                let dx = (f32::from(event.position.x) - drag.start_x).abs();
                let dy = (f32::from(event.position.y) - drag.start_y).abs();
                if dx.max(dy) < 4.0 {
                    return;
                }
                drag.moved = true;
                moved_now = true;
            }
            (drag.insert_at, drag.reorder, moved_now)
        };
        let over_panel = self.grouping.open
            && self.grouping.panel_bounds.borrow().as_ref().is_some_and(
                |(left, top, right, bottom)| {
                    let x = f32::from(event.position.x);
                    let y = f32::from(event.position.y);
                    x >= *left && x <= *right && y >= *top && y <= *bottom
                },
            );
        let mut changed = moved_now;
        if let Some(drag) = self.column_header_drag.as_mut()
            && drag.grouping_drop != over_panel
        {
            drag.grouping_drop = over_panel;
            changed = true;
        }
        if reorder {
            let insert_at = self
                .column_header_insert_at(event.position)
                .unwrap_or(current);
            let insert_at = insert_at.clamp(self.frozen_split(), self.state.visible_columns);
            if let Some(drag) = self.column_header_drag.as_mut()
                && insert_at != drag.insert_at
            {
                drag.insert_at = insert_at;
                changed = true;
            }
        }
        if changed {
            cx.notify();
        }
    }

    /// The display position a header drag would insert at for the pointer's x: the same
    /// horizontal mapping as [`Self::grid_hit`] (the frozen block unpinned, the rest panned),
    /// and a pointer past a column's midpoint inserts after it.
    fn column_header_insert_at(&self, position: Point<Pixels>) -> Option<usize> {
        let viewport = self.hscroll.bounds();
        if viewport.size.width <= px(0.0) {
            return None;
        }
        let local_x = f32::from(position.x) - f32::from(viewport.left());
        if local_x < 0.0 {
            return None;
        }
        let gutter = f32::from(self.gutter_width());
        if local_x < gutter {
            return None;
        }
        let frozen_split = self.frozen_split();
        let frozen_width = f32::from(self.frozen_width());
        let (start, x) = if frozen_split > 0 && local_x < gutter + frozen_width {
            (0usize, local_x - gutter)
        } else {
            (
                frozen_split,
                local_x - gutter - frozen_width + self.grid_column_scroll(),
            )
        };
        let mut accumulated = 0.0;
        for (offset, width) in self
            .state
            .column_widths
            .iter()
            .take(self.state.visible_columns)
            .skip(start)
            .enumerate()
        {
            let column = start + offset;
            let width = f32::from(*width);
            if x < accumulated + width {
                // Past the column's midpoint the field inserts after it.
                return Some(if x < accumulated + width / 2.0 {
                    column
                } else {
                    column + 1
                });
            }
            accumulated += width;
        }
        Some(self.state.visible_columns)
    }

    /// Drop a header drag: move the field to the insert position in the visible order, keep the
    /// hidden fields where they were, reproject and persist the layout. A drag that never left
    /// the threshold was a plain header click, already handled by the header's own `on_click`.
    pub(super) fn finish_column_header_drag(&mut self, cx: &mut Context<'_, Self>) {
        let Some(drag) = self.column_header_drag.take() else {
            return;
        };
        if !drag.moved {
            return;
        }
        if drag.grouping_drop && self.grouping.open {
            if drag.from < self.state.visible_columns && self.state.visible_columns > 0 {
                self.grouping_add_attribute_from_drag(drag.from, cx);
            }
            cx.notify();
            return;
        }
        if !drag.reorder
            || drag.from >= self.state.visible_columns
            || self.state.visible_columns == 0
        {
            cx.notify();
            return;
        }
        let visible_names: Vec<String> = self.state.columns[..self.state.visible_columns]
            .iter()
            .map(|column| column.name.clone())
            .collect();
        let Some(name) = visible_names.get(drag.from).cloned() else {
            cx.notify();
            return;
        };
        // A frozen field stays pinned; an insert position inside the frozen block is invalid.
        if self
            .state
            .frozen_columns
            .iter()
            .any(|frozen| *frozen == name)
        {
            cx.notify();
            return;
        }
        let mut visible_new = visible_names.clone();
        let _ = visible_new.remove(drag.from);
        let mut insert = drag
            .insert_at
            .clamp(self.frozen_split(), visible_new.len() + 1);
        if insert > drag.from {
            insert -= 1;
        }
        visible_new.insert(insert.min(visible_new.len()), name);
        // Splice the reordered visible run back into the full (frozen-first, hidden-keeping)
        // order, so hiding/moving the hidden fields is untouched.
        let visible_set: std::collections::HashSet<&str> =
            visible_names.iter().map(|name| name.as_str()).collect();
        let mut full = self.state.effective_field_order();
        let mut cursor = 0usize;
        for entry in full.iter_mut() {
            if visible_set.contains(entry.as_str()) {
                if let Some(next) = visible_new.get(cursor) {
                    *entry = next.clone();
                    cursor += 1;
                }
            }
        }
        let scroll = self.grid_column_scroll();
        self.state.field_layout = self.state.field_layout.with_display_order(
            &full,
            self.state.field_layout.hidden.clone(),
            &self.state.frozen_columns,
            &self.state.all_columns,
        );
        self.reproject_fields();
        self.column_scroll = scroll.clamp(0.0, self.grid_scroll_max());
        self.persist_field_layout(cx);
        cx.notify();
    }

    pub(super) fn grid_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.sync_complex_pref(cx);
        let keystroke = &event.keystroke;
        if keystroke.key == "escape" && self.find_open && self.cell_editor.is_none() {
            // DBeaver's find overlay listens for Escape on the grid target too, so the grid
            // regains the keyboard and the overlay closes with its selection restored.
            self.close_find(window, cx);
            cx.stop_propagation();
            return;
        }
        if keystroke.modifiers.control || keystroke.modifiers.platform {
            // Save works while the in-place editor holds focus too (the key bubbles up to here).
            if keystroke.key.eq_ignore_ascii_case("s") {
                self.save_current(cx);
                cx.stop_propagation();
            } else if self.cell_editor.is_none()
                && self.date_picker.is_none()
                && keystroke.key.eq_ignore_ascii_case("a")
            {
                if self.record_view.is_some() {
                    self.record_select_all(cx);
                } else {
                    self.select_all_cells(cx);
                }
                cx.stop_propagation();
            } else if self.cell_editor.is_none()
                && self.date_picker.is_none()
                && !keystroke.modifiers.shift
                && keystroke.key.eq_ignore_ascii_case("c")
            {
                self.copy_selection(cx);
                cx.stop_propagation();
            } else if self.cell_editor.is_none()
                && self.date_picker.is_none()
                && !keystroke.modifiers.shift
                && keystroke.key.eq_ignore_ascii_case("v")
            {
                self.paste_clipboard(cx);
                cx.stop_propagation();
            } else if self.cell_editor.is_none() && self.date_picker.is_none() {
                if keystroke.key.eq_ignore_ascii_case("z") {
                    if keystroke.modifiers.shift {
                        self.redo_edit(cx);
                    } else {
                        self.undo_edit(cx);
                    }
                } else if keystroke.key.eq_ignore_ascii_case("y") {
                    self.redo_edit(cx);
                }
            }
            return;
        }
        if self.date_picker.is_some() {
            return;
        }
        if self.cell_editor.is_some() {
            // Edit mode (Excel / DataGrip): Left / Right move the caret within the cell and stop at
            // its edges (the kit propagates them there) instead of leaving the cell. Up / Down
            // (also `MoveCellUp` / `MoveCellDown`) save the value and move the selection.
            match keystroke.key.as_str() {
                "left" | "right" => {
                    cx.stop_propagation();
                }
                "up" => {
                    self.cell_editor_move(-1, 0, window, cx);
                    cx.stop_propagation();
                }
                "down" => {
                    self.cell_editor_move(1, 0, window, cx);
                    cx.stop_propagation();
                }
                _ => {}
            }
            return;
        }
        if keystroke.key == "escape" {
            // DBeaver's Esc resets the selected cells' staged changes (`CMD_CELL_RESET`), leaving
            // every other pending edit alone.
            self.reset_selection_changes(cx);
            cx.stop_propagation();
            return;
        }
        if self.record_view.is_some() {
            self.record_key(keystroke, window, cx);
            return;
        }
        let Some((row, col)) = self
            .state
            .selection
            .as_ref()
            .map(|selection| selection.active_cursor())
        else {
            return;
        };

        // DBeaver's LightGrid key handler: Space toggles a boolean cell or expands/collapses a
        // complex cell (`toggleCellValue`); `+`/`=` expand and `-` collapse the focused cell when
        // it holds an expandable complex value.
        let is_space =
            keystroke.key.as_str() == "space" || keystroke.key_char.as_deref() == Some(" ");
        if is_space && !keystroke.modifiers.alt {
            if self.is_bool_cell(row, col, cx) {
                self.toggle_bool_cell((row, col), cx);
                cx.stop_propagation();
                return;
            }
            if let Some((data, path)) = self.selection_complex_target(row, col) {
                self.toggle_complex_cell(data, col, path, cx);
                cx.stop_propagation();
                return;
            }
        } else if let Some(is_plus) = plus_minus_key(keystroke)
            && let Some((data, path)) = self.selection_complex_target(row, col)
        {
            let expanded = self.is_complex_expanded_at(data, col, &path);
            // `+`/`=` expand a collapsed cell, `-` collapses an expanded one.
            if expanded != is_plus {
                self.toggle_complex_cell(data, col, path, cx);
            }
            cx.stop_propagation();
            return;
        }

        match keystroke.key.as_str() {
            "up" | "down" | "left" | "right" => {
                if matches!(keystroke.key.as_str(), "up" | "down")
                    && !keystroke.modifiers.shift
                    && self.leave_row_vertically(row, col, keystroke.key == "down", cx)
                {
                    cx.stop_propagation();
                    return;
                }
                let row_count = self.display_row_count();
                let col_count = self.state.visible_columns;
                if row_count == 0 || col_count == 0 {
                    return;
                }
                let (mut new_row, mut new_col) = (row, col);
                match keystroke.key.as_str() {
                    "up" => new_row = new_row.saturating_sub(1),
                    "down" => new_row = (new_row + 1).min(row_count - 1),
                    "left" => new_col = new_col.saturating_sub(1),
                    "right" => new_col = (new_col + 1).min(col_count - 1),
                    _ => {}
                }
                // Spreadsheet behaviour: the view follows the cursor, and Shift extends the active
                // range from its anchor.
                let anchor = keystroke.modifiers.shift.then(|| {
                    self.state
                        .selection
                        .as_ref()
                        .map_or((row, col), |selection| selection.active().anchor)
                });
                self.grid_select_cell((new_row, new_col), anchor, cx);
                cx.stop_propagation();
            }
            "delete" if !keystroke.modifiers.alt => {
                self.set_selection_null(cx);
                cx.stop_propagation();
            }
            "enter" => {
                self.begin_edit((row, col), None, window, cx);
                cx.stop_propagation();
            }
            _ => {
                if let Some(text) = keystroke.key_char.as_ref()
                    && let Some(character) = text.chars().next()
                    && !character.is_control()
                {
                    self.begin_edit((row, col), Some(character), window, cx);
                    // Consume the keystroke so the platform does not also emit a `WM_CHAR`
                    // for the character that seeded the edit.
                    cx.stop_propagation();
                }
            }
        }
    }

    pub(super) fn undo_edit(&mut self, cx: &mut Context<'_, Self>) {
        let Some(action) = self.state.undo.pop() else {
            return;
        };
        let inverse = self.apply_edit_action(action);
        self.state.redo.push(inverse);
        cx.notify();
    }

    pub(super) fn redo_edit(&mut self, cx: &mut Context<'_, Self>) {
        let Some(action) = self.state.redo.pop() else {
            return;
        };
        let inverse = self.apply_edit_action(action);
        self.state.undo.push(inverse);
        cx.notify();
    }

    /// Apply one undo/redo action to the pending edits and return the inverse action, so the
    /// opposite direction can replay it.
    fn apply_edit_action(&mut self, action: EditAction) -> EditAction {
        let mut inverse: EditAction = Vec::with_capacity(action.len());
        for ((row, col), previous) in action {
            let current = self.state.edits.get(&(row, col)).cloned();
            inverse.push(((row, col), current));
            match previous {
                Some(value) => {
                    self.state.edits.insert((row, col), value);
                }
                None => {
                    self.state.edits.remove(&(row, col));
                }
            }
        }
        inverse
    }

    /// Select every displayed cell (Ctrl+A), like Navicat's "select all records".
    pub(super) fn select_all_cells(&mut self, cx: &mut Context<'_, Self>) {
        let rows = self.display_row_count();
        let cols = self.display_column_count();
        if rows == 0 || cols == 0 {
            return;
        }
        self.state.selection = Some(CellSelection::single((0, 0), (rows - 1, cols - 1)));
        self.cell_press = None;
        self.selecting_cells = false;
        cx.notify();
    }

    pub(super) fn set_selection_null(&mut self, cx: &mut Context<'_, Self>) {
        let cells = if self.record_view.is_some() {
            self.effective_logical_selection()
                .map(|selection| selection.cells())
                .unwrap_or_default()
        } else {
            self.state
                .selection
                .as_ref()
                .map(|selection| selection.cells())
                .unwrap_or_default()
        };
        self.set_cells_null(cells, cx);
    }

    /// Stage SQL `NULL` into every logical cell in `cells` (one undo step).
    pub(super) fn set_cells_null(
        &mut self,
        cells: Vec<(usize, usize)>,
        cx: &mut Context<'_, Self>,
    ) {
        if cells.is_empty() {
            return;
        }
        let mut action = Vec::new();
        for (row, col) in cells {
            if col >= self.state.visible_columns {
                continue;
            }
            if self
                .state
                .columns
                .get(col)
                .is_some_and(|column| column.generated)
            {
                continue;
            }
            let origin = self.row_at(row);
            if let Some(GridRow::Insert(index)) = origin {
                // Pending insert rows have no undo stack: clearing just stages an explicit NULL.
                if let Some(insert) = self.inserts.get_mut(index)
                    && insert.values.get(&col) != Some(&None)
                {
                    insert.values.insert(col, None);
                }
                continue;
            }
            let Some(GridRow::Data(row)) = origin else {
                continue;
            };
            if !self.state.edits.contains_key(&(row, col))
                && self
                    .state
                    .rows
                    .get(row)
                    .and_then(|values| values.get(self.state.source_col(col)))
                    .is_some_and(|cell| matches!(cell, CellValue::Null))
            {
                continue;
            }
            let previous = self.state.edits.get(&(row, col)).cloned();
            if previous == Some(None) {
                continue;
            }
            action.push(((row, col), previous));
            self.state.edits.insert((row, col), None);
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

    /// Whether the cell is a boolean checkbox a single click can toggle. DBeaver's toggle applies
    /// to every cell of a BOOLEAN attribute, including SQL NULL (NULL → true), so the column's
    /// type decides rather than the value the engine handed over. Both the "show booleans as
    /// checkboxes" and "click toggles boolean" switches gate it (`isShowAsCheckbox` +
    /// `RESULT_SET_CLICK_TOGGLE_BOOLEAN` in `SpreadsheetPresentation.navigateLink`).
    pub(super) fn is_bool_cell(&self, row: usize, col: usize, cx: &Context<'_, Self>) -> bool {
        if !self.state.editable || col >= self.state.visible_columns {
            return false;
        }
        if !matches!(self.row_at(row), Some(GridRow::Data(_))) {
            return false;
        }
        let prefs = self.presentation_prefs(cx);
        prefs.show_boolean_as_checkbox
            && prefs.click_toggle_boolean
            && self
                .state
                .columns
                .get(col)
                .is_some_and(|column| !column.generated && is_boolean_data_type(&column.data_type))
    }

    /// A double click on a cell, following DBeaver's `DoubleClickBehavior` preference. `cell` is
    /// the logical `(row, col)` already selected by the click.
    pub(super) fn apply_cell_double_click(
        &mut self,
        cell: (usize, usize),
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match self.presentation_prefs(cx).double_click_behavior {
            dbear_config::GridDoubleClickBehavior::None => {}
            dbear_config::GridDoubleClickBehavior::Editor => {
                self.open_value_editor(window, cx);
            }
            dbear_config::GridDoubleClickBehavior::InlineEditor => {
                self.begin_edit(cell, None, window, cx);
            }
            dbear_config::GridDoubleClickBehavior::CopyValue => {
                self.copy_selection(cx);
            }
            dbear_config::GridDoubleClickBehavior::CopyPasteValue => {
                // DBeaver copies the selection and reflects the text into the current cell; query
                // results paste a SQL literal into their editor, and without a reflector the
                // value is edited inline.
                self.copy_selection(cx);
                self.begin_edit(cell, None, window, cx);
            }
        }
    }

    /// Click a boolean cell: cycle its value true → false → NULL (when the column is nullable)
    /// → true, like DBeaver's checkbox toggle. The change stages like an edit (undoable, saved by
    /// leaving the row or with 保存), and auto-save writes it right away when enabled.
    pub(super) fn toggle_bool_cell(&mut self, cell: (usize, usize), cx: &mut Context<'_, Self>) {
        let (row, col) = cell;
        if !self.state.editable || col >= self.state.visible_columns {
            return;
        }
        if self
            .state
            .columns
            .get(col)
            .is_some_and(|column| column.generated)
        {
            return;
        }
        let Some(GridRow::Data(data)) = self.row_at(row) else {
            return;
        };
        let source = self.state.source_col(col);
        let Some(cell_value) = self
            .state
            .rows
            .get(data)
            .and_then(|values| values.get(source))
        else {
            return;
        };
        let data_type = self
            .state
            .columns
            .get(col)
            .map(|column| column.data_type.to_lowercase())
            .unwrap_or_default();
        // Booleans bind as true/false (Postgres rejects 1/0 for `boolean`), bit-like columns and
        // SQLite's declared BOOLEAN (stored as integer 1/0) as 1/0 (SQL Server's `bit` has no
        // boolean literal in a parameter binding).
        let native_bool =
            data_type.contains("bool") && !matches!(self.state.dialect, DriverDialect::Sqlite);
        let on = if native_bool { "true" } else { "1" };
        let off = if native_bool { "false" } else { "0" };
        let nullable = self
            .state
            .columns
            .get(col)
            .map(|column| column.nullable)
            .unwrap_or(false);
        // DBeaver's toggleBooleanValue reads the model's current value (staged toggles included):
        // true → false → NULL (when nullable) → true.
        let previous = self.state.edits.get(&(row, col)).cloned();
        let is_on = |text: &str| {
            text == on
                || text.eq_ignore_ascii_case("true")
                || text.eq_ignore_ascii_case("t")
                || text == "1"
        };
        let current = match &previous {
            Some(Some(text)) => Some(is_on(text)),
            Some(None) => None,
            None => match cell_value {
                CellValue::Bool(value) => Some(*value),
                CellValue::Int(value) => Some(*value != 0),
                CellValue::Uint(value) => Some(*value != 0),
                CellValue::Float(value) => Some(*value != 0.0),
                CellValue::Text(text) => Some(is_on(text)),
                CellValue::Null | CellValue::Bytes(_) => None,
            },
        };
        let desired = match current {
            Some(true) => Some(off.to_string()),
            Some(false) if nullable => None,
            Some(false) => Some(on.to_string()),
            // NULL (and anything the engine handed over as text) steps to true first.
            None => Some(on.to_string()),
        };
        let original = match &previous {
            Some(value) => value.clone(),
            None => match cell_value {
                CellValue::Null => None,
                cell => Some(cell.as_edit_string()),
            },
        };
        if original == desired {
            return;
        }
        self.state.redo.clear();
        self.state.undo.push(vec![((row, col), previous)]);
        if self.state.undo.len() > 256 {
            self.state.undo.remove(0);
        }
        self.state.edits.insert((row, col), desired);
        // DBeaver's checkbox stages like any other edit; the write happens on 保存.
        cx.notify();
    }

    pub(super) fn begin_edit(
        &mut self,
        cell: (usize, usize),
        initial: Option<char>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let (row, col) = cell;
        if row >= self.display_row_count() || col >= self.state.visible_columns {
            return;
        }
        // Expanded complex child rows are display-only sub-values; they never open an editor.
        if matches!(self.row_at(row), Some(GridRow::ComplexChild { .. })) {
            return;
        }
        // A row staged for deletion cannot be edited: the row is going away on Save, so an edit
        // would be invisible work (the staged edits were already dropped when it was marked).
        if matches!(self.row_at(row), Some(GridRow::Data(data)) if self.state.deletes.contains(&data))
        {
            return;
        }
        // A generated (virtual/computed) column is computed by the engine and can never be
        // written: opening its editor is read-only so the value can still be read and copied,
        // but typing does nothing.
        let generated = self
            .state
            .columns
            .get(col)
            .is_some_and(|column| column.generated);
        if generated && initial.is_some() {
            return;
        }
        // A read-only grid has no edit mode, but its cells still have to be readable and
        // copyable: the explicit edit gesture (double-click / Enter) opens the value in a
        // read-only in-place field, where a substring can be selected and copied. Typing a
        // character keeps doing nothing there, exactly as before.
        let readonly = !self.state.editable || generated;
        if readonly && initial.is_some() {
            return;
        }
        let value = self
            .staged_value(row, col)
            .cloned()
            .flatten()
            .unwrap_or_else(|| match self.row_at(row) {
                Some(GridRow::Data(data)) => self.state.rows[data]
                    .get(self.state.source_col(col))
                    .map(|cell| cell.as_edit_string())
                    .unwrap_or_default(),
                Some(GridRow::Insert(index)) if !self.inserts[index].values.contains_key(&col) => {
                    self.new_row_prefill(col)
                }
                _ => String::new(),
            });
        let cells = if readonly || self.record_view.is_some() {
            vec![(row, col)]
        } else {
            self.state
                .selection
                .as_ref()
                .filter(|selection| selection.contains(row, col))
                .map(|selection| selection.cells())
                .unwrap_or_else(|| vec![(row, col)])
        };

        let value = match initial {
            Some(character) => character.to_string(),
            None => value,
        };

        let theme = self.theme;
        let weak = self.self_weak.clone();
        let initial_text = value.clone();
        let input = cx.new(move |cx| {
            TextInput::new(
                theme,
                initial_text,
                TextInputOptions {
                    bare: true,
                    readonly,
                    text_size: Some(12.5),
                    ..Default::default()
                },
                cx,
            )
            .on_change(Rc::new({
                let weak = weak.clone();
                move |text, _window, cx| {
                    let _ = weak.update(cx, |grid, cx| grid.cell_editor_changed(text, cx));
                }
            }))
            .on_submit(Rc::new({
                let weak = weak.clone();
                move |_window, cx| {
                    let _ = weak.update(cx, |grid, cx| grid.finish_cell_editor(cx));
                }
            }))
            .on_key(Rc::new({
                let weak = weak.clone();
                move |event: &KeyDownEvent,
                      window: &mut Window,
                      cx: &mut Context<'_, TextInput>|
                      -> bool {
                    if event.keystroke.key == "enter"
                        && !event.keystroke.modifiers.control
                        && !event.keystroke.modifiers.platform
                    {
                        let shift = event.keystroke.modifiers.shift;
                        let mut handled = false;
                        let _ = weak.update(cx, |grid, cx| {
                            if grid.presentation_prefs(cx).inline_enter {
                                grid.cell_editor_inline_enter(shift, window, cx);
                                handled = true;
                            }
                        });
                        return handled;
                    }
                    false
                }
            }))
            .on_cancel(Rc::new({
                let weak = weak.clone();
                move |window, cx| {
                    let _ = weak.update(cx, |grid, cx| grid.cell_editor_escape(window, cx));
                }
            }))
        });
        let focus = input.read(cx).focus_handle();
        input.update(cx, |input, cx| input.set_padding_left(0.0, cx));
        self.cell_editor_blur_subscription =
            Some(cx.on_blur(&focus, window, |this, _window, cx| {
                // While the date/time picker is open focus may sit in its `TimeField`; losing the
                // editor's focus then is not "leaving the edit", so do not auto-commit. The picker
                // commits or cancels explicitly (and clicking another cell commits through
                // `grid_mouse_down`).
                if this.cell_editor.is_some()
                    && this.date_picker.is_none()
                    && this.enum_menu.is_none()
                {
                    this.finish_cell_editor(cx);
                }
            }));
        self.cell_editor = Some(CellEditor {
            row,
            col,
            cells_set: std::sync::Arc::new(cells.iter().copied().collect()),
            cells,
            value: value.clone(),
            readonly,
            input,
        });
        self.cell_editor_focus_pending = true;
        // The column defaults and ENUM members come from the table's schema, loaded once.
        if !readonly {
            self.ensure_new_row_columns(cx);
        }
        window.focus(&focus, cx);
        // A temporal cell's picker opens only from its "…" button (see `toggle_date_picker`), not
        // automatically when the editor appears.
        cx.notify();
    }

    /// Mirror the editor's text so the multi-cell preview and the eventual commit see it.
    fn cell_editor_changed(&mut self, text: &str, cx: &mut Context<'_, Self>) {
        if let Some(editor) = self.cell_editor.as_mut() {
            editor.value = text.to_string();
        }
        cx.notify();
    }

    pub(super) fn open_date_picker(
        &mut self,
        row: usize,
        col: usize,
        value: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let has_time =
            temporal_has_time_for_dialect(&self.state.columns[col].data_type, self.state.dialect);
        let base = parse_datetime(value).unwrap_or_else(|| chrono::Local::now().naive_local());
        let date = NaiveDate::from_ymd_opt(base.year(), base.month(), base.day())
            .unwrap_or_else(|| chrono::Local::now().date_naive());
        let calendar = cx.new(|cx| {
            let mut state = CalendarState::new(window, cx);
            state.set_date(picker_date(date), window, cx);
            state
        });
        // `TimePrecision::Second` is the picker's time row; a `date`-only column gets none at all.
        let time_field = if has_time {
            let time = NaiveTime::from_hms_opt(base.hour(), base.minute(), base.second())
                .unwrap_or_default();
            Some(cx.new(|cx| {
                let mut state = TimeFieldState::new(window, cx).precision(TimePrecision::Second);
                state.set_time(picker_time(time), window, cx);
                state
            }))
        } else {
            None
        };
        self.date_picker = Some(DatePicker {
            row,
            col,
            has_time,
            calendar,
            time_field,
        });
        cx.notify();
    }

    /// Toggle the in-place date/time picker for the cell being edited (the cell's "…" button):
    /// open it from the editor's current value, or apply-and-close it when already open.
    pub(super) fn toggle_date_picker(
        &mut self,
        row: usize,
        col: usize,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self
            .date_picker
            .as_ref()
            .is_some_and(|picker| picker.row == row && picker.col == col)
        {
            self.date_picker_ok(window, cx);
            return;
        }
        let Some(value) = self.cell_editor.as_ref().map(|editor| editor.value.clone()) else {
            return;
        };
        self.open_date_picker(row, col, &value, window, cx);
    }

    /// Rewrite the cell editor's text from the current date picker state.
    pub(super) fn sync_date_picker_to_editor(&mut self, cx: &mut Context<'_, Self>) {
        let Some(picker) = self.date_picker.as_ref() else {
            return;
        };
        let Some(date) = picker.calendar.read(cx).date().start() else {
            return;
        };
        let value = if picker.has_time {
            let time = picker
                .time_field
                .as_ref()
                .map(|field| field.read(cx).time())
                .unwrap_or_default();
            format!(
                "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                date.year(),
                date.month(),
                date.day(),
                time.hour(),
                time.minute(),
                time.second()
            )
        } else {
            format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day())
        };
        if let Some(editor) = self.cell_editor.as_mut() {
            editor.value = value.clone();
            let input = editor.input.clone();
            input.update(cx, |input, cx| input.set_text(value, cx));
        }
    }

    /// Leave the in-place editor (Enter, focus moving away): the value is staged, not saved.
    /// Like Navicat, a row's changes are saved only when the row is left (Up / Down, a click on
    /// another row; see `save_row_on_leave`) or with Save, so Enter and Tab can be used to go on
    /// changing other cells of the same row first.
    pub(super) fn finish_cell_editor(&mut self, cx: &mut Context<'_, Self>) {
        // Enter with the ENUM list open picks the highlighted member, then leaves editing.
        if let Some((_, _, highlight)) = self.enum_menu {
            self.enum_menu_pick(highlight, cx);
        }
        self.commit_editor(cx);
    }

    /// The members of an `ENUM` column (display column `col`), once the schema is loaded.
    pub(super) fn column_members(&self, col: usize) -> &[String] {
        self.new_row_column(col)
            .map(|column| column.members.as_slice())
            .unwrap_or(&[])
    }

    /// Open or close the ENUM list of the cell being edited (its "▾" button, Alt+Down, F4). The
    /// highlight starts on the member the cell holds.
    pub(super) fn toggle_enum_menu(&mut self, cx: &mut Context<'_, Self>) {
        if self.enum_menu.take().is_some() {
            cx.notify();
            return;
        }
        let Some(editor) = self.cell_editor.as_ref().filter(|editor| !editor.readonly) else {
            return;
        };
        let members = self.column_members(editor.col);
        if members.is_empty() {
            return;
        }
        let highlight = members
            .iter()
            .position(|member| *member == editor.value)
            .unwrap_or(0);
        self.enum_menu = Some((editor.row, editor.col, highlight));
        cx.notify();
    }

    /// Put ENUM member `index` into the cell editor and close the list.
    pub(super) fn enum_menu_pick(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        let Some((_, col, _)) = self.enum_menu.take() else {
            return;
        };
        let Some(value) = self.column_members(col).get(index).cloned() else {
            return;
        };
        if let Some(editor) = self.cell_editor.as_mut() {
            editor.value = value.clone();
            let input = editor.input.clone();
            input.update(cx, |input, cx| input.set_text(value, cx));
        }
        cx.notify();
    }

    /// Esc in a cell editor: close the ENUM list if it is open, otherwise leave editing without
    /// keeping the typed text.
    pub(super) fn cell_editor_escape(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.enum_menu.take().is_some() {
            cx.notify();
            return;
        }
        self.cancel_editor(cx);
        // The editor owned the keyboard; hand it back so grid shortcuts keep working after Esc.
        window.focus(&self.focus, cx);
    }

    pub(super) fn commit_editor(&mut self, cx: &mut Context<'_, Self>) {
        self.cell_editor_blur_subscription = None;
        // The calendar is an absolute overlay: it must not outlive the editor, or it keeps
        // floating over (and swallowing clicks aimed at) the rows.
        self.date_picker = None;
        self.enum_menu = None;
        let Some(editor) = self.cell_editor.take() else {
            return;
        };
        if editor.readonly {
            // A read-only viewer has nothing to stage; closing it must leave the page untouched.
            cx.notify();
            return;
        }
        let mut action = Vec::new();
        for (row, col) in editor.cells {
            if col >= self.state.visible_columns
                || !self
                    .state
                    .columns
                    .get(col)
                    .is_some_and(|column| !column.generated)
            {
                continue;
            }
            match self.row_at(row) {
                Some(GridRow::Insert(index)) => {
                    // Stage into the pending insert row instead of the existing-row edit map.
                    self.stage_insert_text(index, col, &editor.value);
                }
                Some(GridRow::Data(row)) => {
                    let previous = self.state.edits.get(&(row, col)).cloned();
                    let original = match &previous {
                        Some(value) => value.clone(),
                        None => match self
                            .state
                            .rows
                            .get(row)
                            .and_then(|values| values.get(self.state.source_col(col)))
                        {
                            Some(CellValue::Null) | None => None,
                            Some(cell) => Some(cell.as_edit_string()),
                        },
                    };
                    let desired = if editor.value.is_empty() && original.is_none() {
                        None
                    } else {
                        Some(editor.value.clone())
                    };
                    if original == desired {
                        continue;
                    }
                    action.push(((row, col), previous));
                    self.state.edits.insert((row, col), desired);
                }
                Some(GridRow::ComplexChild { .. }) | None => continue,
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

    /// Stage `text` into pending insert row `index`'s column `col`, as an editor commit does: a
    /// default the editor started with and that was left unchanged keeps the row "untouched"
    /// (the server applies it anyway, and Up removes an untouched row), an emptied field that had
    /// no value goes back to untouched, and an emptied field that had one becomes an explicit
    /// `NULL`. Returns whether the row's value changed.
    pub(super) fn stage_insert_text(&mut self, index: usize, col: usize, text: &str) -> bool {
        let prefill = self.new_row_prefill(col);
        let Some(insert) = self.inserts.get_mut(index) else {
            return false;
        };
        let previous = insert.values.get(&col).cloned();
        if previous.is_none() && !prefill.is_empty() && text == prefill {
            return false;
        }
        let staged = if text.is_empty() && previous.is_none() {
            None
        } else if text.is_empty() {
            Some(None)
        } else {
            Some(Some(text.to_string()))
        };
        if previous == staged {
            return false;
        }
        match staged {
            Some(value) => {
                insert.values.insert(col, value);
            }
            None => {
                insert.values.remove(&col);
            }
        }
        true
    }

    /// Tab in a cell editor: stage the current value and open the editor on the next (or, with
    /// Shift, previous) cell, wrapping to the following/previous row. The value is left pending
    /// rather than auto-committed so a whole row's edits are saved together with the checkmark.
    pub(super) fn cell_editor_tab(
        &mut self,
        backwards: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(editor) = self.cell_editor.as_ref() else {
            return;
        };
        let (row, col) = (editor.row, editor.col);
        self.commit_editor(cx);
        if self.record_view.is_some() {
            self.record_editor_tab(row, col, backwards, window, cx);
            return;
        }

        let column_count = self.state.visible_columns;
        let row_count = self.display_row_count();
        if column_count == 0 || row_count == 0 {
            return;
        }

        let (next_row, next_col) = if backwards {
            if col > 0 {
                (row, col - 1)
            } else if row > 0 {
                (row - 1, column_count - 1)
            } else {
                (row, col)
            }
        } else if col + 1 < column_count {
            (row, col + 1)
        } else if row + 1 < row_count {
            (row + 1, 0)
        } else {
            (row, col)
        };

        // Tab never saves, not even when it wraps to the next row: it is how the user moves on to
        // the next cells to change. Only leaving the row with Up / Down or a click saves.
        // Move the selection (no new editor, like Excel); focus returns to the grid so the keys
        // keep working.
        self.grid_select_cell((next_row, next_col), None, cx);
        window.focus(&self.focus, cx);
    }

    /// Arrow in a cell editor: stage the current value and move the editor to the adjacent cell
    /// (`d_row`/`d_col` are a single step). Left/right reach here only when the caret is already at
    /// the text edge, so ordinary caret movement is preserved; up/down always move vertically.
    pub(super) fn cell_editor_move(
        &mut self,
        d_row: isize,
        d_col: isize,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(editor) = self.cell_editor.as_ref() else {
            return;
        };
        let (row, col) = (editor.row, editor.col);
        // With the ENUM list open, Up / Down walk its members instead of leaving the cell.
        if let Some((menu_row, menu_col, highlight)) = self.enum_menu
            && d_row != 0
        {
            let count = self.column_members(menu_col).len().max(1);
            let next = if d_row > 0 {
                (highlight + 1).min(count - 1)
            } else {
                highlight.saturating_sub(1)
            };
            self.enum_menu = Some((menu_row, menu_col, next));
            cx.notify();
            return;
        }
        self.commit_editor(cx);
        if self.record_view.is_some() {
            self.record_editor_move(row, col, d_row, d_col, window, cx);
            return;
        }
        // Up / Down leave the row: its changes are saved, Down on the last row opens a new one,
        // and a new row that is left is saved or (untouched) removed.
        if d_row != 0 && self.leave_row_vertically(row, col, d_row > 0, cx) {
            window.focus(&self.focus, cx);
            cx.notify();
            return;
        }

        let column_count = self.state.visible_columns;
        let row_count = self.display_row_count();
        if column_count == 0 || row_count == 0 {
            return;
        }
        let next_row = (row as isize + d_row).clamp(0, row_count as isize - 1) as usize;
        let next_col = (col as isize + d_col).clamp(0, column_count as isize - 1) as usize;
        // Save and move the selection (no new editor); at the grid edge it stays put. Either way
        // focus returns to the grid, so the keys keep working.
        self.grid_select_cell((next_row, next_col), None, cx);
        window.focus(&self.focus, cx);
    }

    /// Enter in an inline editor when 表格 → 内联编辑回车移动 is on (DBeaver's
    /// `RESULT_SET_INLINE_ENTER`): commit the value, move Down (Shift+Enter: Right) and open the
    /// editor on the next cell so a whole row/column can be typed without leaving edit mode.
    pub(super) fn cell_editor_inline_enter(
        &mut self,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(editor) = self.cell_editor.as_ref() else {
            return;
        };
        let (row, col) = (editor.row, editor.col);
        self.commit_editor(cx);
        if self.record_view.is_some() {
            window.focus(&self.focus, cx);
            cx.notify();
            return;
        }
        let column_count = self.state.visible_columns;
        let row_count = self.display_row_count();
        if column_count == 0 || row_count == 0 {
            window.focus(&self.focus, cx);
            cx.notify();
            return;
        }
        let (next_row, next_col) = if shift {
            (row, (col + 1).min(column_count - 1))
        } else {
            ((row + 1).min(row_count - 1), col)
        };
        self.grid_select_cell((next_row, next_col), None, cx);
        self.begin_edit((next_row, next_col), None, window, cx);
    }

    pub(super) fn cancel_editor(&mut self, cx: &mut Context<'_, Self>) {
        self.enum_menu = None;
        self.cell_editor = None;
        self.cell_editor_blur_subscription = None;
        self.date_picker = None;
        cx.notify();
    }

    /// Stage a value typed into the info pane's row form. The rules match the in-place cell
    /// editor: an empty field on a `NULL` cell stages nothing, otherwise it becomes an empty
    /// string; a value that matches the page's own value drops the staged edit instead of keeping
    /// a no-op. The edit is keyed by display column, so it shows up in the grid cell too.
    ///
    /// `notify` is `false` for a plain keystroke: repainting the grid (which clones its page) and
    /// the form pane on every character is what made form typing lag. The first/last change of a
    /// run still repaints (an edit appears or disappears), and leaving the field repaints again
    /// through [`Self::form_field_committed`].
    pub(super) fn stage_form_edit(
        &mut self,
        row: usize,
        col: usize,
        text: &str,
        notify: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.state.editable || row >= self.state.rows.len() || col >= self.state.visible_columns
        {
            return;
        }
        if self
            .state
            .columns
            .get(col)
            .is_some_and(|column| column.generated)
        {
            return;
        }
        let previous = self.state.edits.get(&(row, col)).cloned();
        let original = match self
            .state
            .rows
            .get(row)
            .and_then(|values| values.get(self.state.source_col(col)))
        {
            Some(CellValue::Null) | None => None,
            Some(cell) => Some(cell.as_edit_string()),
        };
        let desired = if text.is_empty() && original.is_none() {
            None
        } else {
            Some(text.to_string())
        };
        if original == desired {
            if previous.is_some() {
                self.state.edits.remove(&(row, col));
                cx.notify();
            }
            return;
        }
        if previous == Some(desired.clone()) {
            return;
        }
        let structural = previous.is_none();
        self.push_form_undo(row, col, previous);
        self.state.edits.insert((row, col), desired);
        self.state.redo.clear();
        if notify || structural {
            cx.notify();
        }
    }

    /// A row-form field lost focus: repaint once so the grid cell behind it shows the final staged
    /// value (the keystrokes themselves stage without notifying).
    pub(super) fn form_field_committed(&mut self, cx: &mut Context<'_, Self>) {
        cx.notify();
    }

    /// Whether the grid has staged edits or pending inserts that Save would write. The row form's
    /// header uses it to colour ✓ / ✕ only while there is something to save or discard.
    pub(super) fn has_pending_changes(&self) -> bool {
        !self.state.edits.is_empty()
            || !self.inserts.is_empty()
            || !self.state.document_edits.is_empty()
    }

    /// The page's own text for a row-form field, ignoring any staged edit. Escape puts this back
    /// into the field after dropping the edit.
    pub(super) fn form_original_text(&self, row: usize, col: usize) -> String {
        self.state
            .rows
            .get(row)
            .and_then(|values| values.get(self.state.source_col(col)))
            .map(|cell| cell.as_edit_string())
            .unwrap_or_default()
    }

    /// Record the first edit of a continuous run on one cell, so one Ctrl+Z restores the value
    /// the run started from instead of stepping through every keystroke.
    fn push_form_undo(&mut self, row: usize, col: usize, previous: Option<Option<String>>) {
        if let Some(last) = self.state.undo.last()
            && last.len() == 1
            && last[0].0 == (row, col)
        {
            return;
        }
        self.state.undo.push(vec![((row, col), previous)]);
        if self.state.undo.len() > 256 {
            self.state.undo.remove(0);
        }
    }

    /// Drop one field's staged value (Escape in the row form), leaving every other pending edit
    /// alone.
    pub(super) fn cancel_form_edit(&mut self, row: usize, col: usize, cx: &mut Context<'_, Self>) {
        if self.state.edits.remove(&(row, col)).is_some() {
            cx.notify();
        }
    }

    /// Enter in the row form: write the pending edits. Nothing pending (the user just opened a
    /// form and pressed Enter) saves nothing and shows no toast.
    pub(super) fn submit_form(&mut self, cx: &mut Context<'_, Self>) {
        if !self.state.edits.is_empty() || !self.inserts.is_empty() {
            self.save_grid(cx);
        }
    }
}

/// A table-grid keyboard jump (keymap commands; the arrow keys stay on `grid_key`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GridJump {
    PageUp,
    PageDown,
    RowStart,
    RowEnd,
    First,
    Last,
    Next,
    Prev,
}

/// Whether a key event is DBeaver's LightGrid expand (`+` / `=` / keypad add) or collapse (`-` /
/// keypad subtract) gesture: `Some(true)` for expand, `Some(false)` for collapse.
pub(super) fn plus_minus_key(keystroke: &Keystroke) -> Option<bool> {
    let key = keystroke.key.as_str();
    let ch = keystroke
        .key_char
        .as_deref()
        .and_then(|text| text.chars().next());
    if matches!(ch, Some('+') | Some('=')) || matches!(key, "+" | "=" | "plus" | "kp_add" | "add") {
        Some(true)
    } else if matches!(ch, Some('-')) || matches!(key, "-" | "minus" | "kp_subtract" | "subtract") {
        Some(false)
    } else {
        None
    }
}

/// Where `jump` takes the cursor at `(row, col)` in a `rows` x `cols` grid, paging by `page` rows.
/// Next / Prev walk the cells row by row (Tab / Shift+Tab, wrapping onto the neighbouring row) and
/// stop at the first / last cell.
pub(super) fn grid_jump_target(
    (row, col): (usize, usize),
    rows: usize,
    cols: usize,
    jump: GridJump,
    page: usize,
) -> (usize, usize) {
    let (last_row, last_col) = (rows.saturating_sub(1), cols.saturating_sub(1));
    match jump {
        GridJump::PageUp => (row.saturating_sub(page.max(1)), col),
        GridJump::PageDown => ((row + page.max(1)).min(last_row), col),
        GridJump::RowStart => (row, 0),
        GridJump::RowEnd => (row, last_col),
        GridJump::First => (0, 0),
        GridJump::Last => (last_row, last_col),
        GridJump::Next if col < last_col => (row, col + 1),
        GridJump::Next if row < last_row => (row + 1, 0),
        GridJump::Prev if col > 0 => (row, col - 1),
        GridJump::Prev if row > 0 => (row - 1, last_col),
        GridJump::Next | GridJump::Prev => (row, col),
    }
}

impl GridView {
    /// Move the cursor for a keyboard jump (`extend`: Shift, grow the active range instead). Not
    /// while a cell editor or the date picker is open: those own the keys.
    pub(super) fn grid_jump(&mut self, jump: GridJump, extend: bool, cx: &mut Context<'_, Self>) {
        if self.cell_editor.is_some() || self.date_picker.is_some() {
            return;
        }
        if self.record_view.is_some() {
            self.record_jump(jump, extend, cx);
            return;
        }
        let rows = self.display_row_count();
        let cols = self.display_column_count();
        if rows == 0 || cols == 0 {
            return;
        }
        let (cursor, anchor) = match self.state.selection.as_ref() {
            Some(selection) => (selection.active_cursor(), selection.active().anchor),
            None => ((0, 0), (0, 0)),
        };
        let target = grid_jump_target(cursor, rows, cols, jump, self.grid_page_rows());
        self.grid_select_cell(target, extend.then_some(anchor), cx);
    }

    /// Select `cell` (extending from `anchor` when given) and scroll it into view.
    pub(super) fn grid_select_cell(
        &mut self,
        (row, col): (usize, usize),
        anchor: Option<(usize, usize)>,
        cx: &mut Context<'_, Self>,
    ) {
        // An explicit selection supersedes the column whose menu was opened last (F11).
        self.column_menu_index = None;
        self.state.selection = Some(CellSelection::single(
            anchor.unwrap_or((row, col)),
            (row, col),
        ));
        self.list_scroll
            .scroll_to_item(row, ScrollStrategy::Nearest);
        self.reveal_column(col);
        cx.notify();
    }

    /// How many rows one Page Up / Page Down moves: a screenful less one row of context.
    pub(super) fn grid_page_rows(&self) -> usize {
        let height = f32::from(self.hscroll.bounds().size.height);
        ((height / GRID_ROW_HEIGHT).floor() as usize)
            .saturating_sub(2)
            .max(1)
    }

    /// Scroll horizontally so column `col` is fully visible.
    pub(super) fn reveal_column(&mut self, col: usize) {
        let split = self.frozen_split();
        if col < split {
            // The frozen block never pans away.
            return;
        }
        let frozen_width = self.frozen_width();
        let visible = self.state.visible_columns.min(self.state.columns.len());
        let width_of = |column: usize| -> f32 {
            if column < visible {
                self.state
                    .column_widths
                    .get(column)
                    .copied()
                    .unwrap_or(GRID_COLUMN_WIDTH)
            } else {
                column
                    .checked_sub(visible)
                    .and_then(|index| self.virtual_column_widths.get(index).copied())
                    .unwrap_or(GRID_COLUMN_WIDTH)
            }
        };
        let left = (0..col).map(width_of).sum::<f32>() - frozen_width;
        let right = left + width_of(col);
        let viewport = self.grid_scroll_viewport();
        if viewport <= 0.0 {
            return;
        }
        let shown = self.grid_column_scroll();
        let start = if left < shown {
            left
        } else if right > shown + viewport {
            right - viewport
        } else {
            return;
        };
        let max = self.grid_scroll_max();
        self.set_grid_column_scroll(start.clamp(0.0, max.max(0.0)));
    }
}

/// Whether the pointer moving with `pressed_button` can continue a header drag: only while the
/// left button is still held. A click on a header control (funnel / sort badge) stops mouse-up
/// propagation, so the grid's own mouse-up listener never clears that press; the next plain move
/// must drop it instead of turning the next grid click into a column reorder.
fn header_drag_pressed(pressed_button: Option<MouseButton>) -> bool {
    pressed_button == Some(MouseButton::Left)
}

#[cfg(test)]
mod jump_tests {
    use super::{GridJump, MouseButton, grid_jump_target, header_drag_pressed};

    #[test]
    fn a_released_header_press_never_continues_as_a_drag() {
        assert!(header_drag_pressed(Some(MouseButton::Left)));
        assert!(!header_drag_pressed(None));
        assert!(!header_drag_pressed(Some(MouseButton::Right)));
    }

    #[test]
    fn paging_and_edges() {
        assert_eq!(
            grid_jump_target((5, 2), 100, 4, GridJump::PageDown, 20),
            (25, 2)
        );
        assert_eq!(
            grid_jump_target((95, 2), 100, 4, GridJump::PageDown, 20),
            (99, 2)
        );
        assert_eq!(
            grid_jump_target((5, 2), 100, 4, GridJump::PageUp, 20),
            (0, 2)
        );
        assert_eq!(
            grid_jump_target((5, 2), 100, 4, GridJump::RowStart, 20),
            (5, 0)
        );
        assert_eq!(
            grid_jump_target((5, 2), 100, 4, GridJump::RowEnd, 20),
            (5, 3)
        );
        assert_eq!(
            grid_jump_target((5, 2), 100, 4, GridJump::First, 20),
            (0, 0)
        );
        assert_eq!(
            grid_jump_target((5, 2), 100, 4, GridJump::Last, 20),
            (99, 3)
        );
    }

    #[test]
    fn tab_wraps_across_rows_and_stops_at_the_ends() {
        assert_eq!(grid_jump_target((0, 3), 2, 4, GridJump::Next, 1), (1, 0));
        assert_eq!(grid_jump_target((1, 3), 2, 4, GridJump::Next, 1), (1, 3));
        assert_eq!(grid_jump_target((1, 0), 2, 4, GridJump::Prev, 1), (0, 3));
        assert_eq!(grid_jump_target((0, 0), 2, 4, GridJump::Prev, 1), (0, 0));
    }
}
