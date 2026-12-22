//! DBeaver's Calc panel: aggregate statistics for the selected cells.
//!
//! The panel sits under the grid (above the footer), like DBeaver's "Calc" result panel. It
//! computes its functions locally over the loaded page (plus pending edits and inserted rows), so
//! it works on every engine and on read-only query results without sending SQL to the server.
//! The nine DBeaver aggregate functions live in [`CalcFunction`]: Count, Count Distinct, Count
//! Nulls, Sum, Average, Minimum, Maximum, Median and Mode.
//!
//! Its controls mirror DBeaver's aggregate panel: an add-function picker (the missing functions),
//! a remove button for the selected function row, Reset (back to Count + Count Distinct), the
//! "Group by columns" switch that reports every selected column separately, and the numbers /
//! strings aggregation switch that decides whether numeric-looking text is compared as numbers or
//! as text.

use super::grid_toolbar::{NumericCell, NumericSum, format_numeric_sum, parse_numeric_text};
use super::*;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

/// The panel's height, in px — the same compact band as the F2 value viewer.
const CALC_PANEL_HEIGHT: f32 = 190.0;
/// Width of the function-name column in the panel's two-column list.
const CALC_NAME_WIDTH: f32 = 210.0;

/// One DBeaver Calc aggregate function.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum CalcFunction {
    Count,
    CountDistinct,
    CountNulls,
    Sum,
    Average,
    Minimum,
    Maximum,
    Median,
    Mode,
}

impl CalcFunction {
    /// Every function, in the order DBeaver registers and offers them.
    pub(super) const ALL: [CalcFunction; 9] = [
        CalcFunction::Count,
        CalcFunction::CountDistinct,
        CalcFunction::CountNulls,
        CalcFunction::Sum,
        CalcFunction::Average,
        CalcFunction::Minimum,
        CalcFunction::Maximum,
        CalcFunction::Median,
        CalcFunction::Mode,
    ];

    /// The functions DBeaver enables when the panel has no saved selection.
    pub(super) const DEFAULTS: [CalcFunction; 2] =
        [CalcFunction::Count, CalcFunction::CountDistinct];

    pub(super) fn id(self) -> &'static str {
        match self {
            CalcFunction::Count => "count",
            CalcFunction::CountDistinct => "countDistinct",
            CalcFunction::CountNulls => "countNulls",
            CalcFunction::Sum => "sum",
            CalcFunction::Average => "avg",
            CalcFunction::Minimum => "min",
            CalcFunction::Maximum => "max",
            CalcFunction::Median => "median",
            CalcFunction::Mode => "mode",
        }
    }

    pub(super) fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|function| function.id() == id)
    }

    pub(super) fn label_key(self) -> &'static str {
        match self {
            CalcFunction::Count => "grid.calc.fn.count",
            CalcFunction::CountDistinct => "grid.calc.fn.count_distinct",
            CalcFunction::CountNulls => "grid.calc.fn.count_nulls",
            CalcFunction::Sum => "grid.calc.fn.sum",
            CalcFunction::Average => "grid.calc.fn.average",
            CalcFunction::Minimum => "grid.calc.fn.minimum",
            CalcFunction::Maximum => "grid.calc.fn.maximum",
            CalcFunction::Median => "grid.calc.fn.median",
            CalcFunction::Mode => "grid.calc.fn.mode",
        }
    }
}

/// A cell value lifted into the Calc engine. Pending edits and inserted rows arrive as text; they
/// feed the numeric/string conversions exactly like loaded `Text` cells.
#[derive(Clone, Debug, PartialEq)]
enum CalcValue {
    Null,
    Bool(bool),
    Int(i128),
    Float(f64),
    Text(String),
    Bytes(Vec<u8>),
}

impl CalcValue {
    fn from_cell(cell: &CellValue) -> Self {
        match cell {
            CellValue::Null => CalcValue::Null,
            CellValue::Bool(value) => CalcValue::Bool(*value),
            CellValue::Int(value) => CalcValue::Int(i128::from(*value)),
            CellValue::Uint(value) => CalcValue::Int(i128::from(*value)),
            CellValue::Float(value) => CalcValue::Float(*value),
            CellValue::Text(value) => CalcValue::Text(value.clone()),
            CellValue::Bytes(value) => CalcValue::Bytes(value.clone()),
        }
    }

    fn display(&self) -> String {
        match self {
            CalcValue::Null => String::new(),
            CalcValue::Bool(value) => value.to_string(),
            CalcValue::Int(value) => value.to_string(),
            CalcValue::Float(value) => format_numeric_sum(*value),
            CalcValue::Text(value) => value.clone(),
            CalcValue::Bytes(bytes) => bytes.iter().map(|byte| format!("{byte:02x}")).collect(),
        }
    }

    /// The value as a number for Sum/Average (DBeaver's `FunctionNumeric.getNumeric`): numeric
    /// cells directly, numeric-looking text parsed, everything else ignored.
    fn numeric(&self) -> Option<NumericCell> {
        match self {
            CalcValue::Int(value) => Some(NumericCell::Int(*value)),
            CalcValue::Float(value) if value.is_finite() => Some(NumericCell::Float(*value)),
            CalcValue::Text(value) => parse_numeric_text(value),
            _ => None,
        }
    }

    fn distinct_key(&self) -> DistinctKey {
        match self {
            CalcValue::Null => DistinctKey::Null,
            CalcValue::Bool(value) => DistinctKey::Bool(*value),
            CalcValue::Int(value) => DistinctKey::Int(*value),
            CalcValue::Float(value) => DistinctKey::Float(value.to_bits()),
            CalcValue::Text(value) => DistinctKey::Text(value.clone()),
            CalcValue::Bytes(value) => DistinctKey::Bytes(value.clone()),
        }
    }
}

/// The equality key behind Count Distinct (and the distinct cache of Mode).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum DistinctKey {
    Null,
    Bool(bool),
    Int(i128),
    Float(u64),
    Text(String),
    Bytes(Vec<u8>),
}

/// A value reduced to something Min/Max/Median can order. Numbers compare numerically, text
/// lexicographically, booleans false < true; values of different kinds compare equal (DBeaver's
/// `AggregateUtils.compareValues` returns 0 for mismatched classes).
#[derive(Clone, Debug)]
enum Sortable {
    Number { key: f64, display: String },
    Text { key: String, display: String },
    Bool { key: bool, display: String },
}

impl Sortable {
    fn from_value(value: &CalcValue, aggregate_as_strings: bool) -> Option<Self> {
        match value {
            CalcValue::Null | CalcValue::Bytes(_) => None,
            CalcValue::Bool(value) => Some(Sortable::Bool {
                key: *value,
                display: value.to_string(),
            }),
            CalcValue::Int(value) => Some(Sortable::Number {
                key: *value as f64,
                display: value.to_string(),
            }),
            CalcValue::Float(value) if value.is_finite() => Some(Sortable::Number {
                key: *value,
                display: format_numeric_sum(*value),
            }),
            CalcValue::Float(_) => None,
            CalcValue::Text(value) => {
                if !aggregate_as_strings && let Some(number) = parse_numeric_text(value) {
                    let (key, display) = match number {
                        NumericCell::Int(value) => (value as f64, value.to_string()),
                        NumericCell::Float(value) => (value, format_numeric_sum(value)),
                    };
                    return Some(Sortable::Number { key, display });
                }
                Some(Sortable::Text {
                    key: value.clone(),
                    display: value.clone(),
                })
            }
        }
    }

    fn compare(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Sortable::Number { key: left, .. }, Sortable::Number { key: right, .. }) => {
                left.total_cmp(right)
            }
            (Sortable::Text { key: left, .. }, Sortable::Text { key: right, .. }) => {
                left.cmp(right)
            }
            (Sortable::Bool { key: left, .. }, Sortable::Bool { key: right, .. }) => {
                left.cmp(right)
            }
            _ => Ordering::Equal,
        }
    }

    fn display(&self) -> String {
        match self {
            Sortable::Number { display, .. }
            | Sortable::Text { display, .. }
            | Sortable::Bool { display, .. } => display.clone(),
        }
    }

    fn number(&self) -> Option<f64> {
        match self {
            Sortable::Number { key, .. } => Some(*key),
            _ => None,
        }
    }
}

/// The value grouped by Mode always coerces numeric-looking text to a number, independent of the
/// strings switch (DBeaver's `FunctionMode` calls `getNumeric` directly).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum ModeKey {
    Bool(bool),
    Int(i128),
    Number(u64),
    Text(String),
    Bytes(Vec<u8>),
}

/// One computed function row of the panel.
#[derive(Clone, Debug, PartialEq)]
struct CalcResultRow {
    function: CalcFunction,
    value: Option<String>,
}

/// One list group of the panel: the flat selection (no column), or one selected column when the
/// "Group by columns" switch is on.
#[derive(Clone, Debug, PartialEq)]
struct CalcResultGroup {
    column: Option<String>,
    rows: Vec<CalcResultRow>,
}

/// The Calc panel's persistent state for one grid tab. Kept on `GridView` so functions added or
/// switches flipped survive closing and reopening the panel (DBeaver saves them in panel settings).
pub(super) struct CalcPanel {
    open: bool,
    functions: Vec<CalcFunction>,
    group_by_columns: bool,
    aggregate_as_strings: bool,
    selected_function: Option<CalcFunction>,
    add_combo: Option<Entity<ComboBox>>,
    /// A pick from `add_combo` was handled; its trigger is reset to the placeholder on the next
    /// render (updating the entity from inside its own select callback would be re-entrant).
    clear_add_selection: bool,
    /// Cached results keyed by [`GridView::calc_signature`].
    cache: RefCell<Option<(u64, Vec<CalcResultGroup>)>>,
}

impl Default for CalcPanel {
    fn default() -> Self {
        Self {
            open: false,
            functions: CalcFunction::DEFAULTS.to_vec(),
            group_by_columns: false,
            aggregate_as_strings: false,
            selected_function: None,
            add_combo: None,
            clear_add_selection: false,
            cache: RefCell::new(None),
        }
    }
}

impl CalcPanel {
    pub(super) fn is_open(&self) -> bool {
        self.open
    }
}

/// The aggregate value of `function` over `values`, or `None` when the function has no result
/// (no numbers for Sum/Average, no comparable values for Min/Max/Median, no non-null values for
/// Mode).
fn evaluate_function(
    function: CalcFunction,
    values: &[CalcValue],
    aggregate_as_strings: bool,
) -> Option<String> {
    match function {
        CalcFunction::Count => Some(values.len().to_string()),
        CalcFunction::CountDistinct => {
            let distinct: HashSet<DistinctKey> =
                values.iter().map(CalcValue::distinct_key).collect();
            Some(distinct.len().to_string())
        }
        CalcFunction::CountNulls => Some(
            values
                .iter()
                .filter(|value| matches!(value, CalcValue::Null))
                .count()
                .to_string(),
        ),
        CalcFunction::Sum => {
            let mut sum = NumericSum::default();
            for value in values {
                sum.add(value.numeric());
            }
            sum.render()
        }
        CalcFunction::Average => {
            let mut sum = NumericSum::default();
            for value in values {
                sum.add(value.numeric());
            }
            sum.mean()
        }
        CalcFunction::Minimum => extreme(values, aggregate_as_strings, false),
        CalcFunction::Maximum => extreme(values, aggregate_as_strings, true),
        CalcFunction::Median => median(values, aggregate_as_strings),
        CalcFunction::Mode => mode(values),
    }
}

fn compute_functions(
    values: &[CalcValue],
    functions: &[CalcFunction],
    aggregate_as_strings: bool,
) -> Vec<CalcResultRow> {
    functions
        .iter()
        .map(|&function| CalcResultRow {
            function,
            value: evaluate_function(function, values, aggregate_as_strings),
        })
        .collect()
}

fn extreme(values: &[CalcValue], aggregate_as_strings: bool, want_maximum: bool) -> Option<String> {
    let mut best: Option<Sortable> = None;
    for value in values {
        let Some(candidate) = Sortable::from_value(value, aggregate_as_strings) else {
            continue;
        };
        match &best {
            None => best = Some(candidate),
            Some(current) => {
                let ordering = candidate.compare(current);
                if (want_maximum && ordering == Ordering::Greater)
                    || (!want_maximum && ordering == Ordering::Less)
                {
                    best = Some(candidate);
                }
            }
        }
    }
    best.map(|value| value.display())
}

fn median(values: &[CalcValue], aggregate_as_strings: bool) -> Option<String> {
    let mut ordered: Vec<Sortable> = values
        .iter()
        .filter_map(|value| Sortable::from_value(value, aggregate_as_strings))
        .collect();
    if ordered.is_empty() {
        return None;
    }
    ordered.sort_by(|left, right| left.compare(right));
    let middle = ordered.len() / 2;
    if ordered.len() % 2 == 1 {
        return Some(ordered[middle].display());
    }
    let left = &ordered[middle - 1];
    let right = &ordered[middle];
    match (left.number(), right.number()) {
        (Some(left), Some(right)) => Some(format_numeric_sum((left + right) / 2.0)),
        // Like DBeaver, non-numeric values have no true median: take the lower middle value.
        _ => Some(left.display()),
    }
}

fn mode(values: &[CalcValue]) -> Option<String> {
    let mut order: Vec<ModeKey> = Vec::new();
    let mut counts: HashMap<ModeKey, (usize, String)> = HashMap::new();
    for value in values {
        let Some((key, display)) = mode_entry(value) else {
            continue;
        };
        match counts.get_mut(&key) {
            Some(entry) => entry.0 += 1,
            None => {
                order.push(key.clone());
                counts.insert(key, (1, display));
            }
        }
    }
    let mut best_count = 0;
    let mut best_display = None;
    for key in &order {
        let (count, display) = &counts[key];
        // Strictly greater keeps the first value on a tie, like DBeaver's linear scan.
        if *count > best_count {
            best_count = *count;
            best_display = Some(display.clone());
        }
    }
    best_display
}

fn mode_entry(value: &CalcValue) -> Option<(ModeKey, String)> {
    match value {
        CalcValue::Null => None,
        CalcValue::Bool(value) => Some((ModeKey::Bool(*value), value.to_string())),
        CalcValue::Int(value) => Some((ModeKey::Int(*value), value.to_string())),
        CalcValue::Float(value) if value.is_finite() => {
            Some((ModeKey::Number(value.to_bits()), format_numeric_sum(*value)))
        }
        CalcValue::Float(_) => None,
        CalcValue::Bytes(value) => Some((
            ModeKey::Bytes(value.clone()),
            CalcValue::Bytes(value.clone()).display(),
        )),
        CalcValue::Text(value) => match parse_numeric_text(value) {
            Some(NumericCell::Int(number)) => Some((
                // DBeaver parses a numeric string to Double, so "1" and "1.0" tie; an integer
                // cell stays an Integer and is distinct from the parsed string, as in Java.
                ModeKey::Number((number as f64).to_bits()),
                number.to_string(),
            )),
            Some(NumericCell::Float(number)) => Some((
                ModeKey::Number(number.to_bits()),
                format_numeric_sum(number),
            )),
            None => Some((ModeKey::Text(value.clone()), value.clone())),
        },
    }
}

impl GridView {
    /// Toggle the Calc panel (footer button, keymap command). Opening it closes the value viewer
    /// after saving any text-tab edit, since both panels share the band below the rows.
    pub(super) fn toggle_calc_panel(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.calc.open {
            self.calc.open = false;
        } else {
            if self.value_editor.is_some() {
                self.save_value_editor(window, cx);
            }
            self.grouping.open = false;
            self.calc.open = true;
        }
        cx.notify();
    }

    /// Close the Calc panel without touching focus (the value viewer's F2 path calls this when it
    /// takes the shared panel band).
    pub(super) fn close_calc_panel(&mut self) {
        self.calc.open = false;
    }

    /// Refresh the add-function picker's theme when the app theme changes.
    pub(super) fn sync_calc_theme(&mut self, theme: Theme, cx: &mut Context<'_, Self>) {
        if let Some(combo) = self.calc.add_combo.clone() {
            combo.update(cx, |combo, cx| combo.set_theme(theme, cx));
        }
    }

    fn calc_close(&mut self, cx: &mut Context<'_, Self>) {
        self.calc.open = false;
        cx.notify();
    }

    fn calc_add_function(&mut self, function: Option<CalcFunction>, cx: &mut Context<'_, Self>) {
        let Some(function) = function else {
            return;
        };
        if !self.calc.functions.contains(&function) {
            self.calc.functions.push(function);
            self.calc.selected_function = Some(function);
        }
        self.calc.clear_add_selection = true;
        cx.notify();
    }

    fn calc_remove_selected(&mut self, cx: &mut Context<'_, Self>) {
        let Some(function) = self.calc.selected_function.take() else {
            return;
        };
        self.calc
            .functions
            .retain(|candidate| *candidate != function);
        cx.notify();
    }

    fn calc_reset(&mut self, cx: &mut Context<'_, Self>) {
        self.calc.functions = CalcFunction::DEFAULTS.to_vec();
        self.calc.selected_function = None;
        cx.notify();
    }

    fn calc_toggle_group_by_columns(&mut self, cx: &mut Context<'_, Self>) {
        self.calc.group_by_columns = !self.calc.group_by_columns;
        cx.notify();
    }

    fn calc_toggle_as_strings(&mut self, cx: &mut Context<'_, Self>) {
        self.calc.aggregate_as_strings = !self.calc.aggregate_as_strings;
        cx.notify();
    }

    fn calc_select_function(&mut self, function: CalcFunction, cx: &mut Context<'_, Self>) {
        self.calc.selected_function = Some(function);
        cx.notify();
    }

    fn calc_missing_options(&self) -> Vec<ComboOption> {
        CalcFunction::ALL
            .into_iter()
            .filter(|function| !self.calc.functions.contains(function))
            .map(|function| ComboOption::new(function.id(), t!(function.label_key()).to_string()))
            .collect()
    }

    /// Build the add-function picker on the panel's first render. A single-select combo whose
    /// pick is a command: the callback adds the function and the next render clears the trigger
    /// back to its placeholder.
    fn ensure_calc_combo(&mut self, cx: &mut Context<'_, Self>) {
        if self.calc.add_combo.is_some() {
            return;
        }
        let theme = self.theme;
        let options = self.calc_missing_options();
        let placeholder = t!("grid.calc.add_function").to_string();
        let weak = self.self_weak.clone();
        let combo = cx.new(|cx| {
            ComboBox::new(theme, options, "", 160.0, cx)
                .searchable(false)
                .field_width(132.0)
                .height(22.0)
                .text_size(11.0)
                .radius(6.0)
                .on_select(Rc::new(move |value, _window, cx| {
                    let function = CalcFunction::from_id(value);
                    let _ = weak.update(cx, |grid, cx| grid.calc_add_function(function, cx));
                }))
        });
        combo.update(cx, |combo, cx| {
            combo.set_placeholder(placeholder, cx);
        });
        self.calc.add_combo = Some(combo);
    }

    /// Keep the add-function picker in sync with the enabled functions (and clear a handled pick).
    fn sync_calc_combo(&mut self, cx: &mut Context<'_, Self>) {
        let Some(combo) = self.calc.add_combo.clone() else {
            return;
        };
        let clear_selection = std::mem::take(&mut self.calc.clear_add_selection);
        let missing = self.calc_missing_options();
        let all_added = missing.is_empty();
        let placeholder = if all_added {
            t!("grid.calc.all_functions").to_string()
        } else {
            t!("grid.calc.add_function").to_string()
        };
        let theme = self.theme;
        combo.update(cx, |combo, cx| {
            if clear_selection {
                combo.clear_selection(cx);
            }
            combo.set_options(missing, cx);
            combo.set_enabled(!all_added, cx);
            combo.set_placeholder(placeholder, cx);
            combo.set_theme(theme, cx);
        });
    }

    /// A staged cell's Calc value: a pending edit or inserted row wins over the loaded row, so the
    /// statistics track in-flight typing just as the status bar's sum does.
    fn calc_cell_value(&self, row: usize, col: usize) -> CalcValue {
        if let Some((vindex, _)) = self.virtual_column_at(col) {
            return CalcValue::from_cell(&self.evaluate_virtual_cell_at_row(row, vindex));
        }
        match self.row_at(row) {
            Some(GridRow::Data(data)) => {
                if let Some(staged) = self.state.edits.get(&(data, col)) {
                    return match staged {
                        Some(text) => CalcValue::Text(text.clone()),
                        None => CalcValue::Null,
                    };
                }
                self.state
                    .rows
                    .get(data)
                    .and_then(|cells| cells.get(self.state.source_col(col)))
                    .map(CalcValue::from_cell)
                    .unwrap_or(CalcValue::Null)
            }
            Some(GridRow::Insert(index)) => match self
                .inserts
                .get(index)
                .and_then(|insert| insert.values.get(&col))
            {
                Some(Some(text)) => CalcValue::Text(text.clone()),
                // An explicit NULL or an untouched new-row cell both read as NULL.
                Some(None) | None => CalcValue::Null,
            },
            Some(GridRow::ComplexChild { .. }) | None => CalcValue::Null,
        }
    }

    /// A cheap hash of everything the Calc results depend on: selection, loaded rows, pending
    /// edits/inserts, column order and the panel's functions/switches.
    fn calc_signature(&self, selection: &CellSelection) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        selection.ranges.len().hash(&mut hasher);
        for range in &selection.ranges {
            range.anchor.hash(&mut hasher);
            range.cursor.hash(&mut hasher);
        }
        (Arc::as_ptr(&self.state.rows) as usize).hash(&mut hasher);
        self.state.visible_columns.hash(&mut hasher);
        self.state.column_order.hash(&mut hasher);
        self.state.edits.hash(&mut hasher);
        self.inserts.hash(&mut hasher);
        match &self.filtered_data_rows {
            Some(rows) => {
                true.hash(&mut hasher);
                (Arc::as_ptr(rows) as usize).hash(&mut hasher);
            }
            None => false.hash(&mut hasher),
        }
        for column in &self.virtual_structure.columns {
            column.name.hash(&mut hasher);
            column.expression.hash(&mut hasher);
        }
        self.calc.functions.hash(&mut hasher);
        self.calc.group_by_columns.hash(&mut hasher);
        self.calc.aggregate_as_strings.hash(&mut hasher);
        hasher.finish()
    }

    fn compute_calc_results(&self, selection: &CellSelection) -> Vec<CalcResultGroup> {
        let functions = &self.calc.functions;
        let aggregate_as_strings = self.calc.aggregate_as_strings;
        if self.calc.group_by_columns {
            let mut groups = Vec::new();
            for col in selection.col_indices() {
                if col >= self.display_column_count() {
                    continue;
                }
                let column_name = self.display_column_name(col);
                let mut rows = BTreeSet::new();
                for range in &selection.ranges {
                    let (start_col, end_col) = range.cols();
                    if col < start_col || col > end_col {
                        continue;
                    }
                    let (start_row, end_row) = range.rows();
                    rows.extend(start_row..=end_row);
                }
                let values: Vec<CalcValue> = rows
                    .into_iter()
                    .map(|row| self.calc_cell_value(row, col))
                    .collect();
                groups.push(CalcResultGroup {
                    column: Some(column_name),
                    rows: compute_functions(&values, functions, aggregate_as_strings),
                });
            }
            groups
        } else {
            let mut seen = HashSet::new();
            let mut values = Vec::new();
            for range in &selection.ranges {
                let (start_row, end_row) = range.rows();
                let (start_col, end_col) = range.cols();
                for row in start_row..=end_row {
                    for col in start_col..=end_col {
                        if seen.insert((row, col)) {
                            values.push(self.calc_cell_value(row, col));
                        }
                    }
                }
            }
            vec![CalcResultGroup {
                column: None,
                rows: compute_functions(&values, functions, aggregate_as_strings),
            }]
        }
    }

    fn calc_results(&self) -> Option<Vec<CalcResultGroup>> {
        // In record view the selection is transposed; translate it back to logical cells so the
        // Calc panel computes over the same values the grid would.
        let selection = self.effective_logical_selection()?;
        let signature = self.calc_signature(&selection);
        if let Some((cached, results)) = self.calc.cache.borrow().as_ref()
            && *cached == signature
        {
            return Some(results.clone());
        }
        let results = self.compute_calc_results(&selection);
        *self.calc.cache.borrow_mut() = Some((signature, results.clone()));
        Some(results)
    }

    /// A compact toggle of the Calc header: a checkbox followed by its label, clickable as one
    /// unit (the same visual language as the filter builder's enable checkboxes).
    fn calc_toggle(
        &self,
        id: &'static str,
        label: String,
        checked: bool,
        hint: String,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        let theme = self.theme;
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .flex_none()
            .h(px(22.0))
            .px(px(5.0))
            .rounded_sm()
            .cursor_pointer()
            .tooltip(ui::text_tooltip(hint))
            .when(checked, move |style| style.bg(rgb(theme.brand_muted)))
            .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
            .on_click(on_click)
            .child(ui::checkbox_box(checked, theme))
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(if checked { theme.brand } else { theme.text }))
                    .whitespace_nowrap()
                    .child(label),
            )
    }

    fn render_calc_row(
        &self,
        id: SharedString,
        row: CalcResultRow,
        selected: bool,
        grouped: bool,
        cx: &mut Context<'_, Self>,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let function = row.function;
        let has_value = row.value.is_some();
        let mut name = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .w(px(CALC_NAME_WIDTH))
            .flex_none();
        if grouped {
            name = name.child(div().w(px(14.0)).flex_none());
        }
        name = name.child(
            div()
                .truncate()
                .text_size(px(12.0))
                .text_color(rgb(theme.text))
                .child(t!(function.label_key()).to_string()),
        );
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .flex_none()
            .h(px(22.0))
            .px_3()
            .cursor_pointer()
            .when(selected, move |style| {
                style.bg(rgb(theme.grid_selection_bg))
            })
            .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
            .on_click(
                cx.listener(move |this, _event, _window, cx| {
                    this.calc_select_function(function, cx)
                }),
            )
            .child(name)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(12.0))
                    .text_color(rgb(if has_value {
                        theme.text
                    } else {
                        theme.text_muted
                    }))
                    .child(row.value.unwrap_or_else(|| "—".to_string())),
            )
    }

    /// The Calc panel under the grid. Returns `None` while the panel is closed.
    pub(super) fn render_calc_panel(&mut self, cx: &mut Context<'_, Self>) -> Option<AnyElement> {
        if !self.calc.open {
            return None;
        }
        self.ensure_calc_combo(cx);
        self.sync_calc_combo(cx);
        let results = self.calc_results();
        let theme = self.theme;
        let selected = self.calc.selected_function;
        let group_by_columns = self.calc.group_by_columns;
        let aggregate_as_strings = self.calc.aggregate_as_strings;

        let mut header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .flex_none()
            .h(px(28.0))
            .px_2()
            .overflow_hidden()
            .bg(rgb(theme.toolbar_bg))
            .border_b_1()
            .border_color(rgb(theme.border))
            .child(
                svg()
                    .path("icons/calc.svg")
                    .w(px(14.0))
                    .h(px(14.0))
                    .flex_none()
                    .text_color(rgb(theme.brand)),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme.text))
                    .child(t!("grid.calc.title").to_string()),
            );
        if let Some(combo) = self.calc.add_combo.clone() {
            header = header.child(div().w(px(132.0)).flex_none().ml_1().child(combo));
        }
        header = header
            .child(self.grid_icon_button(
                "grid-calc-remove",
                "icons/minus.svg",
                theme.danger,
                selected.is_some(),
                t!("grid.calc.remove_function").to_string(),
                None,
                cx.listener(|this, _event, _window, cx| this.calc_remove_selected(cx)),
            ))
            .child(self.grid_icon_button(
                "grid-calc-reset",
                "icons/refresh.svg",
                theme.text,
                true,
                t!("grid.calc.reset").to_string(),
                None,
                cx.listener(|this, _event, _window, cx| this.calc_reset(cx)),
            ))
            .child(ui::toolbar_separator(theme))
            .child(self.calc_toggle(
                "grid-calc-group-columns",
                t!("grid.calc.group_by_columns").to_string(),
                group_by_columns,
                t!("grid.calc.group_by_columns_hint").to_string(),
                cx.listener(|this, _event, _window, cx| this.calc_toggle_group_by_columns(cx)),
            ))
            .child(self.calc_toggle(
                "grid-calc-strings",
                t!("grid.calc.as_strings").to_string(),
                aggregate_as_strings,
                t!("grid.calc.as_strings_hint").to_string(),
                cx.listener(|this, _event, _window, cx| this.calc_toggle_as_strings(cx)),
            ))
            .child(div().flex_1())
            .child(self.grid_icon_button(
                "grid-calc-close",
                "icons/cross.svg",
                theme.text_muted,
                true,
                t!("common.close").to_string(),
                None,
                cx.listener(|this, _event, _window, cx| this.calc_close(cx)),
            ));

        let mut body = div()
            .id("grid-calc-body")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll();
        let empty_hint = t!("grid.calc.empty_hint").to_string();
        match results {
            Some(groups) if !groups.is_empty() => {
                body = body.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .flex_none()
                        .h(px(20.0))
                        .px_3()
                        .border_b_1()
                        .border_color(rgb(theme.grid_line))
                        .text_size(px(11.0))
                        .text_color(rgb(theme.text_muted))
                        .child(
                            div()
                                .w(px(CALC_NAME_WIDTH))
                                .flex_none()
                                .child(t!("grid.calc.function").to_string()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .child(t!("grid.calc.value").to_string()),
                        ),
                );
                for (group_index, group) in groups.into_iter().enumerate() {
                    let grouped = group.column.is_some();
                    if let Some(column) = group.column {
                        body = body.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .flex_none()
                                .h(px(22.0))
                                .px_3()
                                .bg(rgb(theme.header_bg))
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(theme.text))
                                .child(
                                    svg()
                                        .path("icons/dbeaver/column.svg")
                                        .w(px(12.0))
                                        .h(px(12.0))
                                        .flex_none()
                                        .text_color(rgb(theme.text_muted)),
                                )
                                .child(div().truncate().child(column)),
                        );
                    }
                    for (row_index, row) in group.rows.into_iter().enumerate() {
                        let id = SharedString::from(format!(
                            "grid-calc-row-{}-{}",
                            group_index, row_index
                        ));
                        let is_selected = selected == Some(row.function);
                        body = body.child(self.render_calc_row(id, row, is_selected, grouped, cx));
                    }
                }
            }
            _ => {
                body = body.child(
                    div()
                        .flex()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .px_4()
                        .text_size(px(12.0))
                        .text_color(rgb(theme.text_muted))
                        .child(empty_hint),
                );
            }
        }

        Some(
            div()
                .id("grid-calc-panel")
                .flex()
                .flex_col()
                .flex_none()
                .w_full()
                .h(px(CALC_PANEL_HEIGHT))
                .border_t_1()
                .border_color(rgb(theme.border))
                .bg(rgb(theme.input_bg))
                .child(header)
                .child(body)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> CalcValue {
        CalcValue::Text(value.to_string())
    }

    fn evaluate(function: CalcFunction, values: &[CalcValue]) -> Option<String> {
        evaluate_function(function, values, false)
    }

    #[test]
    fn defaults_match_dbeaver() {
        assert_eq!(
            CalcPanel::default().functions,
            vec![CalcFunction::Count, CalcFunction::CountDistinct]
        );
        for function in CalcFunction::ALL {
            assert_eq!(CalcFunction::from_id(function.id()), Some(function));
        }
    }

    #[test]
    fn counts_cover_nulls_and_distinct_values() {
        let values = vec![
            CalcValue::Int(1),
            CalcValue::Int(1),
            text("a"),
            CalcValue::Null,
            CalcValue::Null,
        ];
        assert_eq!(evaluate(CalcFunction::Count, &values).as_deref(), Some("5"));
        assert_eq!(
            evaluate(CalcFunction::CountDistinct, &values).as_deref(),
            Some("3")
        );
        assert_eq!(
            evaluate(CalcFunction::CountNulls, &values).as_deref(),
            Some("2")
        );
    }

    #[test]
    fn sum_and_average_use_numbers_and_numeric_text() {
        let values = vec![
            CalcValue::Int(1),
            CalcValue::Float(2.0),
            text("3"),
            text(" x "),
            CalcValue::Null,
        ];
        assert_eq!(evaluate(CalcFunction::Sum, &values).as_deref(), Some("6"));
        assert_eq!(
            evaluate(CalcFunction::Average, &values).as_deref(),
            Some("2")
        );
        // No numbers at all: no result rather than zero.
        let text_only = vec![text("a"), CalcValue::Null];
        assert_eq!(evaluate(CalcFunction::Sum, &text_only), None);
        assert_eq!(evaluate(CalcFunction::Average, &text_only), None);
    }

    #[test]
    fn sum_keeps_large_integers_exact() {
        let values = vec![CalcValue::Int(9_007_199_254_740_993), CalcValue::Int(1)];
        assert_eq!(
            evaluate(CalcFunction::Sum, &values).as_deref(),
            Some("9007199254740994")
        );
    }

    #[test]
    fn min_max_median_switch_between_numbers_and_strings() {
        let values = vec![text("10"), text("2"), text("30")];
        assert_eq!(
            evaluate_function(CalcFunction::Minimum, &values, false).as_deref(),
            Some("2")
        );
        assert_eq!(
            evaluate_function(CalcFunction::Maximum, &values, false).as_deref(),
            Some("30")
        );
        assert_eq!(
            evaluate_function(CalcFunction::Median, &values, false).as_deref(),
            Some("10")
        );
        // As strings the values sort lexicographically: "10" < "2" < "30".
        assert_eq!(
            evaluate_function(CalcFunction::Minimum, &values, true).as_deref(),
            Some("10")
        );
        assert_eq!(
            evaluate_function(CalcFunction::Median, &values, true).as_deref(),
            Some("2")
        );
        assert_eq!(
            evaluate_function(CalcFunction::Maximum, &values, true).as_deref(),
            Some("30")
        );
    }

    #[test]
    fn median_averages_two_numeric_middles_and_takes_the_lower_text_middle() {
        let numbers = vec![
            CalcValue::Int(4),
            CalcValue::Int(1),
            CalcValue::Int(3),
            CalcValue::Int(2),
        ];
        assert_eq!(
            evaluate(CalcFunction::Median, &numbers).as_deref(),
            Some("2.5")
        );
        let words = vec![text("b"), text("a")];
        assert_eq!(
            evaluate_function(CalcFunction::Median, &words, true).as_deref(),
            Some("a")
        );
    }

    #[test]
    fn mode_picks_the_most_frequent_value_and_keeps_the_first_on_ties() {
        let values = vec![
            CalcValue::Int(1),
            CalcValue::Int(2),
            CalcValue::Int(1),
            CalcValue::Null,
        ];
        assert_eq!(evaluate(CalcFunction::Mode, &values).as_deref(), Some("1"));
        let tied = vec![text("a"), text("b")];
        assert_eq!(evaluate(CalcFunction::Mode, &tied).as_deref(), Some("a"));
        // Numeric-looking strings are normalized like DBeaver's parseDouble.
        let normalized = vec![text("1.0"), text("1.00"), text("2")];
        assert_eq!(
            evaluate(CalcFunction::Mode, &normalized).as_deref(),
            Some("1")
        );
        assert_eq!(evaluate(CalcFunction::Mode, &[CalcValue::Null]), None);
    }
}
