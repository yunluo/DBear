use super::grid::{display_of_insert, identity_display_row};
use super::grid_complex::{ComplexPath, display_row_origin};
use super::grid_fetch::make_fetch_size_input;
use super::grid_fields::make_field_filter_search_input;
use super::grid_toolbar::make_filter_expression_input;
use super::grid_value_filter::make_value_filter_search_input;
use super::sidebar::column_type_icon;
use super::*;
use gpui::HitboxBehavior;
use gpui_kit::component::empty::{
    Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle,
};
use gpui_kit::component::{Icon, IconName};
use std::borrow::Cow;

/// A cell's complex-expansion state resolved during the row pre-pass: whether the cell can expand
/// (it holds a non-empty complex value) and whether it is currently expanded.
#[derive(Clone, Copy)]
struct CellComplexState {
    expandable: bool,
    expanded: bool,
}

/// The grid presentation preferences (Options → 表格) the render and interactions read together.
/// One snapshot is taken per frame instead of upgrading the app entity per setting.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct GridPresentationPrefs {
    pub show_odd_rows: bool,
    pub row_batch_size: u32,
    pub highlight_selected_rows: bool,
    pub show_boolean_as_checkbox: bool,
    pub click_toggle_boolean: bool,
    pub right_justify_numbers: bool,
    pub right_justify_datetime: bool,
    pub double_click_behavior: dbear_config::GridDoubleClickBehavior,
    pub inline_enter: bool,
    pub calc_column_width_by_values: bool,
    pub max_column_def_width: u32,
}

impl Default for GridPresentationPrefs {
    fn default() -> Self {
        Self {
            show_odd_rows: true,
            row_batch_size: 1,
            highlight_selected_rows: true,
            show_boolean_as_checkbox: true,
            click_toggle_boolean: true,
            right_justify_numbers: true,
            right_justify_datetime: true,
            double_click_behavior: dbear_config::GridDoubleClickBehavior::InlineEditor,
            inline_enter: false,
            calc_column_width_by_values: false,
            max_column_def_width: 30,
        }
    }
}

/// DBeaver's `BooleanState`: `Some(true)` checked, `Some(false)` unchecked, `None` SQL NULL.
/// Cells whose text does not represent a boolean (a malformed value in a boolean column) return
/// `None` so they keep the ordinary text rendering.
pub(super) fn boolean_style_state(is_null: bool, display: &str) -> Option<Option<bool>> {
    if is_null {
        return Some(None);
    }
    match display {
        "true" | "1" => Some(Some(true)),
        "false" | "0" => Some(Some(false)),
        _ => None,
    }
}

/// The `BooleanStyle` of one state (DBeaver `BooleanStyleSet.getStyle`).
pub(super) fn boolean_value_style(
    styles: &dbear_config::BooleanStyleSettings,
    state: Option<bool>,
) -> &dbear_config::BooleanValueStyle {
    match state {
        Some(true) => &styles.checked,
        Some(false) => &styles.unchecked,
        None => &styles.null,
    }
}

/// The text a boolean state renders in text mode: the configured text, or DBeaver's
/// `BooleanState.getDefaultText()` when that is blank.
pub(super) fn boolean_style_text(
    style: &dbear_config::BooleanValueStyle,
    state: Option<bool>,
) -> String {
    let text = style.text.trim();
    if !text.is_empty() {
        return text.to_string();
    }
    match state {
        Some(true) => "[v]".to_string(),
        Some(false) => "[ ]".to_string(),
        None => "[NULL]".to_string(),
    }
}

/// Parse a `#rrggbb` style colour (DBeaver stores RGB values; DBear's settings hold hex text).
pub(super) fn parse_boolean_style_color(value: &str) -> Option<u32> {
    let hex = value.trim().strip_prefix('#').unwrap_or(value.trim());
    (hex.len() == 6)
        .then(|| u32::from_str_radix(hex, 16).ok())
        .flatten()
}

/// The display columns' derived render inputs, cached across frames. `render` used to rebuild
/// all three every frame — the FK arrow map alone scanned every FK column against every display
/// column (每帧 O(FK×cols²) 字符串比较) and the alignments lowercased every data type again.
pub(super) struct ColumnDerivatives {
    /// Display column names in `state.columns` order (hidden fields included).
    names: Arc<Vec<String>>,
    aligns: Arc<Vec<GridColumnAlign>>,
    /// The alignment preferences the cached `aligns` were derived from: booleans as checkboxes,
    /// right-justify numbers, right-justify datetimes.
    align_prefs: (bool, bool, bool),
    /// Display column -> the first foreign key that uses it (an index into `all_foreign_keys()`'s
    /// order: real keys first, virtual ones after — `navigate_fk_cell` relies on that order).
    fk_map: Arc<BTreeMap<usize, usize>>,
    /// The table's virtual (expression) columns, rendered after the real display columns, with
    /// their parsed trees (`None` where an expression failed to parse — those read NULL).
    vcolumns: Arc<Vec<dbear_config::VirtualColumn>>,
    exprs: Arc<Vec<Option<super::grid_expr::VirtualExpr>>>,
    /// Case-insensitive display-column lookup: the virtual-column evaluator resolves every
    /// column reference through it (it used to scan every display column per reference per row)
    /// and the FK map builder shares it.
    name_index: Arc<ColumnNameIndex>,
    /// The inputs the cache was built from, compared against the live state each frame to detect
    /// changes without re-deriving anything.
    types: Arc<Vec<String>>,
    fks: Vec<dbear_core::ForeignKeyDef>,
    virtual_structure: GridVirtualStructure,
    /// The raw complex metadata the resolved `complex` cache was built from (compared against
    /// `state.columns` each frame).
    complex_meta: Vec<Option<dbear_core::ComplexType>>,
    /// Display column -> resolved complex type (driver metadata or inferred `[]` array).
    complex: Arc<Vec<Option<dbear_core::ComplexType>>>,
}

impl ColumnDerivatives {
    /// The parsed expression of virtual column `index` when it parsed cleanly.
    pub(super) fn virtual_expr(&self, index: usize) -> Option<&super::grid_expr::VirtualExpr> {
        self.exprs.get(index)?.as_ref()
    }

    /// Whether this derivative cache was built for the given virtual structure.
    pub(super) fn matches_structure(&self, structure: &GridVirtualStructure) -> bool {
        self.virtual_structure == *structure
    }

    /// Whether display column `col` carries a foreign key (its cells reserve room for the
    /// reference hint arrow).
    pub(super) fn has_fk(&self, col: usize) -> bool {
        self.fk_map.contains_key(&col)
    }

    /// The first display index whose column name matches `name` case-insensitively (using the
    /// cached lookup built alongside the display columns).
    pub(super) fn column_index(&self, name: &str) -> Option<usize> {
        self.name_index.get(name)
    }
}

/// Case-insensitive ASCII lookup of a display column name to its first display index. Matches
/// `position(|candidate| candidate.eq_ignore_ascii_case(name))` exactly, but without scanning the
/// columns or allocating a lowercased key on each lookup.
pub(super) struct ColumnNameIndex {
    /// Lowercase-ASCII FNV-1a hash of a name -> display indices in display order. Hash collisions
    /// keep every candidate so the lookup verifies against the real name and preserves the
    /// first-match order.
    buckets: std::collections::HashMap<u64, Vec<usize>>,
    names: Arc<Vec<String>>,
}

impl ColumnNameIndex {
    pub(super) fn new(names: Arc<Vec<String>>) -> Self {
        let mut buckets: std::collections::HashMap<u64, Vec<usize>> =
            std::collections::HashMap::with_capacity(names.len());
        for (index, name) in names.iter().enumerate() {
            buckets
                .entry(ascii_lower_hash(name))
                .or_default()
                .push(index);
        }
        Self { buckets, names }
    }

    pub(super) fn get(&self, name: &str) -> Option<usize> {
        let bucket = self.buckets.get(&ascii_lower_hash(name))?;
        bucket
            .iter()
            .copied()
            .find(|&index| self.names[index].eq_ignore_ascii_case(name))
    }
}

/// FNV-1a over the ASCII-lowercased bytes: names that compare equal under
/// `eq_ignore_ascii_case` hash equal, and the lookup needs no temporary string.
fn ascii_lower_hash(name: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in name.bytes() {
        hash ^= u64::from(byte.to_ascii_lowercase());
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Map each old display column position to its position in the new display order (both orders
/// index the table's natural columns). `None` when the two orders do not describe the same set.
fn column_position_remap(old_order: &[usize], new_order: &[usize]) -> Option<Vec<usize>> {
    if old_order.len() != new_order.len() {
        return None;
    }
    old_order
        .iter()
        .map(|source| new_order.iter().position(|candidate| candidate == source))
        .collect()
}

impl GridView {
    /// Re-project the field layout and drop the render derivative cache, which is keyed on the
    /// previous display column order.
    ///
    /// Column-indexed state (staged edits, pending inserts, undo/redo, selection, expanded complex
    /// cells) follows the old display column through the permutation, so freezing, hiding or
    /// reordering columns can never make Save write an edit into a different field.
    pub(super) fn reproject_fields(&mut self) {
        let old_order = self.state.column_order.clone();
        self.state.reproject_fields();
        let remap = column_position_remap(&old_order, &self.state.column_order);
        if let Some(remap) = remap
            && remap.iter().enumerate().any(|(old, &new)| old != new)
        {
            let map_col = |col: usize| remap.get(col).copied().unwrap_or(col);
            let visible = self.state.visible_columns.min(self.state.columns.len());
            let map_display = |col: usize| map_col(col).min(visible.saturating_sub(1));
            let old_edits = std::mem::take(&mut self.state.edits);
            self.state.edits = old_edits
                .into_iter()
                .map(|((row, col), value)| ((row, map_col(col)), value))
                .collect();
            for action in self.state.undo.iter_mut().chain(self.state.redo.iter_mut()) {
                for ((_, col), _) in action.iter_mut() {
                    *col = map_col(*col);
                }
            }
            if let Some(selection) = self.state.selection.as_mut() {
                for range in &mut selection.ranges {
                    range.anchor.1 = map_display(range.anchor.1);
                    range.cursor.1 = map_display(range.cursor.1);
                }
            }
            for insert in &mut self.inserts {
                let old_values = std::mem::take(&mut insert.values);
                insert.values = old_values
                    .into_iter()
                    .map(|(col, value)| (map_col(col), value))
                    .collect();
            }
            let old_expanded = std::mem::take(&mut self.complex_expanded);
            self.complex_expanded = old_expanded
                .into_iter()
                .map(|(row, cells)| {
                    (
                        row,
                        cells
                            .into_iter()
                            .map(|(col, path)| (map_col(col), path))
                            .collect(),
                    )
                })
                .collect();
            self.open_row_after_save = self.open_row_after_save.map(map_display);
            self.hover_cell = self.hover_cell.map(|(row, col)| (row, map_display(col)));
            self.sort_hover = self.sort_hover.map(map_display);
            self.column_menu_index = self.column_menu_index.map(map_display);
            self.value_filter_column_index = self.value_filter_column_index.map(map_display);
            self.cell_click_cell = self
                .cell_click_cell
                .map(|(row, col)| (row, map_display(col)));
            self.find_scoped = self.find_scoped.map(|(row, col)| (row, map_display(col)));
            self.find_origin = self.find_origin.map(|(row, col)| (row, map_display(col)));
            self.find_original_selection = None;
            // Editors hold their own row/column addresses; close them rather than retargeting a
            // partially typed value onto another field.
            self.cell_editor = None;
            self.cell_editor_blur_subscription = None;
            self.date_picker = None;
            self.enum_menu = None;
            self.fill_drag = None;
            self.column_resize = None;
            self.detach_value_editor();
            self.cell_press = None;
            self.complex_cache.borrow_mut().clear();
        }
        self.column_derivatives = None;
    }

    /// Drop the cached column derivatives after replacing the grid's columns/rows.
    pub(super) fn invalidate_column_derivatives(&mut self) {
        self.column_derivatives = None;
    }

    /// The key-value detail header above the grid: type badge, key name, type, TTL and memory.
    /// Shown only for a Redis key (a SQL table grid has no `key_status`).
    fn render_key_header(&self, theme: Theme) -> AnyElement {
        let Some(status) = self.state.key_status.as_ref() else {
            return div().into_any_element();
        };
        let kind = status.engine.clone().unwrap_or_default();
        let ttl = match status.ttl {
            Some(-1) => t!("redis.key.persist").to_string(),
            Some(ttl) => ttl.to_string(),
            None => String::new(),
        };
        let memory = status.data_length.map(human_size).unwrap_or_default();
        let mut header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .h(px(34.0))
            .flex_none()
            .px_3()
            .bg(rgb(theme.toolbar_bg))
            .border_b_1()
            .border_color(rgb(theme.border))
            .text_size(px(12.0))
            .child(super::objects::key_type_badge(&kind, theme))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme.text))
                    .child(self.state.table.clone()),
            );
        if !kind.is_empty() {
            header = header.child(
                div()
                    .text_color(rgb(theme.text_muted))
                    .child(kind.to_uppercase()),
            );
        }
        if !ttl.is_empty() {
            header = header.child(
                div()
                    .text_color(rgb(theme.text_muted))
                    .child(format!("{}: {ttl}", t!("redis.key.ttl"))),
            );
        }
        if !memory.is_empty() {
            header = header.child(
                div()
                    .text_color(rgb(theme.text_muted))
                    .child(format!("{}: {memory}", t!("redis.key.memory"))),
            );
        }
        header.into_any_element()
    }

    pub(super) fn new(
        state: GridState,
        app: WeakEntity<AppView>,
        runtime: Arc<Runtime>,
        theme: Theme,
        clipboard: Rc<RefCell<GridClipboard>>,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let fetch_size_text = state.page_size.max(1).to_string();
        let weak = cx.weak_entity();
        let field_filter_search_input = make_field_filter_search_input(theme, weak.clone(), cx);
        let value_filter_search_input = make_value_filter_search_input(theme, weak.clone(), cx);
        let filter_expression_input = make_filter_expression_input(theme, weak.clone(), cx);
        let find_input = grid_find::make_find_input(theme, weak.clone(), cx);
        let find_replace_input = grid_find::make_find_replace_input(theme, weak.clone(), cx);
        let fetch_size_view = make_fetch_size_input(theme, fetch_size_text.clone(), weak, cx);
        Self {
            state,
            app,
            runtime,
            theme,
            hscroll: ScrollHandle::new(),
            hscroll_grab: None,
            column_scroll: 0.0,
            list_scroll: UniformListScrollHandle::new(),
            vscroll_grab: None,
            focus: cx.focus_handle(),
            selecting_cells: false,
            select_pointer: None,
            select_rows: false,
            select_autoscroll: Default::default(),
            cell_press: None,
            cell_press_reselect: false,
            fill_drag: None,
            value_editor: None,
            value_apply_undo: None,
            value_resize: None,
            value_views_local: BTreeMap::new(),
            value_menu_anchors: Rc::new(RefCell::new(grid_value::ValueMenuAnchors::default())),
            calc: grid_calc::CalcPanel::default(),
            grouping: grid_grouping::GroupingPanel::default(),
            record_view: None,
            foreign_keys: None,
            virtual_structure: GridVirtualStructure::default(),
            virtual_sort_rules: Vec::new(),
            virtual_filter: None,
            virtual_column_widths: Vec::new(),
            filtered_data_rows: None,
            column_derivatives: None,
            cell_dragged: false,
            cell_editor: None,
            cell_editor_blur_subscription: None,
            cell_editor_focus_pending: false,
            saving: false,
            busy: None,
            new_row_columns: None,
            new_row_columns_loading: false,
            open_row_after_save: None,
            enum_menu: None,
            date_picker: None,
            key_string_format: KeyStringFormat::Raw,
            key_string_editor: None,
            key_json_editor: None,
            key_string_text: String::new(),
            key_string_loaded: None,
            key_string_dirty: false,
            key_string_saving: false,
            key_string_error: None,
            document_request: None,
            inserts: Vec::new(),
            complex_expanded: BTreeMap::new(),
            complex_enabled: true,
            complex_cache: Rc::new(RefCell::new(std::collections::HashMap::new())),
            column_resize: None,
            column_header_drag: None,
            hover_cell: None,
            sort_hover: None,
            find_open: false,
            find_replace_open: false,
            find_query: String::new(),
            find_replace_text: String::new(),
            find_case_sensitive: false,
            find_whole_word: false,
            find_regex: false,
            find_in_selection: false,
            find_scoped: None,
            find_origin: None,
            find_original_selection: None,
            find_input,
            find_replace_input,
            find_focus_pending: false,
            find_pattern: RefCell::new(None),
            find_all_active: false,
            find_quick_filter: None,
            find_quick_job: 0,
            cell_click_serial: 0,
            cell_click_cell: None,
            clipboard,
            refresh_feedback: false,
            total_filter: None,
            count_epoch: 0,
            count_loading: false,
            pending_jump_last: false,
            loaded_page: None,
            load_epoch: 0,
            loading_more: false,
            auto_fetch_scheduled: false,
            filter_expression_input,
            filter_expression_text: String::new(),
            fetch_size_text,
            fetch_size_view,
            field_filter_open: false,
            field_filter_focus_pending: false,
            field_filter_search: String::new(),
            field_filter_search_input,
            field_filter_draft: GridFieldLayout::default(),
            field_filter_drag: None,
            field_filter_anchor: Rc::new(RefCell::new(Point::default())),
            value_filter_open: false,
            value_filter_column: String::new(),
            value_filter_column_index: None,
            value_list_all: Vec::new(),
            value_filter_checked: std::collections::BTreeSet::new(),
            value_filter_search: String::new(),
            value_filter_search_input,
            value_filter_focus_pending: false,
            value_filter_anchors: Rc::new(RefCell::new(BTreeMap::new())),
            column_menu_index: None,
            grid_pane_bounds: Rc::new(RefCell::new(Bounds::default())),
            pane_width: 0.0,
            show_sql_open: false,
            show_sql_text: String::new(),
            show_sql_editor: None,
            self_weak: cx.weak_entity(),
            sum_cache: RefCell::new(None),
        }
    }

    /// Read the theme from `AppView`, keep focus flags and the caret blink in sync, and apply
    /// any pending focus requests. Called at the top of `render`.
    fn prepare_frame(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if let Some(app) = self.app.upgrade() {
            let theme = app.read(cx).theme;
            if theme != self.theme {
                self.theme = theme;
                if let Some(input) = self.cell_editor.as_ref().map(|editor| editor.input.clone()) {
                    input.update(cx, |input, cx| input.set_theme(theme, cx));
                }
                let find_input = self.find_input.clone();
                find_input.update(cx, |input, cx| input.set_theme(theme, cx));
                let replace_input = self.find_replace_input.clone();
                replace_input.update(cx, |input, cx| input.set_theme(theme, cx));
                self.sync_calc_theme(theme, cx);
                self.sync_grouping_theme(theme, cx);
            }
            let virtual_structure = app.read(cx).virtual_structure_for_state(&self.state);
            if virtual_structure != self.virtual_structure {
                self.virtual_structure = virtual_structure;
                self.ensure_virtual_widths();
                self.refresh_filtered_data_rows();
            }
        }
        if self.cell_editor_focus_pending {
            if let Some(input) = self.cell_editor.as_ref().map(|editor| editor.input.clone()) {
                let focus = input.read(cx).focus_handle();
                window.focus(&focus, cx);
            }
            self.cell_editor_focus_pending = false;
        }
        if self.field_filter_focus_pending {
            self.field_filter_search_input
                .update(cx, |input, cx| input.focus_state(window, cx));
            self.field_filter_focus_pending = false;
        }
        if self.value_filter_focus_pending {
            self.value_filter_search_input
                .update(cx, |input, cx| input.focus_state(window, cx));
            self.value_filter_focus_pending = false;
        }
        if self.find_focus_pending {
            self.find_input
                .update(cx, |input, cx| input.focus_state(window, cx));
            self.find_focus_pending = false;
        }
    }

    /// The table grid's font family and size, from the 数据 page's 表格 font setting.
    pub(super) fn grid_font(&self, cx: &Context<'_, Self>) -> (Option<SharedString>, f32) {
        self.app
            .upgrade()
            .map(|app| {
                let app = app.read(cx);
                (app.grid_font(), app.grid_font_size())
            })
            .unwrap_or((None, 12.5))
    }

    /// Whether the grid header paints each field's comment under its name: the 数据 option is on
    /// *and* this grid actually has a commented column, so a table without comments keeps the
    /// compact single-line header.
    pub(super) fn show_column_comments(&self, cx: &Context<'_, Self>) -> bool {
        self.app
            .upgrade()
            .is_some_and(|app| app.read(cx).show_column_comments())
            && self
                .state
                .columns
                .iter()
                .any(|column| !column.comment.is_empty())
    }

    /// The header's height: one compact line plus the extra height for the field's comment line
    /// the 数据 option paints under the name (the data type itself lives in the header's type
    /// icon and the header tooltip, not in a second line).
    pub(super) fn header_height(&self, cx: &Context<'_, Self>) -> f32 {
        let extra_lines = usize::from(self.show_column_comments(cx));
        GRID_HEADER_HEIGHT + extra_lines as f32 * GRID_HEADER_LINE_HEIGHT
    }

    /// Whether grid cells render whitespace as visible symbols (Options → 表格 → 显示空白字符).
    pub(super) fn show_whitespace_pref(&self, cx: &Context<'_, Self>) -> bool {
        self.app
            .upgrade()
            .is_some_and(|app| app.read(cx).show_grid_whitespace())
    }

    /// Whether a single selected cell highlights every other cell with the same value.
    pub(super) fn mark_occurrences_pref(&self, cx: &Context<'_, Self>) -> bool {
        self.app
            .upgrade()
            .is_some_and(|app| app.read(cx).mark_cell_value_occurrences())
    }

    /// Whether cell text is coloured by the column's data type.
    pub(super) fn colorize_types_pref(&self, cx: &Context<'_, Self>) -> bool {
        self.app
            .upgrade()
            .is_some_and(|app| app.read(cx).colorize_grid_types())
    }

    /// Whether column headers append the column's ordinal position.
    pub(super) fn show_column_position_pref(&self, cx: &Context<'_, Self>) -> bool {
        self.app
            .upgrade()
            .is_some_and(|app| app.read(cx).show_grid_column_position())
    }

    /// Whether sortable headers always show their sort indicator.
    pub(super) fn show_attribute_ordering_pref(&self, cx: &Context<'_, Self>) -> bool {
        self.app
            .upgrade()
            .is_some_and(|app| app.read(cx).show_grid_attribute_ordering())
    }

    /// The 表格 page's grid presentation preferences, snapshotted once per frame/call.
    pub(super) fn presentation_prefs(&self, cx: &Context<'_, Self>) -> GridPresentationPrefs {
        self.app
            .upgrade()
            .map(|app| {
                let app = app.read(cx);
                GridPresentationPrefs {
                    show_odd_rows: app.show_grid_odd_rows(),
                    row_batch_size: app.grid_row_batch_size(),
                    highlight_selected_rows: app.highlight_selected_grid_rows(),
                    show_boolean_as_checkbox: app.show_boolean_as_checkbox(),
                    click_toggle_boolean: app.click_toggles_boolean(),
                    right_justify_numbers: app.right_justify_numbers(),
                    right_justify_datetime: app.right_justify_datetime(),
                    double_click_behavior: app.grid_double_click_behavior(),
                    inline_enter: app.grid_inline_enter(),
                    calc_column_width_by_values: app.calc_grid_column_width_by_values(),
                    max_column_def_width: app.grid_max_column_def_width(),
                }
            })
            .unwrap_or_default()
    }

    /// DBeaver's `BooleanStyleSet`, shared cheaply with the row renderers.
    pub(super) fn boolean_style(
        &self,
        cx: &Context<'_, Self>,
    ) -> Arc<dbear_config::BooleanStyleSettings> {
        self.app
            .upgrade()
            .map(|app| app.read(cx).boolean_style())
            .unwrap_or_default()
    }

    /// The effective displayed value of one cell `(is_null, single-lined text)` for the
    /// same-value highlight (staged edits and pending inserts participate, like the cells' own
    /// values in the render pre-pass).
    fn cell_mark_value(&self, row: usize, col: usize) -> Option<(bool, String)> {
        if let Some((vindex, _)) = self.virtual_column_at(col) {
            let value = self.evaluate_virtual_cell_at_row(row, vindex);
            let (is_null, text) = match value {
                CellValue::Null => (true, String::new()),
                other => (false, other.as_display()),
            };
            let text = if text.contains(['\r', '\n', '\t']) {
                single_line(&text)
            } else {
                text
            };
            return Some((is_null, text));
        }
        match self.row_at(row)? {
            GridRow::Data(data) => {
                let edited = self.state.edits.get(&(data, col));
                let source = self.state.source_col(col);
                let cell = self
                    .state
                    .rows
                    .get(data)
                    .and_then(|values| values.get(source));
                let (is_null, text) = match edited {
                    Some(Some(value)) => (false, value.clone()),
                    Some(None) => (true, String::new()),
                    None => match cell {
                        Some(CellValue::Null) | None => (true, String::new()),
                        Some(cell) => (false, cell.as_display()),
                    },
                };
                let text = if text.contains(['\r', '\n', '\t']) {
                    single_line(&text)
                } else {
                    text
                };
                Some((is_null, text))
            }
            GridRow::Insert(index) => {
                let insert = self.inserts.get(index)?;
                match insert.values.get(&col) {
                    Some(Some(value)) => {
                        let text = if value.contains(['\r', '\n', '\t']) {
                            single_line(value)
                        } else {
                            value.clone()
                        };
                        Some((false, text))
                    }
                    Some(None) | None => Some((true, String::new())),
                }
            }
            GridRow::ComplexChild { .. } => None,
        }
    }

    /// Whether a fetch or a write is running, so the body shows the loading card.
    pub(super) fn is_busy(&self) -> bool {
        self.state.loading || self.busy.is_some()
    }

    /// The table's loading state: a centered card over the body while a fetch or a long write
    /// runs. It is an overlay, not a row, so starting or finishing an operation never shifts the
    /// table; the old rows stay visible underneath, dimmed, until the new page replaces them.
    pub(super) fn render_loading_overlay(&self) -> impl IntoElement {
        let message = self
            .busy
            .clone()
            .unwrap_or_else(|| t!("common.loading").to_string());
        ui::busy_overlay(
            format!("grid-loading-overlay-{}", self.state.id),
            message,
            self.theme,
        )
    }
}

impl Render for GridView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        self.prepare_frame(window, cx);
        self.sync_complex_pref(cx);
        self.sync_record_view();
        let theme = self.theme;
        let prefs = self.presentation_prefs(cx);
        let grid_focused = self.focus.is_focused(window);
        let key_page = self.is_key_page();
        if key_page && self.is_string_key_page() {
            return self.render_string_key_page(cx);
        }
        if !key_page && self.record_view.is_some() {
            return self.render_record_view(window, cx);
        }
        if key_page {
            self.layout_key_page_columns();
        }
        let header_height = if key_page {
            GRID_HEADER_HEIGHT
        } else {
            self.header_height(cx)
        };
        let show_comments = !key_page && self.show_column_comments(cx);
        let show_ordering = !key_page && self.show_attribute_ordering_pref(cx);
        let show_position = !key_page && self.show_column_position_pref(cx);
        // The hidden fields are kept at the tail of `columns`/`column_widths`, so only the leading
        // `visible_columns` entries are drawn. The table's virtual (expression) columns follow
        // them at a default width each.
        let visible_count = self.state.visible_columns.min(self.state.columns.len());
        // The focused cell: the active selection's cursor. DBeaver frames it (and the cell under
        // the pointer) with a contrast rectangle and highlights its column/row headers.
        let active_cursor = self
            .state
            .selection
            .as_ref()
            .map(CellSelection::active_cursor);
        // Display column -> the first foreign key that uses it, so FK cells can show the
        // reference-navigation arrow (DBeaver's value hint). Includes virtual foreign keys.
        // Cached on the view and rebuilt only when the columns, the loaded foreign keys or the
        // virtual structure change; the names/aligns and the virtual columns below share this
        // cache — everything reads *after* the rebuild so a rebuild frame never renders stale
        // derivatives.
        let real_fks: &[dbear_core::ForeignKeyDef] = match &self.foreign_keys {
            Some(Loadable::Loaded(fks)) => fks,
            _ => &[],
        };
        let align_prefs = (
            prefs.show_boolean_as_checkbox,
            prefs.right_justify_numbers,
            prefs.right_justify_datetime,
        );
        let cached_hit = self.column_derivatives.as_ref().is_some_and(|cached| {
            cached.fks == real_fks
                && cached.virtual_structure == self.virtual_structure
                && cached.align_prefs == align_prefs
                && cached.names.len() == self.state.columns.len()
                && cached.types.len() == self.state.columns.len()
                && cached
                    .names
                    .iter()
                    .zip(self.state.columns.iter())
                    .all(|(name, column)| name == &column.name)
                && cached
                    .types
                    .iter()
                    .zip(self.state.columns.iter())
                    .all(|(kind, column)| kind == &column.data_type)
                && cached
                    .complex_meta
                    .iter()
                    .zip(self.state.columns.iter())
                    .all(|(cached, column)| cached.as_ref() == column.complex.as_ref())
        });
        if !cached_hit {
            let virtual_defs: Vec<dbear_core::ForeignKeyDef> = self
                .virtual_structure
                .foreign_keys
                .iter()
                .filter_map(super::grid_virtual::virtual_foreign_key_def)
                .collect();
            let names: Arc<Vec<String>> = Arc::new(
                self.state
                    .columns
                    .iter()
                    .map(|column| column.name.clone())
                    .collect(),
            );
            let aligns: Arc<Vec<GridColumnAlign>> = Arc::new(
                self.state
                    .columns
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
            let types: Arc<Vec<String>> = Arc::new(
                self.state
                    .columns
                    .iter()
                    .map(|column| column.data_type.clone())
                    .collect(),
            );
            let complex_meta: Vec<Option<dbear_core::ComplexType>> = self
                .state
                .columns
                .iter()
                .map(|column| column.complex.clone())
                .collect();
            let complex: Arc<Vec<Option<dbear_core::ComplexType>>> = Arc::new(
                self.state
                    .columns
                    .iter()
                    .map(super::grid_complex::column_complex_type)
                    .collect(),
            );
            let name_index = Arc::new(ColumnNameIndex::new(Arc::clone(&names)));
            let mut map = BTreeMap::new();
            let virtual_base = real_fks.len();
            for (fk_index, fk) in real_fks.iter().enumerate().chain(
                virtual_defs
                    .iter()
                    .enumerate()
                    .map(move |(index, fk)| (virtual_base + index, fk)),
            ) {
                for column in &fk.columns {
                    if let Some(display_index) = name_index.get(column) {
                        map.entry(display_index).or_insert(fk_index);
                    }
                }
            }
            let vcolumns: Arc<Vec<dbear_config::VirtualColumn>> =
                Arc::new(self.virtual_structure.columns.clone());
            let exprs: Arc<Vec<Option<super::grid_expr::VirtualExpr>>> = Arc::new(
                vcolumns
                    .iter()
                    .map(|column| super::grid_expr::VirtualExpr::parse(&column.expression).ok())
                    .collect(),
            );
            self.column_derivatives = Some(ColumnDerivatives {
                names,
                aligns,
                align_prefs,
                types,
                fk_map: Arc::new(map),
                vcolumns,
                exprs,
                name_index,
                fks: real_fks.to_vec(),
                virtual_structure: self.virtual_structure.clone(),
                complex_meta,
                complex,
            });
        }
        let (vcolumns, exprs) = self
            .column_derivatives
            .as_ref()
            .map(|cached| (Arc::clone(&cached.vcolumns), Arc::clone(&cached.exprs)))
            .unwrap_or_default();
        let column_aligns = self
            .column_derivatives
            .as_ref()
            .map(|cached| Arc::clone(&cached.aligns))
            .unwrap_or_default();
        let column_types = self
            .column_derivatives
            .as_ref()
            .map(|cached| Arc::clone(&cached.types))
            .unwrap_or_default();
        let boolean_style = self.boolean_style(cx);
        let column_complex = self
            .column_derivatives
            .as_ref()
            .map(|cached| Arc::clone(&cached.complex))
            .unwrap_or_default();
        let vcol_count = vcolumns.len();
        self.ensure_virtual_widths();
        // DBeaver's 显示列位置 widens the auto-fitted columns so the appended "(n)" never cuts
        // the field name; the user's manual widths are left alone.
        if show_position
            && !self.state.manual_column_widths
            && self.state.column_widths.len() == self.state.columns.len()
        {
            let needed: Vec<f32> = self
                .state
                .columns
                .iter()
                .take(visible_count)
                .enumerate()
                .map(|(index, column)| {
                    let position = self.state.column_order.get(index).copied().unwrap_or(index) + 1;
                    let label = format!("{} ({position})", column.name);
                    crate::session::header_chrome_width(column)
                        + 4.0
                        + crate::session::display_width(&label) as f32 * 7.5
                })
                .collect();
            for (index, need) in needed.into_iter().enumerate() {
                if let Some(width) = self.state.column_widths.get_mut(index)
                    && *width < need
                {
                    *width = need;
                }
            }
        }
        let gutter_width = self.gutter_width();
        let available_width = self.pane_width - gutter_width;
        // Only the visible slice is materialized: the whole widths vector used to be cloned every
        // frame and then sliced again (每帧全列宽克隆). Auto widths are capped to the 最大默认列宽
        // share of the viewport here, like DBeaver's LightGrid.packColumns does after packing.
        let widths: Arc<Vec<f32>> = Arc::new({
            let mut widths = if self.state.column_widths.len() == self.state.columns.len() {
                self.state
                    .column_widths
                    .iter()
                    .take(visible_count)
                    .copied()
                    .collect::<Vec<f32>>()
            } else {
                vec![GRID_COLUMN_WIDTH; visible_count]
            };
            widths.extend(self.virtual_column_widths.iter().take(vcol_count).copied());
            if widths.len() < visible_count + vcol_count {
                widths.resize(visible_count + vcol_count, GRID_COLUMN_WIDTH);
            }
            if !self.state.manual_column_widths && available_width > 0.0 {
                cap_fat_columns(
                    &mut widths[..visible_count],
                    available_width,
                    prefs.max_column_def_width,
                );
            }
            widths
        });
        let content_width: f32 = (gutter_width + widths.iter().sum::<f32>()).max(1.0);
        // With a frozen field the trailing columns live in their own clipped, horizontally panned
        // group (the tracked `hscroll` would move the frozen block along with them). Without one
        // the whole table keeps the original single content strip.
        let frozen_split = self.frozen_split();
        let column_scroll = self.grid_column_scroll();
        let color_rules = self.prepared_color_rules(cx, &self.state.columns);
        let fk_column_indices = self
            .column_derivatives
            .as_ref()
            .map(|cached| Arc::clone(&cached.fk_map))
            .unwrap_or_default();
        // Tooltips' translated text, resolved once per render instead of once per header cell /
        // FK cell on every row.
        let column_menu_hint = SharedString::from(t!("grid.column_menu.hint").to_string());
        let fk_goto_hint = SharedString::from(t!("grid.references.goto_hint").to_string());
        let link_open_hint = SharedString::from(t!("grid.links.open_hint").to_string());

        let mut header = div()
            .flex()
            .flex_row()
            .flex_none()
            // While a new row is pending the header is amber too: the table has a row that is not
            // saved yet.
            .bg(rgb(if self.inserts.is_empty() {
                theme.header_bg
            } else {
                theme.cell_edit_bg
            }))
            .border_b_1()
            .border_color(rgb(theme.border));
        if gutter_width > 0.0 {
            header = header.child(
                div()
                    .id(ui::grid_element_id(b"gcor", self.state.id, 0, 0))
                    .w(px(gutter_width))
                    .h(px(header_height))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.0))
                    .text_color(rgb(theme.text_muted))
                    .border_r_1()
                    .border_color(rgb(theme.grid_line))
                    // DBeaver's top-left corner selects every cell (LightGrid.selectAllCells).
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _event, window, cx| {
                        this.select_all_cells(cx);
                        window.focus(&this.focus, cx);
                    })),
            );
        }
        if frozen_split > 0 {
            header = header.w_full();
        }
        let mut fixed_cells: Vec<AnyElement> = Vec::new();
        let mut scrolling_cells: Vec<AnyElement> = Vec::new();
        for (index, column) in self.state.columns.iter().enumerate().take(visible_count) {
            let width = widths.get(index).copied().unwrap_or(GRID_COLUMN_WIDTH);
            let align = column_aligns
                .get(index)
                .copied()
                .unwrap_or(GridColumnAlign::Left);
            let sort_descending = self
                .state
                .sort_rules
                .iter()
                .find(|rule| rule.enabled && rule.column == column.name)
                .map(|rule| rule.descending);
            // DBeaver paints every column that owns a selected cell (and the focused column) with
            // the selected header background (LightGrid.selectedColumns / focusColumn).
            let selected_column = self.state.selection.as_ref().is_some_and(|selection| {
                selection.ranges.iter().any(|range| {
                    let (start, end) = range.cols();
                    index >= start && index <= end
                })
            });
            let focus_column = active_cursor.is_some_and(|(_, col)| col == index);
            let hovered = self.sort_hover == Some(index);
            let revealed = hovered || selected_column || focus_column;
            let sort_column = column.name.clone();
            // A key page has no sort: field/member order is the server's own, so no sort badge.
            let show_badge = !key_page
                && self.state.sql.is_none()
                && (show_ordering || revealed || sort_descending.is_some());
            let (sort_icon, sort_color, sort_opacity) = match sort_descending {
                Some(true) => (IconName::SortDescending, theme.primary, 1.0),
                Some(false) => (IconName::SortAscending, theme.primary, 1.0),
                None => (IconName::ChevronsUpDown, theme.text_muted, 0.5),
            };
            let mut slot = div()
                .id(ui::grid_element_id(b"gsrt", self.state.id, index as u32, 0))
                .flex()
                .items_center()
                .justify_center()
                .w(px(13.0))
                .h(px(13.0))
                .ml_1()
                .flex_none();
            if show_badge {
                slot = slot
                    .cursor_pointer()
                    .rounded_sm()
                    .hover(move |style| style.bg(rgb(theme.tree_selected_bg)))
                    // The header cell below starts a column drag on left mouse-down; a click on
                    // the badge must not leave that press behind when its click stops propagation.
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_, _: &MouseDownEvent, _, cx| cx.stop_propagation()),
                    )
                    .on_click(cx.listener(move |this, event: &ClickEvent, _window, cx| {
                        cx.stop_propagation();
                        // DBeaver's changeSorting: Ctrl+click forces ASC, Alt+click forces DESC,
                        // a plain click cycles ASC → DESC → none.
                        let modifiers = event.modifiers();
                        let force_descending = if modifiers.control || modifiers.platform {
                            Some(false)
                        } else if modifiers.alt {
                            Some(true)
                        } else {
                            None
                        };
                        this.toggle_column_sort(sort_column.clone(), force_descending, cx);
                    }))
                    .child(
                        Icon::new(sort_icon)
                            .w(px(12.0))
                            .h(px(12.0))
                            .flex_none()
                            .text_color(rgb(sort_color))
                            .opacity(sort_opacity),
                    );
            }
            // The 2px insertion marker of a header drag, drawn at the leading edge of the column
            // the pointer is over (DBeaver's drop hint).
            let drop_indicator = self
                .column_header_drag
                .as_ref()
                .is_some_and(|drag| drag.moved && drag.insert_at == index);
            let cell = div()
                .id(ui::grid_element_id(b"ghed", self.state.id, index as u32, 0))
                .relative()
                .flex()
                .items_center()
                .h(px(header_height))
                .w(px(width))
                .flex_none()
                .px(px(6.0))
                .whitespace_nowrap()
                .overflow_hidden()
                .when(selected_column || focus_column, |head| {
                    head.bg(rgb(theme.tree_selected_bg))
                })
                .when(drop_indicator, |head| {
                    head.child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .bottom_0()
                            .w(px(2.0))
                            .flex_none()
                            .bg(rgb(theme.primary)),
                    )
                })
                .when(!key_page, |head| {
                    head.cursor_pointer()
                        // DBeaver's header hover paints the selected header background too
                        // (GridColumnRenderer: headerBackground(element, selected || hovering)).
                        .hover(move |style| style.bg(rgb(theme.tree_selected_bg)))
                        .on_hover(cx.listener(move |this, hovered: &bool, _window, cx| {
                            this.set_sort_hover(index, *hovered, cx);
                        }))
                        .on_click(cx.listener(move |this, _event, window, cx| {
                            let rows = this.display_row_count();
                            if rows > 0 && index < this.state.visible_columns {
                                this.state.selection =
                                    Some(CellSelection::single((rows - 1, index), (0, index)));
                            }
                            this.selecting_cells = false;
                            // Selecting a whole column is a grid gesture, so the grid has to take
                            // the keyboard like a cell click does: without this the header click
                            // left focus wherever it was (e.g. the connection tree) and Delete,
                            // Ctrl+A and the arrow keys silently did nothing on the selection.
                            window.focus(&this.focus, cx);
                            cx.notify();
                        }))
                        // DBeaver's draggable field headers: the press turns into a drag once the
                        // pointer moves, inserting the field before/after the neighbouring column
                        // (栏位拖动重排).
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                                this.begin_column_header_drag(index, event, cx);
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                this.grid_header_right_mouse_down(
                                    index,
                                    event.position,
                                    window,
                                    cx,
                                );
                            }),
                        )
                })
                .border_r_1()
                .border_color(rgb(theme.grid_line))
                .when(!key_page && !column.data_type.is_empty(), |head| {
                    // DBeaver-style inline column type icon (123 for numbers, A-Z for text, ...)
                    // before the field name; it costs no header height.
                    head.child(
                        img(column_type_icon(&column.data_type))
                            .w(px(13.0))
                            .h(px(13.0))
                            .flex_none()
                            .mr_1(),
                    )
                })
                .child(if key_page {
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme.text_muted))
                        .child(self.key_column_label(&column.name))
                        .into_any_element()
                } else {
                    let header_position = show_position
                        .then(|| self.state.column_order.get(index).copied().unwrap_or(index) + 1);
                    header_cell_text(
                        ui::grid_element_id(b"ghtx", self.state.id, index as u32, 0),
                        column,
                        width,
                        show_comments,
                        self.column_has_filter(&column.name),
                        header_position,
                        align,
                        theme,
                    )
                })
                .when(
                    !key_page && self.state.is_frozen_column(&column.name),
                    |head| {
                        head.child(
                            svg()
                                .path("icons/lock.svg")
                                .w(px(11.0))
                                .h(px(11.0))
                                .ml_1()
                                .flex_none()
                                .text_color(rgb(theme.primary)),
                        )
                    },
                )
                .when(!key_page, |head| head.child(slot))
                .when(!key_page, |head| {
                    // The header funnel (DBeaver's column filter icon, always in the header): a
                    // click opens the column menu (排序 / 按数值过滤 / 单元格的值 / ...). Coloured
                    // while the column carries a filter of its own, and absent where filters do
                    // not apply (a query result, a key's detail grid). It keeps its slot in the
                    // hidden state too, like the sort badge, so the name never shifts.
                    let has_filter = self.column_has_filter(&column.name);
                    let funnel_color = if has_filter {
                        theme.primary
                    } else {
                        theme.text_muted
                    };
                    let show_funnel = self.state.sql.is_none() && self.state.key_status.is_none();
                    let mut funnel = div()
                        .id(ui::grid_element_id(b"gvfl", self.state.id, index as u32, 0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(13.0))
                        .h(px(13.0))
                        .ml_0p5()
                        .flex_none();
                    if show_funnel {
                        funnel = funnel
                            .cursor_pointer()
                            .rounded_sm()
                            .hover(move |style| style.bg(rgb(theme.tree_selected_bg)))
                            .tooltip(ui::text_tooltip(column_menu_hint.clone()))
                            // Do not let the header cell's drag listener treat a funnel click as a
                            // column drag press: its click stops mouse-up propagation, so the grid
                            // could never see the release that clears the press.
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|_, _: &MouseDownEvent, _, cx| cx.stop_propagation()),
                            )
                            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                                cx.stop_propagation();
                                this.open_column_menu(index, event.position(), window, cx);
                            }))
                            .child(
                                svg()
                                    .path("icons/filter.svg")
                                    .w(px(11.0))
                                    .h(px(11.0))
                                    .flex_none()
                                    .text_color(rgb(funnel_color))
                                    .opacity(if has_filter { 1.0 } else { 0.55 }),
                            );
                    }
                    head.child(funnel)
                })
                .when(!key_page, |head| {
                    head.child(
                        div()
                            .id(ui::grid_element_id(b"grsz", self.state.id, index as u32, 0))
                            .absolute()
                            .right(px(0.0))
                            .top(px(0.0))
                            .bottom(px(0.0))
                            .w(px(5.0))
                            .cursor(CursorStyle::ResizeColumn)
                            .when(
                                self.column_resize.is_some_and(|resize| resize.col == index),
                                |handle| handle.bg(rgb(theme.primary)),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                                    cx.stop_propagation();
                                    if event.click_count >= 2 {
                                        // DBeaver's LightGrid.onMouseDoubleClick: a double click on
                                        // the column edge packs the column (fits header + values).
                                        this.auto_fit_column(index, cx);
                                    } else {
                                        this.begin_column_resize(index, event.position.x, cx);
                                    }
                                }),
                            ),
                    )
                })
                .when(!key_page && focus_column, |head| {
                    // DBeaver frames the focused column's header (GridColumnRenderer isFocused).
                    head.child(
                        div()
                            .absolute()
                            .left(px(0.0))
                            .top(px(0.0))
                            .right(px(0.0))
                            .bottom(px(0.0))
                            .border_1()
                            .border_color(rgb(theme.text_null)),
                    )
                });
            // Wrap the cell so the prepaint listener sees the cell's own rectangle (the listener
            // reports children bounds, and the cell has several children).
            let anchors = self.value_filter_anchors.clone();
            let cell = div()
                .flex_none()
                .w(px(width))
                .h(px(header_height))
                .child(cell)
                .on_children_prepainted(move |bounds, _window, _cx| {
                    if let Some(rect) = bounds.first() {
                        anchors.borrow_mut().insert(index, *rect);
                    }
                })
                .into_any_element();
            if index < frozen_split {
                fixed_cells.push(cell);
            } else {
                scrolling_cells.push(cell);
            }
        }
        // The table's virtual (expression) columns trail the real ones: a function glyph, the
        // name, and the expression as the tooltip. They sort (client-side, like DBeaver's custom
        // attributes), filter by value, resize and select like a real column, but stay read-only.
        for (vindex, vcolumn) in vcolumns.iter().enumerate() {
            let index = visible_count + vindex;
            let width = widths.get(index).copied().unwrap_or(GRID_COLUMN_WIDTH);
            let tooltip = if vcolumn.expression.trim().is_empty() {
                vcolumn.name.clone()
            } else {
                format!("{} = {}", vcolumn.name, vcolumn.expression)
            };
            let sort_descending = self
                .virtual_sort_rules
                .iter()
                .find(|(name, _)| name == &vcolumn.name)
                .map(|(_, descending)| *descending);
            let selected_column = self.state.selection.as_ref().is_some_and(|selection| {
                selection
                    .ranges
                    .iter()
                    .any(|range| index >= range.cols().0 && index <= range.cols().1)
            });
            let focus_column = active_cursor.is_some_and(|(_, col)| col == index);
            let hovered = self.sort_hover == Some(index);
            let revealed = hovered || selected_column || focus_column;
            let show_badge = !key_page
                && self.state.sql.is_none()
                && (show_ordering || revealed || sort_descending.is_some());
            let (sort_icon, sort_color, sort_opacity) = match sort_descending {
                Some(true) => (IconName::SortDescending, theme.primary, 1.0),
                Some(false) => (IconName::SortAscending, theme.primary, 1.0),
                None => (IconName::ChevronsUpDown, theme.text_muted, 0.5),
            };
            let sort_name = vcolumn.name.clone();
            let filter_column = vcolumn.name.clone();
            let mut slot = div()
                .id(ui::grid_element_id(
                    b"gvst",
                    self.state.id,
                    vindex as u32,
                    0,
                ))
                .flex()
                .items_center()
                .justify_center()
                .w(px(13.0))
                .h(px(13.0))
                .ml_1()
                .flex_none();
            if show_badge {
                slot = slot
                    .cursor_pointer()
                    .rounded_sm()
                    .hover(move |style| style.bg(rgb(theme.tree_selected_bg)))
                    .on_click(cx.listener(move |this, event: &ClickEvent, _window, cx| {
                        cx.stop_propagation();
                        let modifiers = event.modifiers();
                        let force_descending = if modifiers.control || modifiers.platform {
                            Some(false)
                        } else if modifiers.alt {
                            Some(true)
                        } else {
                            None
                        };
                        this.toggle_virtual_sort(sort_name.clone(), force_descending, cx);
                    }))
                    .child(
                        Icon::new(sort_icon)
                            .w(px(12.0))
                            .h(px(12.0))
                            .flex_none()
                            .text_color(rgb(sort_color))
                            .opacity(sort_opacity),
                    );
            }
            let has_filter = self
                .virtual_filter
                .as_ref()
                .is_some_and(|filter| filter.column == vcolumn.name);
            let funnel_color = if has_filter {
                theme.primary
            } else {
                theme.text_muted
            };
            let mut funnel = div()
                .id(ui::grid_element_id(b"gvfl", self.state.id, index as u32, 0))
                .flex()
                .items_center()
                .justify_center()
                .w(px(13.0))
                .h(px(13.0))
                .ml_0p5()
                .flex_none();
            if self.state.sql.is_none() && self.state.key_status.is_none() {
                funnel = funnel
                    .cursor_pointer()
                    .rounded_sm()
                    .hover(move |style| style.bg(rgb(theme.tree_selected_bg)))
                    .tooltip(ui::text_tooltip(filter_column.clone()))
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        cx.stop_propagation();
                        this.toggle_value_filter(index, cx);
                    }))
                    .child(
                        svg()
                            .path("icons/filter.svg")
                            .w(px(11.0))
                            .h(px(11.0))
                            .flex_none()
                            .text_color(rgb(funnel_color))
                            .opacity(if has_filter { 1.0 } else { 0.55 }),
                    );
            }
            let inner = div()
                .id(ui::grid_element_id(
                    b"gvhd",
                    self.state.id,
                    vindex as u32,
                    0,
                ))
                .relative()
                .flex()
                .items_center()
                .h(px(header_height))
                .w(px(width))
                .flex_none()
                .px(px(6.0))
                .whitespace_nowrap()
                .overflow_hidden()
                .when(selected_column || focus_column, |head| {
                    head.bg(rgb(theme.tree_selected_bg))
                })
                .cursor_pointer()
                .hover(move |style| style.bg(rgb(theme.tree_selected_bg)))
                .on_hover(cx.listener(move |this, hovered: &bool, _window, cx| {
                    this.set_sort_hover(index, *hovered, cx);
                }))
                .on_click(cx.listener(move |this, _event, window, cx| {
                    let rows = this.display_row_count();
                    if rows > 0 && index < this.display_column_count() {
                        this.state.selection =
                            Some(CellSelection::single((rows - 1, index), (0, index)));
                    }
                    this.selecting_cells = false;
                    window.focus(&this.focus, cx);
                    cx.notify();
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        this.grid_header_right_mouse_down(index, event.position, window, cx);
                    }),
                )
                .border_r_1()
                .border_color(rgb(theme.grid_line))
                .when(!key_page, |head| {
                    head.child(
                        img("icons/function.svg")
                            .w(px(13.0))
                            .h(px(13.0))
                            .flex_none()
                            .mr_1(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme.text_muted))
                            .child(vcolumn.name.clone()),
                    )
                    .child(slot)
                    .child(funnel)
                    .child(
                        div()
                            .id(ui::grid_element_id(b"grsz", self.state.id, index as u32, 0))
                            .absolute()
                            .right(px(0.0))
                            .top(px(0.0))
                            .bottom(px(0.0))
                            .w(px(5.0))
                            .cursor(CursorStyle::ResizeColumn)
                            .when(
                                self.column_resize.is_some_and(|resize| resize.col == index),
                                |handle| handle.bg(rgb(theme.primary)),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                                    cx.stop_propagation();
                                    if event.click_count >= 2 {
                                        this.auto_fit_column(index, cx);
                                    } else {
                                        this.begin_column_resize(index, event.position.x, cx);
                                    }
                                }),
                            ),
                    )
                })
                .when(focus_column, |head| {
                    head.child(
                        div()
                            .absolute()
                            .left(px(0.0))
                            .top(px(0.0))
                            .right(px(0.0))
                            .bottom(px(0.0))
                            .border_1()
                            .border_color(rgb(theme.text_null)),
                    )
                })
                .tooltip(ui::text_tooltip(tooltip));
            let anchors = self.value_filter_anchors.clone();
            let cell = div()
                .flex_none()
                .w(px(width))
                .h(px(header_height))
                .child(inner)
                .on_children_prepainted(move |bounds, _window, _cx| {
                    if let Some(rect) = bounds.first() {
                        anchors.borrow_mut().insert(index, *rect);
                    }
                });
            scrolling_cells.push(cell.into_any_element());
        }
        header = header.children(fixed_cells);
        if frozen_split > 0 {
            header = header.child(scrolling_column_group(
                scrolling_cells,
                column_scroll,
                header_height,
            ));
        } else {
            header = header.children(scrolling_cells);
        }

        let selection = self.state.selection.clone();
        let edits = self.state.edits.clone();
        let deletes = self.state.deletes.clone();
        let rows = self.state.rows.clone();
        // Display column -> the row's own (engine-order) cell index.
        let column_order = Arc::new(self.state.column_order.clone());
        let inserts = self.inserts.clone();
        let new_row_hints = self.new_row_columns.clone();
        let column_names = self
            .column_derivatives
            .as_ref()
            .map(|cached| Arc::clone(&cached.names))
            .unwrap_or_default();
        let name_index = self
            .column_derivatives
            .as_ref()
            .map(|cached| Arc::clone(&cached.name_index));
        let data_rows = rows.len();
        let column_count = widths.len();
        // The fill handle sits on the active selection's bottom-right cell (Excel's 自动填充).
        let fill_anchor = if !key_page && self.state.editable && self.cell_editor.is_none() {
            self.state.selection.as_ref().map(|selection| {
                let range = selection.active();
                (range.rows().1, range.cols().1)
            })
        } else {
            None
        };
        let fill_drag = self.fill_drag;
        let grid_id = self.state.id;
        // Whether the grid has nothing to paint, captured before `inserts` moves into the list
        // closure below (the empty body is drawn instead of an empty list).
        let empty_page = data_rows + inserts.len() == 0;
        // A plain press is about to open the in-place editor on release, so paint that cell as an
        // input right away instead of flashing the blue selection fill. A drag switches to a cell
        // selection (`cell_dragged`), which then paints normally.
        let pressed = self.cell_press;
        let dragged = self.cell_dragged;
        let hover_cell = self.hover_cell;
        // DBeaver's find/replace session: while the overlay is open every matching cell gets the
        // matched background (and the in-selection scope rows the selection background).
        if self.find_open {
            self.rebuild_find_pattern();
        }
        let find_active = self.find_open;
        let find_regex = if find_active {
            self.current_find_regex()
        } else {
            None
        };
        let find_scoped = if find_active && self.find_in_selection {
            self.find_scoped
        } else {
            None
        };
        // Display options (Options → 表格): whitespace symbols, same-value highlighting and
        // data-type colouring. All three are off by default.
        let show_whitespace = !key_page && self.show_whitespace_pref(cx);
        let mark_occurrences = !key_page && self.mark_occurrences_pref(cx);
        let show_odd_rows = prefs.show_odd_rows;
        let row_batch_size = prefs.row_batch_size.max(1) as usize;
        let highlight_selected_rows = prefs.highlight_selected_rows;
        let show_boolean_as_checkbox = prefs.show_boolean_as_checkbox;
        let type_colors: Option<Arc<Vec<Option<u32>>>> =
            (self.colorize_types_pref(cx) && !key_page).then(|| {
                let mut colors: Vec<Option<u32>> = self
                    .state
                    .columns
                    .iter()
                    .take(visible_count)
                    .map(|column| Some(grid_data_type_color(&column.data_type, theme)))
                    .collect();
                colors.resize(widths.len(), None);
                Arc::new(colors)
            });
        let mark_source: Option<(usize, usize, bool, GridColumnAlign, String)> = if mark_occurrences
        {
            self.state
                .selection
                .as_ref()
                .filter(|selection| selection.is_single_cell())
                .and_then(|selection| {
                    let (row, col) = selection.active_cursor();
                    if col < visible_count {
                        let source_kind = column_aligns
                            .get(col)
                            .copied()
                            .unwrap_or(GridColumnAlign::Left);
                        self.cell_mark_value(row, col)
                            .map(|(is_null, text)| (row, col, is_null, source_kind, text))
                    } else {
                        None
                    }
                })
        } else {
            None
        };
        // Used to route the Tab/Shift+Tab cell actions from inside the (weak-context) list
        // closure back into `GridView`.
        let action_weak = self.self_weak.clone();
        // The cell being edited when its column is temporal. Such a cell carries a "…" button
        // that toggles the date/time popup, whether or not the popup is currently open.
        let editing_temporal = self.cell_editor.as_ref().and_then(|editor| {
            (!editor.readonly
                && self
                    .state
                    .columns
                    .get(editor.col)
                    .is_some_and(|column| is_temporal_type(&column.data_type)))
            .then_some((editor.row, editor.col))
        });
        // The cell being edited when its column is an `ENUM`: it carries a "▾" button that opens
        // the members list (Alt+Down or F4 do the same from the keyboard).
        let editing_enum = self
            .cell_editor
            .as_ref()
            .filter(|editor| editing_temporal.is_none() && !editor.readonly)
            .filter(|editor| !self.column_members(editor.col).is_empty())
            .map(|editor| (editor.row, editor.col));
        // The cell being edited, with its live input entity. The editor is rendered *inside* that
        // cell (below) rather than as an overlay, so it scrolls with the rows and can never be left
        // floating at a stale offset; the cell's own text is replaced by it.
        let editing_cell = self
            .cell_editor
            .as_ref()
            .map(|editor| (editor.row, editor.col, editor.input.clone()));
        let preview = self
            .cell_editor
            .as_ref()
            .filter(|editor| editor.cells.len() > 1)
            .map(|editor| {
                (
                    std::sync::Arc::clone(&editor.cells_set),
                    editor.value.clone(),
                )
            });
        let filtered_rows = self.filtered_data_rows.clone();
        let complex_blocks = Arc::new(self.complex_blocks());
        let complex_expanded = self.complex_expanded.clone();
        let complex_enabled = self.complex_enabled;
        let complex_cache = Rc::clone(&self.complex_cache);
        let has_complex_columns =
            complex_enabled
                && self.state.columns.iter().any(|column| {
                    column.complex.is_some() || column.data_type.trim().ends_with("[]")
                });
        let complex_hint_expand = SharedString::from(t!("grid.complex.expand_hint").to_string());
        let complex_hint_collapse =
            SharedString::from(t!("grid.complex.collapse_hint").to_string());
        let complex_row_hint_expand =
            SharedString::from(t!("grid.complex.row_expand_hint").to_string());
        let complex_row_hint_collapse =
            SharedString::from(t!("grid.complex.row_collapse_hint").to_string());
        let display_rows = self.display_row_count();
        let list = uniform_list(
            SharedString::from(format!("grid-rows-{}", self.state.id)),
            display_rows,
            move |range, _window, _cx| {
                range
                    .map(|row_index| {
                        // A row is either one of the page's rows, a pending insert (which may
                        // sit inline under the record it copied, or at the end), or a child row
                        // of an expanded complex cell. The Find All quick filter renumbers the
                        // base rows (matching page rows, then inserts).
                        let origin = display_row_origin(
                            filtered_rows.as_ref().map(|rows| rows.as_slice()),
                            &inserts,
                            data_rows,
                            &complex_blocks,
                            row_index,
                        );
                        let complex_child = match origin {
                            Some(GridRow::ComplexChild { data, path }) => Some((data, path)),
                            _ => None,
                        };
                        let complex_target = match origin {
                            Some(GridRow::Data(data)) => Some((data, ComplexPath::ROOT)),
                            Some(GridRow::ComplexChild { data, path }) => Some((data, path)),
                            _ => None,
                        };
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
                        // A staged delete (red) or a pending insert (green) paints the whole row
                        // so the unsaved change is unmistakable; the alternation only covers
                        // unchanged rows.
                        let row_deleted = data_row.is_some_and(|data| deletes.contains(&data));
                        // DBeaver's showOddRows / rowBatchSize: the visual row number (0-based)
                        // falls in an odd batch when rowNumber % (batchSize * 2) < batchSize;
                        // that batch takes the odd-row background.
                        let base_background = if row_deleted {
                            theme.row_delete_bg
                        } else if insert.is_some() {
                            theme.row_insert_bg
                        } else if show_odd_rows && is_odd_row_batch(row_index, row_batch_size) {
                            theme.row_alt_bg
                        } else {
                            theme.editor_bg
                        };
                        // The gutter strip matches the header's resting background (amber while
                        // a new row is pending, like the header itself).
                        let header_background = if inserts.is_empty() {
                            theme.header_bg
                        } else {
                            theme.cell_edit_bg
                        };
                        // DBeaver's `selectedRows`: a row is highlighted when any of its cells is
                        // selected (LightGrid.updateSelectionCache) — the row header and the rest
                        // of the row get the selection tint, not only a full-row selection.
                        let row_has_selection = selection.as_ref().is_some_and(|selection| {
                            selection.ranges.iter().any(|range| {
                                let (start_row, end_row) = range.rows();
                                row_index >= start_row && row_index <= end_row
                            })
                        });
                        let current_row = selection
                            .as_ref()
                            .is_some_and(|selection| selection.active_cursor().0 == row_index);
                        // Resolve every cell's displayed text once, so the row's color rules can
                        // test any column before the cell loop renders them (staged edits, previews
                        // and pending inserts participate, so the colors follow the live values).
                        let mut display_texts: Vec<Cow<'_, str>> = Vec::with_capacity(column_count);
                        // Raw (not single-lined) text for the whitespace decoration and the
                        // multi-line tooltip; only kept for the cells that need it.
                        let mut raw_texts: Vec<Option<String>> = Vec::with_capacity(column_count);
                        let mut null_flags: Vec<bool> = Vec::with_capacity(column_count);
                        // Parsed complex values of this row for the expand icon / display text.
                        let mut complex_states: Vec<Option<CellComplexState>> =
                            Vec::with_capacity(column_count);
                        for index in 0..column_count {
                            if let Some((data, path)) = complex_child {
                                if index >= visible_count
                                    || !complex_enabled
                                    || !grid_complex::complex_cell_expanded(
                                        &complex_expanded,
                                        data,
                                        index,
                                        &path.parent(),
                                    )
                                {
                                    raw_texts.push(None);
                                    display_texts.push(Cow::Borrowed(""));
                                    null_flags.push(true);
                                    complex_states.push(None);
                                    continue;
                                }
                                let resolved = column_complex
                                    .get(index)
                                    .and_then(|ty| ty.as_ref())
                                    .and_then(|ty| {
                                        let text = effective_cell_text(
                                            &rows,
                                            &column_order,
                                            &edits,
                                            data,
                                            index,
                                        )?;
                                        GridView::parse_complex_cached(
                                            &complex_cache,
                                            (data, index),
                                            text.as_ref(),
                                            ty,
                                        )
                                    })
                                    .and_then(|parsed| {
                                        let (value, field) = parsed.path_value(&path)?;
                                        let expanded = grid_complex::complex_cell_expanded(
                                            &complex_expanded,
                                            data,
                                            index,
                                            &path,
                                        );
                                        let view =
                                            grid_complex::complex_cell_view(value, field, expanded);
                                        let literal =
                                            grid_complex::complex_cell_view(value, field, false);
                                        Some((view, literal, value.child_count(), expanded))
                                    });
                                let Some((view, literal, child_count, expanded)) = resolved else {
                                    raw_texts.push(None);
                                    display_texts.push(Cow::Borrowed(""));
                                    null_flags.push(true);
                                    complex_states.push(None);
                                    continue;
                                };
                                let display = view.display;
                                let is_null = view.is_null;
                                let multiline = display.contains(['\r', '\n', '\t']);
                                let tooltip_source =
                                    if child_count > 0 && expanded && display != literal.display {
                                        literal.display
                                    } else {
                                        display.clone()
                                    };
                                raw_texts.push(
                                    (show_whitespace || multiline || child_count > 0)
                                        .then_some(tooltip_source),
                                );
                                let display = if multiline {
                                    Cow::Owned(single_line(&display))
                                } else {
                                    Cow::Owned(display)
                                };
                                display_texts.push(display);
                                null_flags.push(is_null);
                                complex_states.push(Some(CellComplexState {
                                    expandable: child_count > 0,
                                    expanded,
                                }));
                                continue;
                            }
                            if index >= visible_count {
                                // A virtual (expression) column: evaluated over this row's live
                                // values — staged, previewed and edited cells participate, so the
                                // computed column follows what the user is typing. NULL renders
                                // empty.
                                let value = exprs
                                    .get(index - visible_count)
                                    .and_then(|expr| {
                                        expr.as_ref().map(|expr| {
                                            expr.eval(&|name| {
                                                let Some(position) = name_index
                                                    .as_ref()
                                                    .and_then(|index| index.get(name))
                                                else {
                                                    return Some(CellValue::Null);
                                                };
                                                if let Some(staged) =
                                                    insert.and_then(|row| row.get(&position))
                                                {
                                                    return Some(match staged {
                                                        Some(value) => {
                                                            CellValue::Text(value.clone())
                                                        }
                                                        None => CellValue::Null,
                                                    });
                                                }
                                                if let Some((cells, value)) = preview.as_ref()
                                                    && cells.contains(&(row_index, position))
                                                {
                                                    return Some(CellValue::Text(value.clone()));
                                                }
                                                if let Some(edited) = data_row
                                                    .and_then(|data| edits.get(&(data, position)))
                                                {
                                                    return Some(match edited {
                                                        Some(value) => {
                                                            CellValue::Text(value.clone())
                                                        }
                                                        None => CellValue::Null,
                                                    });
                                                }
                                                Some(
                                                    data_row
                                                        .and_then(|data| {
                                                            source_cell(
                                                                &rows,
                                                                &column_order,
                                                                data,
                                                                position,
                                                            )
                                                        })
                                                        .cloned()
                                                        .unwrap_or(CellValue::Null),
                                                )
                                            })
                                        })
                                    })
                                    .unwrap_or(CellValue::Null);
                                let is_null = matches!(value, CellValue::Null);
                                let rendered = if is_null {
                                    String::new()
                                } else {
                                    value.as_display()
                                };
                                let multiline = rendered.contains(['\r', '\n', '\t']);
                                raw_texts
                                    .push((show_whitespace || multiline).then(|| rendered.clone()));
                                display_texts.push(if multiline {
                                    Cow::Owned(single_line(&rendered))
                                } else {
                                    Cow::Owned(rendered)
                                });
                                null_flags.push(is_null);
                                complex_states.push(None);
                                continue;
                            }
                            let staged = insert.and_then(|row| row.get(&index));
                            let edited = data_row.and_then(|data| edits.get(&(data, index)));
                            let previewed = preview
                                .as_ref()
                                .filter(|(cells, _)| cells.contains(&(row_index, index)))
                                .map(|(_, value)| value.as_str());
                            let is_null = if insert.is_some() {
                                !matches!(staged, Some(Some(_)))
                            } else {
                                let cell = data_row.and_then(|data| {
                                    source_cell(&rows, &column_order, data, index)
                                });
                                match (edited, previewed) {
                                    (Some(Some(_)), _) | (_, Some(_)) => false,
                                    (Some(None), _) => true,
                                    (None, None) => matches!(cell, Some(CellValue::Null)),
                                }
                            };
                            let display: Cow<'_, str> = if insert.is_some() {
                                match staged {
                                    Some(Some(value)) => Cow::Owned(value.clone()),
                                    Some(None) => Cow::Borrowed(""),
                                    None => Cow::Owned(
                                        column_names
                                            .get(index)
                                            .and_then(|name| {
                                                new_row_hints
                                                    .as_ref()
                                                    .and_then(|hints| hints.get(name))
                                            })
                                            .map(|column| column.hint.clone())
                                            .unwrap_or_else(|| "(Null)".to_string()),
                                    ),
                                }
                            } else if let Some(value) = previewed {
                                Cow::Borrowed(value)
                            } else {
                                match edited {
                                    Some(Some(value)) => Cow::Borrowed(value.as_str()),
                                    Some(None) => Cow::Borrowed(""),
                                    None => {
                                        if is_null {
                                            Cow::Borrowed("")
                                        } else {
                                            data_row
                                                .and_then(|data| {
                                                    source_cell(&rows, &column_order, data, index)
                                                })
                                                .map(cell_display_cow)
                                                .unwrap_or_else(|| Cow::Borrowed(""))
                                        }
                                    }
                                }
                            };
                            // DBeaver's complex-column display (`formatValue`): an empty array
                            // renders blank and an expanded non-empty array renders `[N]`; a
                            // collapsed array / composite renders its native literal text.
                            let mut complex_state: Option<CellComplexState> = None;
                            let mut complex_display: Option<String> = None;
                            if complex_enabled
                                && insert.is_none()
                                && let Some(data) = data_row
                                && let Some(ty) =
                                    column_complex.get(index).and_then(|ty| ty.as_ref())
                                && let Some(parsed) = GridView::parse_complex_cached(
                                    &complex_cache,
                                    (data, index),
                                    display.as_ref(),
                                    ty,
                                )
                            {
                                let expanded = grid_complex::complex_cell_expanded(
                                    &complex_expanded,
                                    data,
                                    index,
                                    &ComplexPath::ROOT,
                                );
                                let view = grid_complex::complex_cell_view(
                                    parsed.as_ref(),
                                    None,
                                    expanded,
                                );
                                let count = parsed.child_count();
                                if count > 0 {
                                    complex_state = Some(CellComplexState {
                                        expandable: true,
                                        expanded,
                                    });
                                }
                                complex_display = Some(view.display);
                            }
                            // Keep the native literal for the full-value tooltip of a complex
                            // cell even when the painted text switched to `[N]`; plain cells only
                            // clone the display text when a tooltip actually needs it.
                            let (display, raw_text) = match complex_display {
                                Some(painted) => {
                                    let multiline = painted.contains(['\r', '\n', '\t']);
                                    let painted_text = if multiline {
                                        Cow::Owned(single_line(&painted))
                                    } else {
                                        Cow::Owned(painted)
                                    };
                                    (painted_text, Some(display.into_owned()))
                                }
                                None => {
                                    let multiline = display.contains(['\r', '\n', '\t']);
                                    let raw_text =
                                        (show_whitespace || multiline).then(|| display.to_string());
                                    let display = if multiline {
                                        Cow::Owned(single_line(&display))
                                    } else {
                                        display
                                    };
                                    (display, raw_text)
                                }
                            };
                            raw_texts.push(raw_text);
                            display_texts.push(display);
                            null_flags.push(is_null);
                            complex_states.push(complex_state);
                        }
                        let rule_colors = color_rules.evaluate(&display_texts, &null_flags);
                        // DBeaver's row-header expander (`LightGrid.getRowState`): a row with any
                        // expandable complex cell shows the collapse icon when every expandable
                        // cell is expanded, otherwise the expand icon.
                        let row_expandable = complex_states
                            .iter()
                            .filter_map(|state| {
                                state
                                    .filter(|state| state.expandable)
                                    .map(|state| state.expanded)
                            })
                            .collect::<Vec<bool>>();
                        let row_has_expander = !row_expandable.is_empty();
                        let row_all_expanded =
                            row_has_expander && row_expandable.iter().all(|expanded| *expanded);
                        let mut row_element = div()
                            .flex()
                            .flex_row()
                            .bg(rgb(base_background))
                            .h(px(GRID_ROW_HEIGHT))
                            .when(frozen_split > 0, |row| row.w_full())
                            .when(!key_page, |row| {
                                // DBeaver's row-number column: 1-based numbers hug the right
                                // edge, the current row keeps its marker and a coloured number,
                                // and clicking anywhere in the gutter selects the whole row.
                                // Like the column headers, the gutter strip wears the header
                                // background and the selected header background when its row
                                // contains selected cells (GridRowRenderer.paint).
                                let gutter_select = action_weak.clone();
                                let gutter_selected_text = theme.text;
                                // Nested complex child rows use DBeaver's `GridRowNested`
                                // number (`<parent>.<child>`, e.g. `2.1`); other rows keep their
                                // base display number so expanding a row does not renumber the
                                // page rows below it.
                                let quick_rows = filtered_rows.as_ref().map(|rows| rows.as_slice());
                                let base_row_number = |origin: Option<GridRow>| -> Option<usize> {
                                    match origin? {
                                        GridRow::Data(data) => identity_display_row(
                                            GridRow::Data(data),
                                            quick_rows,
                                            &inserts,
                                            data_rows,
                                        ),
                                        GridRow::Insert(index) => match quick_rows {
                                            Some(rows) => {
                                                (index < inserts.len()).then(|| rows.len() + index)
                                            }
                                            None => display_of_insert(&inserts, data_rows, index),
                                        },
                                        GridRow::ComplexChild { .. } => None,
                                    }
                                };
                                let row_label = if let Some((data, path)) = complex_child {
                                    let base =
                                        base_row_number(Some(GridRow::Data(data))).unwrap_or(data);
                                    path.row_label(base)
                                } else if complex_blocks.is_empty() {
                                    (row_index + 1).to_string()
                                } else {
                                    base_row_number(origin)
                                        .map(|row| (row + 1).to_string())
                                        .unwrap_or_else(|| (row_index + 1).to_string())
                                };
                                let mut gutter = div()
                                    .id(ui::grid_element_id(b"ggut", grid_id, row_index as u32, 0))
                                    .flex()
                                    .items_center()
                                    .h(px(GRID_ROW_HEIGHT))
                                    .w(px(gutter_width))
                                    .flex_none()
                                    .pl(px(4.0))
                                    .pr(px(5.0))
                                    .gap_1()
                                    .cursor_pointer()
                                    .bg(rgb(if row_has_selection {
                                        theme.tree_selected_bg
                                    } else {
                                        header_background
                                    }))
                                    .hover(move |style| {
                                        style.bg(rgb(if row_has_selection {
                                            theme.tree_selected_bg
                                        } else {
                                            theme.tree_hover_bg
                                        }))
                                    })
                                    // The row divider continues across the gutter, like the
                                    // cells' own bottom lines (GridRowRenderer draws it).
                                    .border_r_1()
                                    .border_b_1()
                                    .border_color(rgb(theme.grid_line))
                                    .on_click(move |event: &ClickEvent, window, cx| {
                                        // DBeaver's row-header double click toggles the row's
                                        // complex expansion (`LightGrid.onMouseDoubleClick`).
                                        if event.click_count() >= 2
                                            && row_has_expander
                                            && origin.is_some()
                                        {
                                            let _ = gutter_select.update(cx, |grid, cx| {
                                                if let Some(target) = origin {
                                                    grid.toggle_complex_row(target, cx);
                                                }
                                            });
                                            return;
                                        }
                                        let _ = gutter_select.update(cx, |grid, cx| {
                                            let columns = grid.state.visible_columns;
                                            if columns > 0 {
                                                grid.state.selection = Some(CellSelection::single(
                                                    (row_index, columns - 1),
                                                    (row_index, 0),
                                                ));
                                            }
                                            window.focus(&grid.focus, cx);
                                            cx.notify();
                                        });
                                    });
                                if has_complex_columns {
                                    if row_has_expander {
                                        let row_toggle = action_weak.clone();
                                        let (icon, hint) = if row_all_expanded {
                                            (
                                                "icons/chevron-down.svg",
                                                complex_row_hint_collapse.clone(),
                                            )
                                        } else {
                                            (
                                                "icons/chevron-right.svg",
                                                complex_row_hint_expand.clone(),
                                            )
                                        };
                                        gutter = gutter.child(
                                            div()
                                                .id(ui::grid_element_id(
                                                    b"grow",
                                                    grid_id,
                                                    row_index as u32,
                                                    0,
                                                ))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .flex_none()
                                                .w(px(grid_complex::COMPLEX_EXPANDER_WIDTH))
                                                .h(px(15.0))
                                                .rounded(px(2.0))
                                                .cursor_pointer()
                                                .tooltip(ui::text_tooltip(hint))
                                                .hover(move |style| {
                                                    style.bg(rgb(theme.tree_hover_bg))
                                                })
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    move |_event: &MouseDownEvent, _window, cx| {
                                                        cx.stop_propagation();
                                                        let Some(target) = origin else {
                                                            return;
                                                        };
                                                        let _ =
                                                            row_toggle.update(cx, |grid, cx| {
                                                                grid.toggle_complex_row(target, cx);
                                                            });
                                                    },
                                                )
                                                .on_click(|_event, _window, cx| {
                                                    cx.stop_propagation();
                                                })
                                                .child(
                                                    svg()
                                                        .path(icon)
                                                        .w(px(10.0))
                                                        .h(px(10.0))
                                                        .flex_none()
                                                        .text_color(rgb(theme.text_muted)),
                                                ),
                                        );
                                    } else {
                                        gutter = gutter.child(
                                            div()
                                                .w(px(grid_complex::COMPLEX_EXPANDER_WIDTH))
                                                .h(px(15.0))
                                                .flex_none(),
                                        );
                                    }
                                }
                                row.child(
                                    gutter
                                        .when(insert.is_some(), |gutter| {
                                            gutter.child(
                                                div()
                                                    .flex_1()
                                                    .text_size(px(11.0))
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(rgb(if row_has_selection {
                                                        gutter_selected_text
                                                    } else {
                                                        theme.primary
                                                    }))
                                                    .child("*"),
                                            )
                                        })
                                        .when(insert.is_none(), |gutter| {
                                            gutter
                                                .when(row_deleted, |gutter| {
                                                    gutter.child(
                                                        div()
                                                            .flex_1()
                                                            .text_size(px(11.0))
                                                            .font_weight(FontWeight::BOLD)
                                                            .text_color(rgb(if row_has_selection {
                                                                gutter_selected_text
                                                            } else {
                                                                theme.danger
                                                            }))
                                                            .child("×"),
                                                    )
                                                })
                                                .when(
                                                    !row_deleted
                                                        && current_row
                                                        && complex_child.is_none(),
                                                    |gutter| {
                                                        gutter.child(
                                                            svg()
                                                                .path("icons/row_marker.svg")
                                                                .w(px(7.0))
                                                                .h(px(7.0))
                                                                .flex_none()
                                                                .text_color(rgb(
                                                                    if row_has_selection {
                                                                        gutter_selected_text
                                                                    } else {
                                                                        theme.primary
                                                                    },
                                                                )),
                                                        )
                                                    },
                                                )
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w(px(0.0))
                                                        .flex()
                                                        .justify_end()
                                                        .text_size(px(11.0))
                                                        .text_color(rgb(if row_has_selection {
                                                            gutter_selected_text
                                                        } else if current_row {
                                                            theme.primary
                                                        } else {
                                                            theme.text_muted
                                                        }))
                                                        .child(row_label),
                                                )
                                        }),
                                )
                            });
                        let find_in_scope = find_scoped
                            .is_none_or(|(first, last)| row_index >= first && row_index <= last);
                        let mut fixed_row_cells: Vec<AnyElement> = Vec::new();
                        let mut scrolling_row_cells: Vec<AnyElement> = Vec::new();
                        for index in 0..column_count {
                            let width = widths.get(index).copied().unwrap_or(GRID_COLUMN_WIDTH);
                            let selected = selection
                                .as_ref()
                                .is_some_and(|selection| selection.contains(row_index, index));
                            // A pending insert row's staged value (`None` = explicit NULL).
                            let staged = insert.and_then(|row| row.get(&index));
                            let edited = data_row.and_then(|data| edits.get(&(data, index)));
                            let previewed = preview
                                .as_ref()
                                .filter(|(cells, _)| cells.contains(&(row_index, index)))
                                .map(|(_, value)| value.clone());
                            // The cell that owns the in-place editor reads as a plain input: no
                            // selection fill behind the transparent editor.
                            let editing_here = matches!(
                                &editing_cell,
                                Some((row, col, _)) if (*row, *col) == (row_index, index)
                            );
                            let pressing_here = !dragged && pressed == Some((row_index, index));
                            let cell_rule =
                                rule_colors.cells.get(index).copied().unwrap_or_default();
                            let rule_background =
                                cell_rule.background.or(rule_colors.row.background);
                            let rule_foreground =
                                cell_rule.foreground.or(rule_colors.row.foreground);
                            let is_null = if complex_child.is_some() {
                                null_flags.get(index).copied().unwrap_or(true)
                            } else if insert.is_some() {
                                !matches!(staged, Some(Some(_)))
                            } else {
                                let cell = data_row.and_then(|data| {
                                    source_cell(&rows, &column_order, data, index)
                                });
                                match (edited, &previewed) {
                                    (Some(Some(_)), _) | (_, Some(_)) => false,
                                    (Some(None), _) => true,
                                    (None, None) => matches!(cell, Some(CellValue::Null)),
                                }
                            };
                            // Only a pending insert's untouched column still shows what the server
                            // would store, muted until typed.
                            let mut align = column_aligns
                                .get(index)
                                .copied()
                                .unwrap_or(GridColumnAlign::Left);
                            // The displayed text was resolved in the row's pre-pass (rules need
                            // every column before rendering); needed before the background so the
                            // find session and same-value marking can test it.
                            let mut display = display_texts
                                .get_mut(index)
                                .map(|slot| std::mem::replace(slot, Cow::Borrowed("")))
                                .unwrap_or(Cow::Borrowed(""));
                            // DBeaver's BooleanStyleSet: when booleans are shown as checkboxes,
                            // the style set decides between the check icons and custom text per
                            // state (checked / unchecked / NULL), including that state's
                            // alignment, font style and colour.
                            let mut bool_icon_state: Option<Option<bool>> = None;
                            let mut bool_text_style: Option<(
                                dbear_config::BooleanStyleFont,
                                Option<u32>,
                            )> = None;
                            let boolean_column = column_types
                                .get(index)
                                .is_some_and(|data_type| is_boolean_data_type(data_type));
                            if show_boolean_as_checkbox
                                && boolean_column
                                && !editing_here
                                && !pressing_here
                                && let Some(state) = boolean_style_state(is_null, display.as_ref())
                            {
                                let style = boolean_value_style(&boolean_style, state);
                                match boolean_style.mode {
                                    dbear_config::BooleanStyleMode::Icon => {
                                        bool_icon_state = Some(state);
                                        align = GridColumnAlign::Center;
                                    }
                                    dbear_config::BooleanStyleMode::Text => {
                                        align = match style.align {
                                            dbear_config::BooleanStyleAlign::Left => {
                                                GridColumnAlign::Left
                                            }
                                            dbear_config::BooleanStyleAlign::Center => {
                                                GridColumnAlign::Center
                                            }
                                            dbear_config::BooleanStyleAlign::Right => {
                                                GridColumnAlign::Right
                                            }
                                        };
                                        let color = style
                                            .color
                                            .as_deref()
                                            .and_then(parse_boolean_style_color);
                                        display = Cow::Owned(boolean_style_text(style, state));
                                        bool_text_style = Some((style.font, color));
                                    }
                                }
                            }
                            let raw_source = raw_texts
                                .get(index)
                                .and_then(|value| value.as_ref())
                                .map(String::as_str);
                            // DBeaver's complex cell link: a non-empty array/composite cell on a
                            // data or nested complex row shows an expand/collapse icon; clicking
                            // it toggles the child rows (State.STATE_COLLAPSED / STATE_EXPANDED +
                            // Tree Expand icon).
                            let complex_state = complex_states.get(index).copied().flatten();
                            let complex_expandable = complex_state
                                .is_some_and(|state| state.expandable)
                                && complex_target.is_some()
                                && insert.is_none()
                                && !editing_here
                                && !pressing_here;
                            let complex_is_expanded =
                                complex_state.is_some_and(|state| state.expanded);
                            // DBeaver's mark-cell-value-occurrences: when a single cell is selected
                            // every other cell holding the same value gets backgroundMatched. The
                            // coarse value kind (alignment class: numeric/boolean/string) must match
                            // too, so numeric 1 and boolean 1 are not mistaken for equal objects.
                            let mark_match = mark_source.as_ref().is_some_and(
                                |(
                                    source_row,
                                    source_col,
                                    source_null,
                                    source_kind,
                                    source_text,
                                )| {
                                    !(*source_row == row_index && *source_col == index)
                                        && *source_null == is_null
                                        && *source_kind == align
                                        && source_text.as_str() == display.as_ref()
                                },
                            );
                            let find_match = find_active
                                && find_in_scope
                                && find_regex.as_ref().is_some_and(|regex| {
                                    !display.is_empty() && regex.is_match(display.as_ref())
                                });
                            let find_scope_bg =
                                find_active && find_scoped.is_some() && find_in_scope;
                            let highlight_match = find_match || mark_match;
                            let find_tinted = highlight_match || find_scope_bg;
                            // The cell's own background before selection/hover decoration, in
                            // DBeaver's getCellBackground order: edits/new rows, colour rules, or
                            // the row's alternating / pending state background.
                            let fill_preview = fill_drag
                                .as_ref()
                                .is_some_and(|drag| drag.previews(row_index, index));
                            let normal_background = if edited.is_some()
                                || staged.is_some()
                                || previewed.is_some()
                                || insert.is_some()
                            {
                                // A new row is amber as a whole, typed into or not.
                                theme.cell_edit_bg
                            } else if !row_deleted && let Some(color) = rule_background {
                                // A staged delete keeps its red row; otherwise a matching data
                                // coloring rule paints the cell (or the whole row via row rules).
                                color
                            } else {
                                base_background
                            };
                            // DBeaver's selection colouring: a selected cell on the default
                            // background is pure selection; one over a custom/edited/odd background
                            // blends 85% selection over 15% of that background. The other cells of
                            // a row that owns a selected cell (selectedRows) get the selection
                            // colour mixed in at 25% (50% first when the cell has its own colour).
                            let selected_cell_color = |normal: u32| {
                                if normal == theme.editor_bg {
                                    theme.grid_selection_bg
                                } else {
                                    ui::blend_color(normal, theme.grid_selection_bg, 15)
                                }
                            };
                            let cell_background = if editing_here || pressing_here {
                                theme.input_bg
                            } else if selected {
                                selected_cell_color(normal_background)
                            } else if find_tinted {
                                // DBeaver's find session / same-value marking: matching cells get
                                // backgroundMatched, the in-selection scope rows the selection
                                // background.
                                if highlight_match {
                                    theme.grid_match_bg
                                } else {
                                    theme.grid_selection_bg
                                }
                            } else if fill_preview {
                                // The range a running fill-handle drag would write, before release.
                                theme.cell_edit_bg
                            } else if row_has_selection && highlight_selected_rows {
                                let selected_color = if normal_background == theme.editor_bg {
                                    theme.grid_selection_bg
                                } else {
                                    ui::blend_color(normal_background, theme.grid_selection_bg, 50)
                                };
                                ui::blend_color(selected_color, normal_background, 25)
                            } else {
                                normal_background
                            };

                            // DBeaver frames the focused cell and the cell under the pointer with a
                            // 2px (grid focused) / 1px contrast rectangle and tints the hovered
                            // cell 12% toward that contrast colour (GridCellRenderer.paint).
                            let hovered = hover_cell == Some((row_index, index))
                                && !editing_here
                                && !pressing_here;
                            let focused = active_cursor == Some((row_index, index))
                                && !editing_here
                                && !pressing_here;
                            let line_color = contrast_color(cell_background);
                            let painted_background = if hovered && !selected {
                                ui::blend_color(line_color, cell_background, 12)
                            } else {
                                cell_background
                            };
                            // A boolean column renders as DBeaver's check icons in icon mode;
                            // false and SQL NULL use their own icons (in 26.0.2 the null icon is
                            // the same empty box). Text mode falls through to the ordinary text
                            // branch with the style's text, alignment, font and colour.
                            let bool_glyph = bool_icon_state.is_some() || bool_text_style.is_some();
                            // DBeaver's link cells: an HTTP(S) URL renders a link glyph at the
                            // leading edge (left aligned) and clicking it opens the system browser.
                            let hyperlink = !bool_glyph
                                && !editing_here
                                && !pressing_here
                                && !is_null
                                && is_hyperlink_text(display.as_ref());
                            // Whitespace decoration (DBeaver's STATE_DECORATED): left-aligned text
                            // cells only, replacing spaces and control characters with visible
                            // symbols drawn in the blended disabled foreground.
                            let decorated = (show_whitespace
                                && matches!(align, GridColumnAlign::Left)
                                && !bool_glyph
                                && !hyperlink
                                && !editing_here
                                && !pressing_here
                                && !is_null
                                && !display.is_empty())
                            .then(|| {
                                let text = raw_source.unwrap_or(display.as_ref());
                                decorate_whitespace(text)
                            });
                            // DBeaver's LightGrid tooltip: a cell whose text is wider than the
                            // column (or holds line breaks) offers its full value (capped to 250
                            // chars + "..." like LightGrid.getCellToolTip).
                            let tooltip_text = if !editing_here
                                && !pressing_here
                                && !bool_glyph
                                && !is_null
                                && !display.is_empty()
                            {
                                let text = raw_source.unwrap_or(display.as_ref());
                                let fk_extra = if fk_column_indices.contains_key(&index)
                                    && data_row.is_some()
                                    && insert.is_none()
                                    && !row_deleted
                                {
                                    15.0
                                } else {
                                    0.0
                                };
                                let link_extra = if hyperlink { 16.0 } else { 0.0 };
                                let available = (width - 12.0 - fk_extra - link_extra).max(1.0);
                                let too_wide = ui::approx_text_wider_than(
                                    text.lines().next().unwrap_or(""),
                                    available,
                                );
                                let multiline = text.contains(['\n', '\r']);
                                (too_wide || multiline).then(|| {
                                    let mut tip: String = text.chars().take(250).collect();
                                    if text.chars().nth(250).is_some() {
                                        tip.push_str("...");
                                    }
                                    tip
                                })
                            } else {
                                None
                            };
                            let cell_indent =
                                complex_child.map_or(0.0, |(_, path)| path.len() as f32 * 5.0);
                            let mut cell_element = div()
                                .id(ui::grid_element_id(
                                    b"gcel",
                                    grid_id,
                                    row_index as u32,
                                    index as u32,
                                ))
                                .relative()
                                .flex()
                                .items_center()
                                .h(px(GRID_ROW_HEIGHT))
                                .w(px(width))
                                .flex_none()
                                // Horizontal padding keeps a value off its neighbour's divider (and
                                // off the previous column's text), so bordered cells read as
                                // separate values instead of one run of characters.
                                .px(px(6.0))
                                // DBeaver's GridCellRenderer indents nested row text by
                                // `row.getLevel() * LEVEL_INDENT` (left-aligned cells).
                                .when(
                                    cell_indent > 0.0 && matches!(align, GridColumnAlign::Left),
                                    |cell| cell.pl(px(6.0 + cell_indent)),
                                )
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .border_r_1()
                                .border_b_1()
                                .border_color(rgb(theme.grid_line))
                                .bg(rgb(painted_background));
                            if complex_expandable {
                                let toggle_weak = action_weak.clone();
                                let target = complex_target;
                                let (icon, hint) = if complex_is_expanded {
                                    ("icons/chevron-down.svg", complex_hint_collapse.clone())
                                } else {
                                    ("icons/chevron-right.svg", complex_hint_expand.clone())
                                };
                                cell_element = cell_element.child(
                                    div()
                                        .id(ui::grid_element_id(
                                            b"gcex",
                                            grid_id,
                                            row_index as u32,
                                            index as u32,
                                        ))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .flex_none()
                                        .w(px(13.0))
                                        .h(px(13.0))
                                        .mr(px(2.0))
                                        .rounded(px(2.0))
                                        .cursor_pointer()
                                        .tooltip(ui::text_tooltip(hint))
                                        .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            move |_event: &MouseDownEvent, _window, cx| {
                                                cx.stop_propagation();
                                                let Some((data, path)) = target else {
                                                    return;
                                                };
                                                let _ = toggle_weak.update(cx, |grid, cx| {
                                                    grid.toggle_complex_cell(data, index, path, cx);
                                                });
                                            },
                                        )
                                        .child(
                                            svg()
                                                .path(icon)
                                                .w(px(10.0))
                                                .h(px(10.0))
                                                .flex_none()
                                                .text_color(rgb(theme.text_muted)),
                                        ),
                                );
                            }
                            if editing_temporal == Some((row_index, index)) {
                                let toggle_weak = action_weak.clone();
                                cell_element = cell_element.relative().pr(px(22.0)).child(
                                    div()
                                        .id(SharedString::from(format!(
                                            "date-toggle-{row_index}-{index}"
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
                                                    row_index, index, window, cx,
                                                );
                                            });
                                        })
                                        .child("…"),
                                );
                            }
                            if editing_enum == Some((row_index, index)) {
                                let toggle_weak = action_weak.clone();
                                cell_element = cell_element.relative().pr(px(22.0)).child(
                                    div()
                                        .id(SharedString::from(format!(
                                            "enum-toggle-{row_index}-{index}"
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
                                        // Keep the editor focused: a blur would end the edit.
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
                            let fg_color = if editing_here || pressing_here {
                                // The in-place editor reads as a normal field, not as a null cell.
                                theme.text
                            } else if selected {
                                theme.grid_selection_text
                            } else if find_tinted {
                                // DBeaver picks the contrast colour over the matched / scope bg.
                                contrast_color(cell_background)
                            } else if let Some((_, color)) = bool_text_style.as_ref() {
                                // DBeaver's getCellForeground: the text-mode boolean style colour
                                // wins over row rules and data-type colours.
                                color.unwrap_or(theme.text)
                            } else if !row_deleted && let Some(color) = rule_foreground {
                                color
                            } else if is_null {
                                theme.text_null
                            } else if let Some(color) = type_colors
                                .as_ref()
                                .and_then(|colors| colors.get(index).copied().flatten())
                            {
                                color
                            } else {
                                theme.text
                            };
                            cell_element = cell_element.text_color(rgb(fg_color));
                            if let Some((font, _)) = bool_text_style.as_ref() {
                                cell_element = match font {
                                    dbear_config::BooleanStyleFont::Normal => cell_element,
                                    dbear_config::BooleanStyleFont::Bold => {
                                        cell_element.font_weight(FontWeight::BOLD)
                                    }
                                    dbear_config::BooleanStyleFont::Italic => cell_element.italic(),
                                };
                            }
                            let dim_null = is_null
                                && bool_text_style.is_none()
                                && !(editing_here || pressing_here || selected || find_tinted)
                                && (row_deleted || rule_foreground.is_none());
                            if dim_null {
                                cell_element = cell_element.font_weight(FontWeight::THIN);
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
                                Some((row, col, input)) if (*row, *col) == (row_index, index) => {
                                    cell_element = cell_element.child(input.clone());
                                }
                                _ => {
                                    if let Some(state) = bool_icon_state {
                                        let icon = match state {
                                            Some(true) => "icons/checked.svg",
                                            Some(false) => "icons/unchecked.svg",
                                            None => "icons/checked_null.svg",
                                        };
                                        cell_element = cell_element
                                            .justify_center()
                                            .child(img(icon).w(px(16.0)).h(px(16.0)).flex_none());
                                    } else if hyperlink {
                                        let url = display.to_string();
                                        let hint = link_open_hint.clone();
                                        cell_element = cell_element.child(
                                            div()
                                                .w_full()
                                                .min_w(px(0.0))
                                                .flex()
                                                .items_center()
                                                .overflow_hidden()
                                                .child(
                                                    div()
                                                        .id(ui::grid_element_id(
                                                            b"glnk",
                                                            grid_id,
                                                            row_index as u32,
                                                            index as u32,
                                                        ))
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .w(px(13.0))
                                                        .h(px(13.0))
                                                        .flex_none()
                                                        .mr(px(3.0))
                                                        .cursor_pointer()
                                                        .tooltip(ui::text_tooltip(hint))
                                                        .on_mouse_down(
                                                            MouseButton::Left,
                                                            move |_event: &MouseDownEvent,
                                                                  _window,
                                                                  cx| {
                                                                cx.stop_propagation();
                                                                cx.open_url(&url);
                                                            },
                                                        )
                                                        .child(
                                                            svg()
                                                                .path("icons/link.svg")
                                                                .w(px(11.0))
                                                                .h(px(11.0))
                                                                .flex_none()
                                                                .text_color(rgb(theme.primary)),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .min_w(px(0.0))
                                                        .overflow_hidden()
                                                        .child(display.into_owned()),
                                                ),
                                        );
                                    } else if matches!(align, GridColumnAlign::Right) {
                                        // A numeric cell hugs the right edge: the outer cell's
                                        // overflow clip then cuts an over-long number at its LEFT,
                                        // keeping the digits that matter (DBeaver's behaviour).
                                        cell_element = cell_element
                                            .justify_end()
                                            .child(div().flex_none().child(display.into_owned()));
                                    } else if matches!(align, GridColumnAlign::Center) {
                                        // DBeaver's centered boolean text style.
                                        cell_element = cell_element
                                            .justify_center()
                                            .child(div().flex_none().child(display.into_owned()));
                                    } else if let Some((decorated, ranges)) = decorated {
                                        let special_color =
                                            ui::blend_color(fg_color, cell_background, 50);
                                        let highlights = ranges.into_iter().map(|(start, end)| {
                                            (
                                                start..end,
                                                HighlightStyle {
                                                    color: Some(rgb(special_color).into()),
                                                    ..Default::default()
                                                },
                                            )
                                        });
                                        let styled = StyledText::new(SharedString::from(decorated))
                                            .with_highlights(highlights);
                                        cell_element = cell_element.child(
                                            div()
                                                .w_full()
                                                .min_w(px(0.0))
                                                .overflow_hidden()
                                                .child(styled),
                                        );
                                    } else {
                                        // Constrain the value to the cell's padded content box:
                                        // gpui's overflow clip is the border box, so an
                                        // unconstrained child would still run into the right
                                        // padding and touch the divider.
                                        cell_element = cell_element.child(
                                            div()
                                                .w_full()
                                                .min_w(px(0.0))
                                                .overflow_hidden()
                                                .child(display.into_owned()),
                                        );
                                    }
                                }
                            }
                            // A foreign-key cell carries DBeaver's reference hint: a small arrow
                            // that jumps to the referenced row. Only data rows with a non-null
                            // value show it (an empty/insert/editing cell has nothing to follow).
                            if let Some(&fk_index) = fk_column_indices.get(&index)
                                && data_row.is_some()
                                && insert.is_none()
                                && !row_deleted
                                && !is_null
                                && !editing_here
                                && !pressing_here
                            {
                                let fk_weak = action_weak.clone();
                                cell_element = cell_element.relative().pr(px(15.0)).child(
                                    div()
                                        .id(ui::grid_element_id(
                                            b"gfka",
                                            grid_id,
                                            row_index as u32,
                                            index as u32,
                                        ))
                                        .absolute()
                                        .right(px(1.0))
                                        .top(px(1.0))
                                        .bottom(px(1.0))
                                        .w(px(13.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .rounded(px(2.0))
                                        .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                                        .tooltip(ui::text_tooltip(fk_goto_hint.clone()))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            move |_event: &MouseDownEvent, window, cx| {
                                                cx.stop_propagation();
                                                let _ = fk_weak.update(cx, |grid, cx| {
                                                    grid.navigate_fk_cell(
                                                        fk_index, row_index, window, cx,
                                                    );
                                                });
                                            },
                                        )
                                        .child(
                                            svg()
                                                .path("icons/reference.svg")
                                                .w(px(10.0))
                                                .h(px(10.0))
                                                .flex_none()
                                                .text_color(rgb(theme.primary)),
                                        ),
                                );
                            }
                            // Excel's fill handle has no visible marker: the bottom-right
                            // corner of the active selection is an invisible drag target (the
                            // pointer turns into a crosshair over it), so the grid stays clean
                            // while a press still snapshots the source block and a drag sets the
                            // extended range.
                            if fill_anchor == Some((row_index, index)) {
                                let fill_weak = action_weak.clone();
                                cell_element = cell_element.relative().child(
                                    div()
                                        .id(SharedString::from(format!(
                                            "grid-fill-{grid_id}-{row_index}-{index}"
                                        )))
                                        .absolute()
                                        .right(px(0.0))
                                        .bottom(px(0.0))
                                        .w(px(10.0))
                                        .h(px(10.0))
                                        .cursor(CursorStyle::Crosshair)
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            move |_event: &MouseDownEvent, window, cx| {
                                                let _ = fill_weak.update(cx, |grid, cx| {
                                                    grid.begin_fill_drag(window, cx);
                                                });
                                                cx.stop_propagation();
                                            },
                                        ),
                                );
                            }
                            // DBeaver's focus/hover frame is drawn over the cell's content
                            // (GridCellRenderer paints it last), 2px while the grid owns the
                            // keyboard and a hairline otherwise.
                            if (focused || hovered) && !editing_here && !pressing_here {
                                let frame = div()
                                    .absolute()
                                    .left(px(1.0))
                                    .right(px(1.0))
                                    .top(px(0.0))
                                    .bottom(px(0.0));
                                let frame = if grid_focused {
                                    frame.border_2()
                                } else {
                                    frame.border_1()
                                };
                                cell_element =
                                    cell_element.child(frame.border_color(rgb(line_color)));
                            }
                            if let Some(tooltip) = tooltip_text {
                                cell_element = cell_element.tooltip(ui::text_tooltip(tooltip));
                            }
                            if frozen_split > 0 && index >= frozen_split {
                                scrolling_row_cells.push(cell_element.into_any_element());
                            } else {
                                fixed_row_cells.push(cell_element.into_any_element());
                            }
                        }
                        row_element = row_element.children(fixed_row_cells);
                        if frozen_split > 0 {
                            row_element = row_element.child(scrolling_column_group(
                                scrolling_row_cells,
                                column_scroll,
                                GRID_ROW_HEIGHT,
                            ));
                        } else {
                            row_element = row_element.children(scrolling_row_cells);
                        }
                        row_element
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
                this.grid_mouse_down(event, window, cx);
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|this, event: &MouseDownEvent, window, cx| {
                this.grid_right_mouse_down(event, window, cx);
            }),
        );

        // With no rows to paint, show the kit's empty state over the *visible* body rather than
        // inside the scrollable column strip: that strip is as wide as every column, so a card
        // centered in it sits off screen as soon as the columns overflow. Anchoring the card to
        // the pane keeps it centered whatever the total width or horizontal scroll is.
        let empty_state: Option<AnyElement> =
            (empty_page && !self.is_busy() && !self.state.columns.is_empty()).then(|| {
                div()
                    .id(ui::grid_element_id(b"gemp", self.state.id, 0, 0))
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(header_height))
                    .bottom(px(if self.grid_scroll_max() > 0.0 {
                        GRID_SCROLLBAR_THICKNESS
                    } else {
                        0.0
                    }))
                    .flex()
                    .items_center()
                    .justify_center()
                    .p_6()
                    .child(
                        Empty::new().flex_none().w(px(420.0)).header(
                            EmptyHeader::new()
                                .media(
                                    EmptyMedia::new()
                                        .with_variant(EmptyMediaVariant::Icon)
                                        .child(Icon::new(IconName::Inbox)),
                                )
                                .title(EmptyTitle::new().child(t!("grid.no_rows").to_string()))
                                .description(
                                    EmptyDescription::new()
                                        .child(t!("grid.no_rows_hint").to_string()),
                                ),
                        ),
                    )
                    .into_any_element()
            });

        let table = div()
            .id("grid-hscroll")
            .flex_1()
            .min_h(px(0.0))
            .min_w(px(0.0))
            .overflow_hidden()
            .track_scroll(&self.hscroll)
            // The pointer left the table strip (toolbar, footer, another pane): drop the cell
            // hover highlight.
            .on_hover(cx.listener(|this, hovered: &bool, _window, cx| {
                if !*hovered && this.hover_cell.take().is_some() {
                    cx.notify();
                }
            }))
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .h_full()
                    .when(frozen_split == 0, |strip| strip.w(px(content_width)))
                    .when(frozen_split > 0, |strip| strip.w_full())
                    .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                        this.grid_mouse_move(event, cx);
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseUpEvent, window, cx| {
                            // A fill drag may end before its window-level listener's first paint
                            // (a very quick press-release); the grid still owns the release.
                            if this.fill_drag.is_some() {
                                this.finish_fill_drag(cx);
                                this.grid_select_end_drag(cx);
                                return;
                            }
                            this.grid_select_end_drag(cx);
                            let press = this.cell_press.take();
                            let dragged = this.cell_dragged;
                            this.cell_dragged = false;
                            if let Some((row, col)) = press
                                && !dragged
                            {
                                // A boolean cell toggles on the single click (DBeaver's checkbox),
                                // both on the first click and on the click that would edit.
                                if this.is_bool_cell(row, col, cx) {
                                    this.toggle_bool_cell((row, col), cx);
                                } else {
                                    // A click selects; a single re-click on the selected cell or
                                    // Enter/typing edits it (Navicat), and a double click follows
                                    // the 双击行为 preference (DBeaver's DoubleClickBehavior).
                                    let reselect = std::mem::take(&mut this.cell_press_reselect);
                                    if event.click_count >= 2 {
                                        this.apply_cell_double_click((row, col), window, cx);
                                    } else if reselect {
                                        this.begin_edit((row, col), None, window, cx);
                                    }
                                }
                            }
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
        if key_page {
            root = root.child(self.render_key_page_bar(theme, cx));
        } else if self.state.key_status.is_some() {
            root = root.child(self.render_key_header(theme));
        }
        if !key_page && self.state.show_toolbar {
            root = root.child(self.render_grid_toolbar(cx));
        }
        // The 字段筛选 popup floats over the body (a panel, not a child window), anchored under its
        // toolbar item; the backdrop behind it dismisses the popup on a click anywhere else.
        if !key_page && self.state.show_toolbar && self.field_filter_open {
            root = root.child(self.render_field_filter_backdrop(cx));
            root = root.child(self.render_field_filter_popup(cx));
        }
        // The header funnel's 值清单 popup: same deferred-over-body layer as the other popups.
        if !key_page && self.state.show_toolbar && self.value_filter_open {
            root = root.child(self.render_value_filter_backdrop(cx));
            root = root.child(self.render_value_filter_popup(cx));
        }
        // DBeaver's Show SQL: statement popup opened from the footer's Show SQL button.
        if !key_page && self.show_sql_open {
            root = root.child(self.render_show_sql_backdrop(cx));
            root = root.child(self.render_show_sql_popup(cx));
        }
        // The pane's own window-space bounds, so the popup can be positioned inside it. The root's
        // children are the toolbar plus the body/controls, so the pane rectangle is their *union* —
        // the toolbar alone would report the pane's width but only its own 28px height, which used
        // to pin the popup's field list to its minimum height.
        let pane_bounds = self.grid_pane_bounds.clone();
        let pane_weak = self.self_weak.clone();
        root = root.on_children_prepainted(move |bounds, _window, cx| {
            let union = bounds.iter().copied().reduce(|a, b| a.union(&b));
            if let Some(union) = union {
                *pane_bounds.borrow_mut() = union;
                let width = f32::from(union.size.width);
                let _ = pane_weak.update(cx, |grid, cx| {
                    if (grid.pane_width - width).abs() > 0.5 {
                        grid.pane_width = width;
                        cx.notify();
                    }
                });
            }
        });
        // A running fill drag listens at the window level (capture phase), so the target row keeps
        // following the pointer even when it leaves the grid's rows, and the release is never
        // missed. The listeners are registered from a paint pass, which is the only place gpui
        // accepts window event listeners, and re-registered every frame while the drag lasts.
        if self.fill_drag.is_some() {
            let fill_weak = self.self_weak.clone();
            root = root.child(
                canvas(
                    |_bounds, _window, _cx| {},
                    move |_bounds, _hitbox, window, _cx| {
                        let move_weak = fill_weak.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _window, cx| {
                            if phase != DispatchPhase::Capture {
                                return;
                            }
                            let _ = move_weak.update(cx, |grid, cx| {
                                grid.fill_drag_move(event.position, cx);
                            });
                        });
                        let up_weak = fill_weak.clone();
                        window.on_mouse_event(move |_event: &MouseUpEvent, phase, _window, cx| {
                            if phase != DispatchPhase::Capture {
                                return;
                            }
                            let _ = up_weak.update(cx, |grid, cx| {
                                grid.finish_fill_drag(cx);
                            });
                        });
                    },
                )
                .absolute()
                .inset_0(),
            );
        }
        // A selection drag may leave the row strip (to auto-scroll past the last visible row):
        // the strip stops receiving mouse moves/releases there, so a window-level listener keeps
        // extending the selection and ends the drag even when the button is released outside.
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
        // Surface a failed fetch above the table. A running one is the centered overlay over the
        // body (or the status bar for a grid without one) — never a row of its own, which would
        // push the rows down and back up on every refresh.
        if let Some(error) = self.state.error.clone() {
            root = root.child(
                div()
                    .id("grid-error")
                    .flex_none()
                    .px_3()
                    .py_1()
                    .bg(rgb(theme.danger))
                    .text_color(rgb(theme.danger_foreground))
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
                // The keyboard context lives on the whole body, not on the row list: with no rows
                // to paint the list is covered by the empty state, and the body is the common
                // ancestor of both (and of the scrollbars).
                .key_context(GRID_CONTEXT)
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    this.grid_key(event, window, cx);
                }))
                // Keyboard commands (keymap): F5 refresh and the spreadsheet jumps.
                .on_action(cx.listener(|this, _: &GridRefresh, _window, cx| this.refresh(cx)))
                .on_action(cx.listener(|this, _: &GridInsertRow, window, cx| {
                    // Insert is an editing gesture: while a cell editor (or the date picker) holds the
                    // keyboard, it must not append a row behind the editor.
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
                .on_action(cx.listener(|this, _: &GridNavigateLink, _window, cx| {
                    if this.cell_editor.is_none() && this.date_picker.is_none() {
                        this.navigate_link_cell(cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &GridEditValue, window, cx| {
                    this.open_value_editor(window, cx)
                }))
                .on_action(cx.listener(|this, _: &GridValuePanel, window, cx| {
                    this.toggle_value_panel(window, cx)
                }))
                .on_action(cx.listener(|this, _: &GridFind, window, cx| this.open_find(window, cx)))
                .on_action(cx.listener(|this, _: &GridCalcPanel, window, cx| {
                    this.toggle_calc_panel(window, cx)
                }))
                .on_action(cx.listener(|this, _: &GridRecordView, window, cx| {
                    this.toggle_record_view(window, cx)
                }))
                .on_action(cx.listener(|this, _: &GridGroupingPanel, window, cx| {
                    this.toggle_grouping_panel(window, cx)
                }))
                .on_action(cx.listener(|this, _: &GridColumnMenu, window, cx| {
                    this.open_column_menu_for_selection(window, cx)
                }))
                .on_action(cx.listener(|this, _: &GridFilterByValue, _window, cx| {
                    this.open_value_filter_for_selection(cx)
                }))
                .on_action(cx.listener(|this, _: &GridPageUp, _window, cx| {
                    this.grid_jump(super::grid_input::GridJump::PageUp, false, cx)
                }))
                .on_action(cx.listener(|this, _: &GridPageDown, _window, cx| {
                    this.grid_jump(super::grid_input::GridJump::PageDown, false, cx)
                }))
                .on_action(cx.listener(|this, _: &GridSelectPageUp, _window, cx| {
                    this.grid_jump(super::grid_input::GridJump::PageUp, true, cx)
                }))
                .on_action(cx.listener(|this, _: &GridSelectPageDown, _window, cx| {
                    this.grid_jump(super::grid_input::GridJump::PageDown, true, cx)
                }))
                .on_action(cx.listener(|this, _: &GridRowStart, _window, cx| {
                    this.grid_jump(super::grid_input::GridJump::RowStart, false, cx)
                }))
                .on_action(cx.listener(|this, _: &GridRowEnd, _window, cx| {
                    this.grid_jump(super::grid_input::GridJump::RowEnd, false, cx)
                }))
                .on_action(cx.listener(|this, _: &GridFirstCell, _window, cx| {
                    this.grid_jump(super::grid_input::GridJump::First, false, cx)
                }))
                .on_action(cx.listener(|this, _: &GridLastCell, _window, cx| {
                    this.grid_jump(super::grid_input::GridJump::Last, false, cx)
                }))
                .on_action(cx.listener(|this, _: &GridNextCell, _window, cx| {
                    this.grid_jump(super::grid_input::GridJump::Next, false, cx)
                }))
                .on_action(cx.listener(|this, _: &GridPrevCell, _window, cx| {
                    this.grid_jump(super::grid_input::GridJump::Prev, false, cx)
                }))
                .on_action(cx.listener(|this, _: &GridRowFirst, _window, cx| {
                    this.grid_row_nav(super::grid_fetch::RowNav::First, cx)
                }))
                .on_action(cx.listener(|this, _: &GridRowPrevious, _window, cx| {
                    this.grid_row_nav(super::grid_fetch::RowNav::Previous, cx)
                }))
                .on_action(cx.listener(|this, _: &GridRowNext, _window, cx| {
                    this.grid_row_nav(super::grid_fetch::RowNav::Next, cx)
                }))
                .on_action(cx.listener(|this, _: &GridRowLast, _window, cx| {
                    this.grid_row_nav(super::grid_fetch::RowNav::Last, cx)
                }))
                .on_action(
                    cx.listener(|this, _: &GridFetchPage, _window, cx| this.fetch_next_page(cx)),
                )
                .on_action(
                    cx.listener(|this, _: &GridFetchAll, _window, cx| this.read_all_data(cx)),
                )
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
                    // The wheel handler must ignore events aimed at an overlay above the grid —
                    // the combobox popup covers the window with `.occlude()`. A plain rectangle
                    // test on the grid bounds cannot see that, so insert a hitbox and use gpui's
                    // occlusion-aware `should_handle_scroll` instead.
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
                                        // A horizontal trackpad swipe pans the columns; the
                                        // vertical wheel keeps driving vertical scrolling. A
                                        // horizontal gesture is claimed even when the columns
                                        // cannot pan any further: the row list scrolls on one
                                        // axis only and gpui maps a delta with no room on its
                                        // axis onto the other, so letting such an event bubble
                                        // made a swipe past the last column roll the rows
                                        // instead of doing nothing. A vertical delta is left to
                                        // bubble at the table's edges, where the wheel scroll
                                        // cannot move any further either.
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
                                    // Scrolling is an implicit commit of an in-place cell
                                    // editor, and dropping that editor also drops the keyboard
                                    // focus it held — after which Ctrl+C, the arrow keys and
                                    // Delete would silently do nothing. Hand focus back to the
                                    // grid so its shortcuts keep working.
                                    window.focus(&grid_focus, cx);
                                }
                            });
                        },
                    )
                    .absolute()
                    .inset_0()
                })
                // A fetch in progress is a centered table state, not a small glyph in the toolbar,
                // so a slow query is unmistakable. The overlay floats over the body and never
                // changes the layout.
                .when(self.is_busy(), |body| {
                    body.child(self.render_loading_overlay())
                })
                // The empty state floats over the visible pane instead of sitting inside the
                // horizontally scrollable strip, so wide tables cannot push it off screen.
                .when_some(empty_state, |body, empty| body.child(empty))
                .when(
                    self.find_open && !key_page && self.record_view.is_none(),
                    |body| body.child(self.render_find_overlay(header_height, cx)),
                ),
        );

        // F2's value editor sits under the rows, above the footer (as in Navicat). The Calc panel
        // shares that band; opening one closes the other.
        if let Some(panel) = self.render_value_editor(window, cx) {
            root = root.child(panel);
        }
        if let Some(panel) = self.render_calc_panel(cx) {
            root = root.child(panel);
        }
        if let Some(panel) = self.render_grouping_panel(cx) {
            root = root.child(panel);
        }

        if key_page {
            root = root.child(self.render_key_page_footer(theme, cx));
        } else if self.state.show_footer {
            root = root.child(self.render_grid_controls(cx));
        }

        // DBeaver's scroll-to-end next-segment read: queue one check after this frame's layout
        // when the last loaded row is on screen (auto-fetch is on by default).
        self.maybe_schedule_auto_fetch(cx);

        root.on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
            if event.pressed_button.is_none() {
                this.update_hover_cell(event.position, cx);
            }
            this.grid_hscroll_drag(event, cx);
            this.grid_vscroll_drag(event, cx);
            this.grid_column_drag(event, cx);
            this.field_filter_drag_move(event, cx);
            this.column_header_drag_move(event, cx);
            this.value_resize_drag(event, cx);
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, _event: &MouseUpEvent, _window, cx| {
                let h = this.hscroll_grab.take().is_some();
                let v = this.vscroll_grab.take().is_some();
                let c = this.column_resize.take().is_some();
                if this.field_filter_drag.is_some() {
                    this.field_filter_drag = None;
                    cx.notify();
                }
                this.finish_column_header_drag(cx);
                this.value_resize_end(cx);
                if h || v || c {
                    cx.notify();
                }
            }),
        )
        .into_any_element()
    }
}

/// The clipped, horizontally panned group holding the columns after a frozen field. The group is
/// `flex_1` so it takes the rest of its row; the absolutely positioned inner strip is moved by the
/// grid's own column offset, which keeps the frozen group before it fixed.
pub(super) fn scrolling_column_group(
    cells: Vec<AnyElement>,
    scroll: f32,
    height: f32,
) -> AnyElement {
    div()
        .relative()
        .flex_1()
        .min_w(px(0.0))
        .h(px(height))
        .overflow_hidden()
        .child(
            div()
                .absolute()
                .left(px(-scroll))
                .top(px(0.0))
                .h(px(height))
                .flex()
                .flex_row()
                .children(cells),
        )
        .into_any_element()
}

/// The cell a display column reads from. The rows keep the engine's column order (so a field-layout
/// change never has to touch them), so the display column index is mapped back through the layout.
pub(super) fn source_cell<'a>(
    rows: &'a [Vec<CellValue>],
    column_order: &[usize],
    row: usize,
    col: usize,
) -> Option<&'a CellValue> {
    let source = column_order.get(col).copied().unwrap_or(col);
    rows.get(row)?.get(source)
}

/// A cell's display text, borrowing text/bool/null cells instead of cloning the whole string
/// into every rendered frame (a large CLOB/JSON cell used to be cloned once per visible row per
/// frame; only numeric/binary values need a formatting allocation).
pub(super) fn cell_display_cow(cell: &CellValue) -> Cow<'_, str> {
    match cell {
        CellValue::Null => Cow::Borrowed("NULL"),
        CellValue::Bool(true) => Cow::Borrowed("true"),
        CellValue::Bool(false) => Cow::Borrowed("false"),
        CellValue::Text(text) => Cow::Borrowed(text.as_str()),
        other => Cow::Owned(other.as_display()),
    }
}

/// The effective display text of one grid cell (staged edit, then the row value), borrowing from
/// the row buffer when possible.
fn effective_cell_text<'a>(
    rows: &'a [Vec<CellValue>],
    column_order: &[usize],
    edits: &'a std::collections::BTreeMap<(usize, usize), Option<String>>,
    data: usize,
    col: usize,
) -> Option<Cow<'a, str>> {
    if let Some(edited) = edits.get(&(data, col)) {
        return edited.as_deref().map(Cow::Borrowed);
    }
    match source_cell(rows, column_order, data, col) {
        Some(CellValue::Null) | None => None,
        Some(cell) => Some(cell_display_cow(cell)),
    }
}

/// DBeaver's `UIStyles.getContrastColor`: white on a dark background, black on a bright one.
/// The grid draws its focused and hovered cell frame with this colour, so the frame is always
/// visible whatever cell colour sits behind it.
fn contrast_color(color: u32) -> u32 {
    let red = ((color >> 16) & 0xff) as f32;
    let green = ((color >> 8) & 0xff) as f32;
    let blue = (color & 0xff) as f32;
    let luminance = 1.0 - (0.299 * red + 0.587 * green + 0.114 * blue) / 255.0;
    if luminance > 0.5 { 0xffffff } else { 0x000000 }
}

/// DBeaver's `SpreadsheetPresentation.isHyperlinkText`: a cell whose display text is an HTTP(S)
/// URL is rendered as a link cell (link glyph at the leading edge, click opens the browser).
pub(super) fn is_hyperlink_text(text: &str) -> bool {
    let Some(rest) = text
        .strip_prefix("https://")
        .or_else(|| text.strip_prefix("http://"))
    else {
        return false;
    };
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    host_end > 0
        && !rest
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
}

/// DBeaver's `GridCellRenderer.SPECIAL_CHARACTERS_MAP`, in its match order: whitespace and
/// control characters become visible symbols in the whitespace-decoration mode.
const SPECIAL_CHARACTERS: &[(&str, &str)] = &[
    (" ", "·"),
    ("\r\n", "¶"),
    ("\r", "¶"),
    ("\n", "¶"),
    ("\t", "»"),
    ("\u{3000}", "°"),
    ("\u{200b}", "█"),
    ("\0", "NUL"),
    ("\u{1}", "SOH"),
    ("\u{2}", "STX"),
    ("\u{3}", "ETX"),
    ("\u{4}", "EOT"),
    ("\u{5}", "ENQ"),
    ("\u{6}", "ACK"),
    ("\u{7}", "BEL"),
    ("\u{8}", "BS"),
    ("\u{b}", "VT"),
    ("\u{c}", "FF"),
    ("\u{e}", "SO"),
    ("\u{f}", "SI"),
    ("\u{10}", "DLE"),
    ("\u{11}", "DC1"),
    ("\u{12}", "DC2"),
    ("\u{13}", "DC3"),
    ("\u{14}", "DC4"),
    ("\u{15}", "NAK"),
    ("\u{16}", "SYN"),
    ("\u{17}", "ETB"),
    ("\u{18}", "CAN"),
    ("\u{19}", "EM"),
    ("\u{1a}", "SUB"),
    ("\u{1b}", "ESC"),
    ("\u{1c}", "FS"),
    ("\u{1d}", "GS"),
    ("\u{1e}", "RS"),
    ("\u{1f}", "US"),
    ("\u{7f}", "DEL"),
];

/// Map a cell's text to its whitespace-decorated form (DBeaver's `drawCellTextDecorated`) and
/// return the decorated string plus the byte ranges of the replacement symbols (which are drawn
/// in the blended disabled foreground). The walked prefix is capped well beyond any column width
/// so a huge value cannot cost a full scan.
fn decorate_whitespace(text: &str) -> (String, Vec<(usize, usize)>) {
    let text = if text.len() > 4000 {
        let mut end = 4000;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        &text[..end]
    } else {
        text
    };
    let mut out = String::with_capacity(text.len());
    let mut ranges = Vec::new();
    let mut index = 0usize;
    while index < text.len() {
        let rest = &text[index..];
        let mut matched = None;
        for &(expected, replacement) in SPECIAL_CHARACTERS {
            if rest.starts_with(expected) {
                matched = Some((expected.len(), replacement));
                break;
            }
        }
        if let Some((len, replacement)) = matched {
            let start = out.len();
            out.push_str(replacement);
            ranges.push((start, out.len()));
            index += len;
        } else {
            let character = rest.chars().next().unwrap();
            out.push(character);
            index += character.len_utf8();
        }
    }
    (out, ranges)
}

/// The data-type colouring colour for a column (DBeaver's `colorizeDataTypes` foregrounds).
/// DBeaver's odd-row test (`SpreadsheetPresentation.getCellBackground`): the 0-based visual row
/// number belongs to an odd batch when `rowNumber % (batchSize * 2) < batchSize`.
fn is_odd_row_batch(row_index: usize, row_batch_size: usize) -> bool {
    let batch = row_batch_size.max(1);
    row_index % (batch * 2) < batch
}

/// DBeaver's `LightGrid.packColumns` fat-column cap: when the auto widths overflow the viewport,
/// columns taking more than `max_percent`% of its width are narrowed in ascending width order,
/// sharing the remaining space (each at least `max_percent`% of the viewport) so short columns
/// keep their content width.
fn cap_fat_columns(widths: &mut [f32], available_width: f32, max_percent: u32) {
    let total: f32 = widths.iter().sum();
    if available_width <= 0.0 || total <= available_width {
        return;
    }
    let max_percent = max_percent.min(100);
    let mut normal_width = 0.0f32;
    let mut fat: Vec<usize> = Vec::new();
    for (index, &width) in widths.iter().enumerate() {
        let percent = (width / available_width * 100.0) as i32;
        if percent > max_percent as i32 {
            fat.push(index);
        } else {
            normal_width += width;
        }
    }
    if fat.is_empty() {
        return;
    }
    fat.sort_by(|&a, &b| widths[a].total_cmp(&widths[b]));
    let mut remaining = available_width - normal_width;
    let min_auto = max_percent as f32 / 100.0 * available_width;
    let count = fat.len();
    for (position, index) in fat.into_iter().enumerate() {
        let share = (remaining / (count - position) as f32).max(min_auto);
        let capped = widths[index].min(share);
        widths[index] = capped;
        remaining -= capped;
    }
}

fn grid_data_type_color(data_type: &str, theme: Theme) -> u32 {
    let base = data_type
        .split(['(', ' ', '\t'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if base == "boolean" || base == "bool" || base == "bit" {
        theme.grid_type_boolean
    } else if is_temporal_type(data_type) || base.starts_with("time") || base.starts_with("date") {
        theme.grid_type_datetime
    } else if is_numeric_data_type(data_type) {
        theme.grid_type_numeric
    } else if matches!(
        base.as_str(),
        "binary"
            | "varbinary"
            | "blob"
            | "tinyblob"
            | "mediumblob"
            | "longblob"
            | "bytea"
            | "raw"
            | "longraw"
            | "image"
            | "bfile"
    ) {
        theme.grid_type_binary
    } else {
        theme.grid_type_string
    }
}

/// One grid header cell's text: the field name, with the field's comment under it when the 数据
/// option is on (the data type itself stays in the header's type icon and the tooltip). Every line
/// is clipped to the column, and hovering always offers the full details — name, type and comment —
/// so a narrow column never hides the field's annotation.
fn header_cell_text(
    id: gpui::ElementId,
    column: &dbear_core::ColumnInfo,
    width: f32,
    show_comments: bool,
    filtered: bool,
    position: Option<usize>,
    align: GridColumnAlign,
    theme: Theme,
) -> AnyElement {
    // DBeaver's 显示列位置 appends the column's ordinal position ("name (3)") to the header
    // label; the tooltip still quotes the bare field name.
    let name = match position {
        Some(position) => format!("{} ({position})", column.name),
        None => column.name.clone(),
    };
    // DBeaver's getFont bolds the header of a column that carries a filter condition.
    let weight = if filtered {
        FontWeight::BOLD
    } else {
        FontWeight::SEMIBOLD
    };
    // The comment line is only painted when the 数据 option is on. The header's type icon, sort
    // badge and filter funnel sit beside the name, so subtract the same chrome the width fitting
    // reserves.
    let text_width = (width - crate::session::header_chrome_width(column)).max(16.0);
    let name_cut = ui::approx_text_width(&name) > text_width;
    let comment_shown = show_comments && !column.comment.is_empty();
    let comment_cut = comment_shown && ui::approx_text_width(&column.comment) > text_width;
    // The hover tooltip always carries the full details (name, type, comment) so a column narrow
    // enough to clip anything still shows them all without being resized. Built in one string
    // instead of cloning each field into a `Vec` and joining it.
    let has_details = !column.data_type.is_empty() || !column.comment.is_empty();
    let tooltip = (name_cut || comment_cut || has_details).then(|| {
        let mut tooltip =
            String::with_capacity(name.len() + column.data_type.len() + column.comment.len() + 2);
        tooltip.push_str(&column.name);
        if !column.data_type.is_empty() {
            tooltip.push('\n');
            tooltip.push_str(&column.data_type);
        }
        if !column.comment.is_empty() {
            tooltip.push('\n');
            tooltip.push_str(&column.comment);
        }
        tooltip
    });

    let mut container = div()
        .id(id)
        .flex()
        .flex_1()
        .min_w(px(0.0))
        .overflow_hidden();
    if let Some(tooltip) = tooltip {
        container = container.tooltip(ui::text_tooltip(tooltip));
    }
    let text = if comment_shown {
        let mut lines = div()
            .flex()
            .flex_col()
            .justify_center()
            .when(matches!(align, GridColumnAlign::Right), |lines| {
                lines.items_end()
            })
            .when(matches!(align, GridColumnAlign::Center), |lines| {
                lines.items_center()
            })
            .w_full()
            .min_w(px(0.0))
            .child(div().truncate().font_weight(weight).child(name));
        if comment_shown {
            lines = lines.child(
                div()
                    .truncate()
                    .text_size(px(10.0))
                    .text_color(rgb(theme.text_muted))
                    .child(column.comment.clone()),
            );
        }
        lines.into_any_element()
    } else {
        // A right-aligned header hugs the right edge; an over-long name clips at its left so the
        // visible tail keeps matching the clipped numeric values below it.
        let name_line = || div().font_weight(weight).child(name.clone());
        match align {
            GridColumnAlign::Right => div()
                .w_full()
                .min_w(px(0.0))
                .overflow_hidden()
                .flex()
                .justify_end()
                .child(name_line())
                .into_any_element(),
            GridColumnAlign::Center => div()
                .w_full()
                .min_w(px(0.0))
                .overflow_hidden()
                .flex()
                .justify_center()
                .child(name_line())
                .into_any_element(),
            GridColumnAlign::Left => div()
                .w_full()
                .min_w(px(0.0))
                .truncate()
                .font_weight(weight)
                .child(name)
                .into_any_element(),
        }
    };
    container.child(text).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whitespace_decoration_maps_visible_symbols() {
        let (text, ranges) = decorate_whitespace("a b\tc\n");
        assert_eq!(text, "a·b»c¶");
        assert_eq!(ranges.len(), 3);
        assert_eq!(&text[ranges[0].0..ranges[0].1], "·");
        let (text, ranges) = decorate_whitespace("plain");
        assert_eq!(text, "plain");
        assert!(ranges.is_empty());
    }

    #[test]
    fn data_type_colors_follow_column_kinds() {
        let theme = Theme::light();
        assert_eq!(
            grid_data_type_color("integer", theme),
            theme.grid_type_numeric
        );
        assert_eq!(
            grid_data_type_color("timestamp with time zone", theme),
            theme.grid_type_datetime
        );
        assert_eq!(grid_data_type_color("bytea", theme), theme.grid_type_binary);
        assert_eq!(
            grid_data_type_color("boolean", theme),
            theme.grid_type_boolean
        );
        assert_eq!(grid_data_type_color("text", theme), theme.grid_type_string);
    }

    #[test]
    fn hyperlink_text_matches_dbeaver_url_rule() {
        assert!(is_hyperlink_text("http://example.com"));
        assert!(is_hyperlink_text("https://example.com/a?b=1#c"));
        assert!(!is_hyperlink_text("ftp://example.com"));
        assert!(!is_hyperlink_text("https://"));
        assert!(!is_hyperlink_text("https://example.com/a b"));
        assert!(!is_hyperlink_text(" HTTP://example.com"));
        assert!(!is_hyperlink_text(""));
    }

    #[test]
    fn contrast_color_flips_on_background_luminance() {
        assert_eq!(contrast_color(0x000000), 0xffffff);
        assert_eq!(contrast_color(0xffffff), 0x000000);
        assert_eq!(contrast_color(0x2563eb), 0xffffff);
        assert_eq!(contrast_color(0x00ffff), 0x000000);
    }

    #[test]
    fn odd_row_batches_follow_row_batch_size() {
        assert!(is_odd_row_batch(0, 1));
        assert!(!is_odd_row_batch(1, 1));
        assert!(is_odd_row_batch(2, 1));
        assert!(is_odd_row_batch(0, 2));
        assert!(is_odd_row_batch(1, 2));
        assert!(!is_odd_row_batch(2, 2));
        assert!(!is_odd_row_batch(3, 2));
        assert!(is_odd_row_batch(4, 2));
        // A zero batch size is treated as one, like DBeaver's guard.
        assert!(is_odd_row_batch(0, 0));
        assert!(!is_odd_row_batch(1, 0));
    }

    #[test]
    fn fat_columns_cap_to_max_share() {
        let mut widths = [100.0, 100.0, 500.0];
        cap_fat_columns(&mut widths, 600.0, 30);
        assert_eq!(widths, [100.0, 100.0, 400.0]);

        let mut widths = [100.0, 450.0, 450.0];
        cap_fat_columns(&mut widths, 600.0, 30);
        assert_eq!(widths, [100.0, 250.0, 250.0]);

        // Fits already: untouched.
        let mut widths = [100.0, 100.0];
        cap_fat_columns(&mut widths, 600.0, 30);
        assert_eq!(widths, [100.0, 100.0]);
    }

    #[test]
    fn alignment_follows_right_justify_and_boolean_switches() {
        assert_eq!(
            grid_column_alignment_with("integer", true, true, true),
            GridColumnAlign::Right
        );
        assert_eq!(
            grid_column_alignment_with("integer", true, false, true),
            GridColumnAlign::Left
        );
        assert_eq!(
            grid_column_alignment_with("timestamp", true, true, false),
            GridColumnAlign::Left
        );
        assert_eq!(
            grid_column_alignment_with("boolean", true, true, true),
            GridColumnAlign::Center
        );
        assert_eq!(
            grid_column_alignment_with("bit", false, true, true),
            GridColumnAlign::Left
        );
        assert_eq!(
            grid_column_alignment_with("text", false, false, false),
            GridColumnAlign::Left
        );
    }

    #[test]
    fn column_name_index_matches_like_position() {
        let index = ColumnNameIndex::new(Arc::new(vec![
            "Id".to_string(),
            "User_Name".to_string(),
            "id".to_string(),
        ]));
        // Case-insensitive, and a duplicate name keeps the first display column, like `position`.
        assert_eq!(index.get("id"), Some(0));
        assert_eq!(index.get("ID"), Some(0));
        assert_eq!(index.get("user_name"), Some(1));
        assert_eq!(index.get("USER_NAME"), Some(1));
        assert_eq!(index.get("missing"), None);
        // Non-ASCII names only match byte-for-byte, like `eq_ignore_ascii_case`.
        let index = ColumnNameIndex::new(Arc::new(vec!["名称".to_string()]));
        assert_eq!(index.get("名称"), Some(0));
        assert_eq!(index.get("名稱"), None);
    }

    #[test]
    fn boolean_style_helpers_follow_dbeaver_states() {
        assert_eq!(boolean_style_state(true, ""), Some(None));
        assert_eq!(boolean_style_state(false, "1"), Some(Some(true)));
        assert_eq!(boolean_style_state(false, "0"), Some(Some(false)));
        assert_eq!(boolean_style_state(false, "maybe"), None);

        let styles = dbear_config::BooleanStyleSettings::default();
        assert_eq!(boolean_style_text(&styles.checked, Some(true)), "[v]");
        assert_eq!(boolean_style_text(&styles.unchecked, Some(false)), "[ ]");
        assert_eq!(boolean_style_text(&styles.null, None), "[NULL]");
        assert_eq!(
            boolean_style_text(
                &dbear_config::BooleanValueStyle {
                    text: "YES".to_string(),
                    ..Default::default()
                },
                Some(true)
            ),
            "YES"
        );
        assert_eq!(parse_boolean_style_color("#12AB34"), Some(0x12ab34));
        assert_eq!(parse_boolean_style_color("12ab34"), Some(0x12ab34));
        assert_eq!(parse_boolean_style_color("bad"), None);
    }

    #[test]
    fn column_remap_follows_freeze_and_reorder() {
        // Freezing natural column 2 moves it to the front: old display 2 -> new display 0.
        assert_eq!(
            super::column_position_remap(&[0, 1, 2, 3], &[2, 0, 1, 3]),
            Some(vec![1, 2, 0, 3])
        );
        // Hiding moves the hidden column to the tail; its index still follows.
        assert_eq!(
            super::column_position_remap(&[0, 1, 2], &[0, 2, 1]),
            Some(vec![0, 2, 1])
        );
        assert_eq!(super::column_position_remap(&[0, 1], &[0]), None);
    }
}
