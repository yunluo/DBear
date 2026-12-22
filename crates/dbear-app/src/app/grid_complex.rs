//! DBeaver's "Visualize complex columns" expansion for PostgreSQL-style complex values.
//!
//! [`SpreadsheetPresentation`] renders a `DBDCollection` / `DBDComposite` cell with an
//! expand/collapse icon and, when expanded, inserts child rows under the owning row (one per
//! element/field). Child rows can hold complex values of their own and expand recursively
//! (`LightGrid.collectNestedRows`), and the expansion state is keyed by the row path
//! (`LightGrid.RowLocation`). The value itself stays the engine's text literal; this module parses
//! it lazily from [`dbear_core::ComplexType`] metadata resolved by the driver (PostgreSQL's
//! `pg_type` shape) and shares the same PG literal rules as DBeaver's `PostgreValueParser`.

use super::grid::{filtered_row_origin, identity_display_row};
use super::*;

/// Deepest nested expansion level (PostgreSQL arrays have at most 6 dimensions and the driver's
/// complex metadata builder caps composite nesting at 4).
pub(super) const MAX_COMPLEX_DEPTH: usize = 8;

/// Width of the row-header expander icon slot (DBeaver's `GridRowRenderer.EXPANDED_BOUNDS` +
/// spacing).
pub(super) const COMPLEX_EXPANDER_WIDTH: f32 = 14.0;

/// A child row's path from the owning data row: the relative index at each nesting level
/// (DBeaver's `LightGrid.RowLocation`). Stored inline so [`GridRow`] stays `Copy`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct ComplexPath {
    len: u8,
    slots: [u32; MAX_COMPLEX_DEPTH],
}

impl ComplexPath {
    pub(super) const ROOT: Self = Self {
        len: 0,
        slots: [0; MAX_COMPLEX_DEPTH],
    };

    pub(super) fn len(&self) -> usize {
        self.len as usize
    }

    pub(super) fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub(super) fn get(&self, index: usize) -> Option<usize> {
        (index < self.len()).then(|| self.slots[index] as usize)
    }

    pub(super) fn parent(&self) -> Self {
        let mut parent = *self;
        if parent.len > 0 {
            parent.len -= 1;
            // Keep trailing slots zero so equal paths compare equal (and `Ord`/`Hash` stay
            // canonical).
            parent.slots[parent.len as usize] = 0;
        }
        parent
    }

    pub(super) fn push(&self, index: usize) -> Option<Self> {
        if self.len() >= MAX_COMPLEX_DEPTH {
            return None;
        }
        let slot = u32::try_from(index).ok()?;
        let mut next = *self;
        next.slots[next.len as usize] = slot;
        next.len += 1;
        Some(next)
    }

    /// DBeaver's `GridRowNested.toString`: `<row>.<index+1>...` (e.g. `2.1.3`). `base` is the
    /// owning data row's 0-based display number.
    pub(super) fn row_label(&self, base: usize) -> String {
        let mut out = (base + 1).to_string();
        for index in 0..self.len() {
            out.push('.');
            out.push_str(&(self.slots[index] as usize + 1).to_string());
        }
        out
    }
}

/// One parsed complex cell value. Arrays keep their elements (possibly nested arrays), composite
/// records keep their field names in declaration order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ComplexValue {
    Null,
    Scalar(String),
    Array(Vec<ComplexValue>),
    Struct(Vec<(String, ComplexValue)>),
}

/// One child row's cell inside an expanded complex cell (DBeaver's nested grid row value).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ComplexChild {
    /// Text painted in the cell. Composite fields are prefixed with their field name (the grid
    /// renders composites as child rows, so the name would otherwise be lost).
    pub display: String,
    /// Text copied by Ctrl+C / the context menu's copy.
    pub copy: Option<String>,
    pub is_null: bool,
}

impl ComplexValue {
    /// Number of direct child rows (array length / composite field count).
    pub(super) fn child_count(&self) -> usize {
        match self {
            ComplexValue::Array(items) => items.len(),
            ComplexValue::Struct(fields) => fields.len(),
            ComplexValue::Scalar(_) | ComplexValue::Null => 0,
        }
    }

    /// The value at `path` and, when the last step selected a composite field, its field name.
    pub(super) fn path_value(&self, path: &ComplexPath) -> Option<(&ComplexValue, Option<&str>)> {
        resolve_path(self, path)
    }

    /// The child at `index`, or `None` when out of range.
    #[cfg(test)]
    pub(super) fn child_at(&self, index: usize) -> Option<ComplexChild> {
        let path = ComplexPath::ROOT.push(index)?;
        let (value, field) = resolve_path(self, &path)?;
        Some(complex_cell_view(value, field, false))
    }

    /// PostgreSQL-like literal text for nested arrays/records (used when an element is itself
    /// complex and shown on a child row).
    pub(super) fn render(&self) -> String {
        match self {
            ComplexValue::Null => String::new(),
            ComplexValue::Scalar(text) => text.clone(),
            ComplexValue::Array(items) => render_array(items),
            ComplexValue::Struct(fields) => render_struct(fields),
        }
    }
}

/// Walk `path` from `value` (DBeaver's `DBUtils.getAttributeValue` index traversal for nested
/// rows): arrays index their elements, composites their fields in declaration order.
pub(super) fn resolve_path<'a>(
    value: &'a ComplexValue,
    path: &ComplexPath,
) -> Option<(&'a ComplexValue, Option<&'a str>)> {
    let mut current = value;
    let mut field = None;
    for depth in 0..path.len() {
        let index = path.get(depth)?;
        match current {
            ComplexValue::Array(items) => {
                current = items.get(index)?;
                field = None;
            }
            ComplexValue::Struct(fields) => {
                let (name, item) = fields.get(index)?;
                current = item;
                field = Some(name.as_str());
            }
            ComplexValue::Scalar(_) | ComplexValue::Null => return None,
        }
    }
    Some((current, field))
}

fn render_array(items: &[ComplexValue]) -> String {
    let mut out = String::from("{");
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str(&render_nested(item));
    }
    out.push('}');
    out
}

fn render_struct(fields: &[(String, ComplexValue)]) -> String {
    let mut out = String::from("(");
    for (index, (_, value)) in fields.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str(&render_nested(value));
    }
    out.push(')');
    out
}

fn render_nested(value: &ComplexValue) -> String {
    match value {
        ComplexValue::Null => String::new(),
        ComplexValue::Scalar(text) => text.clone(),
        other => other.render(),
    }
}

/// Format one complex value for a grid cell (DBeaver's `SpreadsheetPresentation.formatValue`):
/// empty arrays render blank, an expanded non-empty array renders `[N]`, a collapsed array and a
/// composite render their native literal text. `field` prefixes composite field child rows with
/// their name (the grid has no separate field-label column).
pub(super) fn complex_cell_view(
    value: &ComplexValue,
    field: Option<&str>,
    expanded: bool,
) -> ComplexChild {
    let prefix = || field.map(|name| format!("{name}: ")).unwrap_or_default();
    match value {
        ComplexValue::Null => ComplexChild {
            display: prefix(),
            copy: None,
            is_null: true,
        },
        ComplexValue::Scalar(text) => ComplexChild {
            display: format!("{}{text}", prefix()),
            copy: Some(text.clone()),
            is_null: false,
        },
        ComplexValue::Array(items) => {
            let literal = render_array(items);
            let body = if items.is_empty() {
                String::new()
            } else if expanded {
                format!("[{}]", items.len())
            } else {
                literal.clone()
            };
            ComplexChild {
                display: format!("{}{body}", prefix()),
                copy: Some(literal),
                is_null: false,
            }
        }
        ComplexValue::Struct(fields) => {
            let literal = render_struct(fields);
            ComplexChild {
                display: format!("{}{literal}", prefix()),
                copy: Some(literal),
                is_null: false,
            }
        }
    }
}

/// The complex layout of a column: driver-provided metadata, or an inferred PostgreSQL array when
/// the type text ends in `[]` (covers engines/drivers that report the array spelling but no
/// resolved type graph, e.g. query results or SQLite's declared `integer[]`).
pub(super) fn column_complex_type(column: &ColumnInfo) -> Option<dbear_core::ComplexType> {
    if let Some(complex) = &column.complex {
        return Some(complex.clone());
    }
    let data_type = column.data_type.trim();
    if data_type.ends_with("[]") {
        return Some(dbear_core::ComplexType::Array { element: None });
    }
    None
}

/// Parse a cell's text into the structured value described by `ty` (DBeaver's
/// `PostgreValueParser.convertStringToValue` mechanical translation).
pub(super) fn parse_complex(text: &str, ty: &dbear_core::ComplexType) -> Option<ComplexValue> {
    match ty {
        dbear_core::ComplexType::Array { element } => {
            let items = parse_array_literal(text)?;
            Some(ComplexValue::Array(coerce_array_items(
                items,
                element.as_deref(),
            )))
        }
        dbear_core::ComplexType::Struct { fields } => {
            let values = parse_composite_literal(text)?;
            let entries = values
                .into_iter()
                .enumerate()
                .map(|(index, raw)| {
                    let (name, field_complex) = fields
                        .get(index)
                        .map(|field| (field.name.clone(), field.complex.as_deref()))
                        .unwrap_or_else(|| (format!("f{}", index + 1), None));
                    let value = match raw {
                        None => ComplexValue::Null,
                        Some(text) => field_complex
                            .and_then(|complex| parse_complex(&text, complex))
                            .unwrap_or(ComplexValue::Scalar(text)),
                    };
                    (name, value)
                })
                .collect();
            Some(ComplexValue::Struct(entries))
        }
    }
}

/// PostgreSQL array elements that are themselves composites arrive as quoted records
/// (`{"(1,foo)","(2,bar)"}`); parse them with the element type. Multi-dimensional arrays apply
/// the element coercion at their innermost scalar level.
fn coerce_array_items(
    items: Vec<ComplexValue>,
    element: Option<&dbear_core::ComplexType>,
) -> Vec<ComplexValue> {
    let Some(element) = element else {
        return items;
    };
    items
        .into_iter()
        .map(|item| coerce_array_item(item, element))
        .collect()
}

fn coerce_array_item(item: ComplexValue, element: &dbear_core::ComplexType) -> ComplexValue {
    match item {
        ComplexValue::Array(items) => {
            let coerced = items
                .into_iter()
                .map(|item| coerce_array_item(item, element))
                .collect();
            ComplexValue::Array(coerced)
        }
        ComplexValue::Scalar(text) if matches!(element, dbear_core::ComplexType::Struct { .. }) => {
            parse_complex(&text, element).unwrap_or(ComplexValue::Scalar(text))
        }
        other => other,
    }
}

/// Parse a PostgreSQL array literal (`{1,"a,b",NULL}`, nested `{{1,2},{3,4}}`, optional
/// `[lower:upper]=` bounds) into elements (DBeaver's `PostgreValueParser.parseArrayString`).
pub(super) fn parse_array_literal(text: &str) -> Option<Vec<ComplexValue>> {
    let trimmed = text.trim();
    if !trimmed.starts_with('[') && !trimmed.starts_with('{') {
        return None;
    }
    // PostgreSQL emits non-default bounds as `[0:3]={...}`; skip the bounds prefix.
    let body = if trimmed.starts_with('[') {
        let eq = trimmed.find('=')?;
        &trimmed[eq + 1..]
    } else {
        trimmed
    };
    let chars: Vec<char> = body.chars().collect();
    let mut pos = 0usize;
    if chars.first() != Some(&'{') {
        return None;
    }
    let items = parse_array_items(&chars, &mut pos)?;
    if chars[pos..].iter().any(|c| !c.is_whitespace()) {
        return None;
    }
    Some(items)
}

fn parse_array_items(chars: &[char], pos: &mut usize) -> Option<Vec<ComplexValue>> {
    if chars.get(*pos) != Some(&'{') {
        return None;
    }
    *pos += 1;
    let mut items = Vec::new();
    loop {
        skip_array_ws(chars, pos);
        match *chars.get(*pos)? {
            '}' => {
                *pos += 1;
                return Some(items);
            }
            '{' => {
                let nested = parse_array_items(chars, pos)?;
                items.push(ComplexValue::Array(nested));
                skip_array_ws(chars, pos);
                match *chars.get(*pos)? {
                    ',' => {
                        *pos += 1;
                    }
                    '}' => {
                        *pos += 1;
                        return Some(items);
                    }
                    _ => return None,
                }
            }
            '"' => {
                *pos += 1;
                let mut value = String::new();
                loop {
                    let c = *chars.get(*pos)?;
                    *pos += 1;
                    if c == '\\' {
                        let next = *chars.get(*pos)?;
                        *pos += 1;
                        value.push(next);
                    } else if c == '"' {
                        break;
                    } else {
                        value.push(c);
                    }
                }
                items.push(ComplexValue::Scalar(value));
                skip_array_ws(chars, pos);
                match *chars.get(*pos)? {
                    ',' => {
                        *pos += 1;
                    }
                    '}' => {
                        *pos += 1;
                        return Some(items);
                    }
                    _ => return None,
                }
            }
            _ => {
                let mut value = String::new();
                loop {
                    let Some(&c) = chars.get(*pos) else {
                        return None;
                    };
                    if c == '\\' {
                        *pos += 1;
                        let next = *chars.get(*pos)?;
                        *pos += 1;
                        value.push(next);
                        continue;
                    }
                    if c == ',' || c == '}' {
                        break;
                    }
                    if !c.is_whitespace() {
                        value.push(c);
                    }
                    *pos += 1;
                }
                let delimiter = *chars.get(*pos)?;
                if !value.is_empty() {
                    items.push(if value == "NULL" {
                        ComplexValue::Null
                    } else {
                        ComplexValue::Scalar(value)
                    });
                }
                *pos += 1;
                if delimiter == '}' {
                    return Some(items);
                }
            }
        }
    }
}

fn skip_array_ws(chars: &[char], pos: &mut usize) {
    while chars.get(*pos).is_some_and(|c| c.is_whitespace()) {
        *pos += 1;
    }
}

/// Parse a PostgreSQL composite record literal `(a,"b,c","d""e",)` (DBeaver's
/// `PostgreValueParser.parseSingleObject` CSV rules: unquoted empty field = NULL, quoted empty
/// field = empty string, doubled quotes escape a quote).
pub(super) fn parse_composite_literal(text: &str) -> Option<Vec<Option<String>>> {
    let trimmed = text.trim();
    if !trimmed.starts_with('(') || !trimmed.ends_with(')') {
        return None;
    }
    let inner = &trimmed[1..trimmed.len() - 1];
    if inner.is_empty() {
        return Some(Vec::new());
    }
    let chars: Vec<char> = inner.chars().collect();
    let mut fields: Vec<Option<String>> = Vec::new();
    let mut buffer = String::new();
    let mut in_quotes = false;
    let mut was_quoted = false;
    let mut index = 0usize;
    while index < chars.len() {
        let c = chars[index];
        if in_quotes {
            if c == '"' {
                if chars.get(index + 1) == Some(&'"') {
                    buffer.push('"');
                    index += 2;
                    continue;
                }
                in_quotes = false;
                index += 1;
                continue;
            }
            if c == '\\'
                && let Some(&next) = chars.get(index + 1)
            {
                buffer.push(next);
                index += 2;
                continue;
            }
            buffer.push(c);
            index += 1;
            continue;
        }
        if c == '"' && buffer.is_empty() && !was_quoted {
            in_quotes = true;
            was_quoted = true;
            index += 1;
            continue;
        }
        if c == ',' {
            fields.push(if buffer.is_empty() && !was_quoted {
                None
            } else {
                Some(std::mem::take(&mut buffer))
            });
            was_quoted = false;
            index += 1;
            continue;
        }
        buffer.push(c);
        index += 1;
    }
    fields.push(if buffer.is_empty() && !was_quoted {
        None
    } else {
        Some(buffer)
    });
    Some(fields)
}

/// One child row inserted under an expanded complex cell, addressed by its index path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ComplexChildRow {
    pub path: ComplexPath,
}

/// A block of expanded child rows inserted after one data row's base display position. `rows`
/// holds the whole expanded subtree in `LightGrid.collectNestedRows` pre-order (a child row is
/// followed by its own children before the next sibling).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ComplexBlock {
    /// Base display position of the owning data row (before complex children were inserted).
    pub base: usize,
    pub data: usize,
    pub rows: Vec<ComplexChildRow>,
}

impl ComplexBlock {
    /// Display offset of child `path` inside the block (1 = first child row after the data row).
    pub(super) fn offset_of(&self, path: &ComplexPath) -> Option<usize> {
        self.rows
            .iter()
            .position(|row| row.path == *path)
            .map(|index| index + 1)
    }
}

/// Map a display row to its owner when complex child rows are expanded after data rows: the
/// expansion-aware generalization of [`filtered_row_origin`].
pub(super) fn display_row_origin(
    quick_data_rows: Option<&[usize]>,
    inserts: &[PendingInsert],
    data_rows: usize,
    blocks: &[ComplexBlock],
    display: usize,
) -> Option<GridRow> {
    if blocks.is_empty() {
        return filtered_row_origin(quick_data_rows, inserts, data_rows, display);
    }
    let mut shift = 0usize;
    for block in blocks {
        let start = block.base + shift;
        if display < start {
            return filtered_row_origin(
                quick_data_rows,
                inserts,
                data_rows,
                display.checked_sub(shift)?,
            );
        }
        if display == start {
            return Some(GridRow::Data(block.data));
        }
        if display < start + 1 + block.rows.len() {
            return Some(GridRow::ComplexChild {
                data: block.data,
                path: block.rows[display - start - 1].path,
            });
        }
        shift += block.rows.len();
    }
    filtered_row_origin(
        quick_data_rows,
        inserts,
        data_rows,
        display.checked_sub(shift)?,
    )
}

/// Whether `(data, col, path)` is expanded given a snapshot of the expansion map (render closures
/// use this instead of borrowing the grid).
pub(super) fn complex_cell_expanded(
    expanded: &BTreeMap<usize, BTreeSet<(usize, ComplexPath)>>,
    data: usize,
    col: usize,
    path: &ComplexPath,
) -> bool {
    expanded
        .get(&data)
        .is_some_and(|columns| columns.contains(&(col, *path)))
}

impl GridView {
    /// Keep the per-grid complex-visualization flag in step with Options → 表格 → 可视化复杂列
    /// (DBeaver's `RESULT_TRANSFORM_COMPLEX_TYPES`). Turning it off collapses every expansion.
    pub(super) fn sync_complex_pref(&mut self, cx: &mut Context<'_, Self>) {
        let enabled = self
            .app
            .upgrade()
            .is_some_and(|app| app.read(cx).visualize_complex_columns());
        if self.complex_enabled == enabled {
            return;
        }
        self.complex_enabled = enabled;
        self.clear_complex_expansion();
    }

    /// The complex type of a display column, if any.
    pub(super) fn complex_type_for_col(&self, col: usize) -> Option<dbear_core::ComplexType> {
        self.state.columns.get(col).and_then(column_complex_type)
    }

    /// The effective cell text of a data row (staged edit wins over the fetched page value).
    fn effective_data_text(&self, data: usize, col: usize) -> Option<String> {
        if let Some(edited) = self.state.edits.get(&(data, col)) {
            return edited.clone();
        }
        let source = self.state.source_col(col);
        self.state.rows.get(data)?.get(source)?.as_edit_value()
    }

    /// Parse a data row's complex cell, caching by the effective text so re-rendering the same
    /// value (or scrolling) does not re-parse it every frame.
    pub(super) fn parsed_complex(&self, data: usize, col: usize) -> Option<Rc<ComplexValue>> {
        if !self.complex_enabled {
            return None;
        }
        let ty = self.complex_type_for_col(col)?;
        if !self.complex_cache.borrow().is_empty()
            && let Some((cached_text, cached)) = self.complex_cache.borrow().get(&(data, col))
        {
            let text = self.effective_data_text(data, col);
            if *cached_text == text {
                return cached.clone();
            }
        }
        let text = self.effective_data_text(data, col)?;
        let parsed = parse_complex(&text, &ty).map(Rc::new);
        self.complex_cache
            .borrow_mut()
            .insert((data, col), (Some(text), parsed.clone()));
        parsed
    }

    /// Parse a complex cell value with the shared render cache (used by the grid's row closure,
    /// which only holds snapshots and the cache handle).
    pub(super) fn parse_complex_cached(
        cache: &Rc<
            RefCell<
                std::collections::HashMap<
                    (usize, usize),
                    (Option<String>, Option<Rc<ComplexValue>>),
                >,
            >,
        >,
        key: (usize, usize),
        text: &str,
        ty: &dbear_core::ComplexType,
    ) -> Option<Rc<ComplexValue>> {
        if let Some((cached_text, cached)) = cache.borrow().get(&key)
            && cached_text.as_deref() == Some(text)
        {
            return cached.clone();
        }
        let parsed = parse_complex(text, ty).map(Rc::new);
        cache
            .borrow_mut()
            .insert(key, (Some(text.to_string()), parsed.clone()));
        parsed
    }

    /// Whether `(data, col, path)` is expanded.
    pub(super) fn is_complex_expanded_at(
        &self,
        data: usize,
        col: usize,
        path: &ComplexPath,
    ) -> bool {
        complex_cell_expanded(&self.complex_expanded, data, col, path)
    }

    /// The columns expanded at `(data, path)`.
    fn expanded_columns_at(&self, data: usize, path: &ComplexPath) -> Vec<usize> {
        self.complex_expanded
            .get(&data)
            .map(|columns| {
                columns
                    .iter()
                    .filter(|(_, expanded_path)| expanded_path == path)
                    .map(|(col, _)| *col)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The expanded child rows of `data` in pre-order (`LightGrid.collectNestedRows`): at each
    /// row path the expanded columns determine the shared child count, then each child recurses
    /// before the next sibling.
    fn collect_complex_rows(
        &self,
        data: usize,
        parent: ComplexPath,
        out: &mut Vec<ComplexChildRow>,
    ) {
        if parent.len() >= MAX_COMPLEX_DEPTH {
            return;
        }
        let expanded = self.expanded_columns_at(data, &parent);
        if expanded.is_empty() {
            return;
        }
        let mut count = 0usize;
        for col in expanded {
            if let Some(parsed) = self.parsed_complex(data, col)
                && let Some((value, _)) = parsed.path_value(&parent)
            {
                count = count.max(value.child_count());
            }
        }
        for index in 0..count {
            let Some(path) = parent.push(index) else {
                break;
            };
            out.push(ComplexChildRow { path });
            self.collect_complex_rows(data, path, out);
        }
    }

    fn build_complex_rows(&self, data: usize) -> Vec<ComplexChildRow> {
        let mut rows = Vec::new();
        self.collect_complex_rows(data, ComplexPath::ROOT, &mut rows);
        rows
    }

    /// The complex child blocks for the current page (empty when nothing is expanded, complex
    /// visualization is off, or no expanded row is visible under the Find All quick filter).
    pub(super) fn complex_blocks(&self) -> Vec<ComplexBlock> {
        if !self.complex_enabled || self.complex_expanded.is_empty() {
            return Vec::new();
        }
        let quick = self
            .find_quick_filter
            .as_ref()
            .map(|filter| filter.data_rows.as_slice());
        let data_rows = self.state.rows.len();
        let mut blocks = Vec::with_capacity(self.complex_expanded.len());
        for &data in self.complex_expanded.keys() {
            let rows = self.build_complex_rows(data);
            if rows.is_empty() {
                continue;
            }
            let Some(base) =
                identity_display_row(GridRow::Data(data), quick, &self.inserts, data_rows)
            else {
                continue;
            };
            blocks.push(ComplexBlock { base, data, rows });
        }
        blocks.sort_unstable_by_key(|block| block.base);
        blocks
    }

    /// Drop every expansion (page reload, sort/filter, quick filter change, complex off).
    pub(super) fn clear_complex_expansion(&mut self) {
        self.complex_expanded.clear();
        self.complex_cache.borrow_mut().clear();
        if let Some(view) = self.record_view.as_mut() {
            view.complex_expanded.clear();
        }
    }

    /// Drop every expansion while keeping the selection on the surviving rows: a selected child
    /// row collapses onto its owning data row (used when entering the record view).
    pub(super) fn clear_complex_expansion_preserving_selection(&mut self) {
        let origins = self.snapshot_selection_origins();
        self.clear_complex_expansion();
        self.restore_selection_origins(origins);
    }

    /// Snapshot the selection's row endpoints as origins so a toggle can remap them after the
    /// child-row layout changes.
    fn snapshot_selection_origins(
        &self,
    ) -> Option<(Vec<(Option<GridRow>, Option<GridRow>)>, usize)> {
        let selection = self.state.selection.as_ref()?;
        Some((
            selection
                .ranges
                .iter()
                .map(|range| (self.row_at(range.anchor.0), self.row_at(range.cursor.0)))
                .collect(),
            selection.active,
        ))
    }

    fn restore_selection_origins(
        &mut self,
        origins: Option<(Vec<(Option<GridRow>, Option<GridRow>)>, usize)>,
    ) {
        let Some((origins, active)) = origins else {
            return;
        };
        let mapped: Vec<Option<(usize, usize)>> = origins
            .iter()
            .map(|(anchor, cursor)| {
                Some((
                    anchor.and_then(|origin| self.resolve_complex_origin(origin))?,
                    cursor.and_then(|origin| self.resolve_complex_origin(origin))?,
                ))
            })
            .collect();
        let row_count = self.display_row_count();
        let Some(selection) = self.state.selection.as_mut() else {
            return;
        };
        let mut ranges = Vec::with_capacity(selection.ranges.len());
        for (range, mapped) in selection.ranges.iter().zip(mapped) {
            let Some((anchor, cursor)) = mapped else {
                continue;
            };
            if anchor >= row_count || cursor >= row_count {
                continue;
            }
            let mut range = range.clone();
            range.anchor.0 = anchor;
            range.cursor.0 = cursor;
            ranges.push(range);
        }
        selection.ranges = ranges;
        if selection.ranges.is_empty() {
            self.state.selection = None;
        } else {
            selection.active = active.min(selection.ranges.len() - 1);
        }
    }

    /// The display position of a row origin including complex child rows, or the nearest
    /// surviving ancestor row when the origin was collapsed.
    fn resolve_complex_origin(&self, origin: GridRow) -> Option<usize> {
        if let Some(row) = self.display_row_of_origin(origin) {
            return Some(row);
        }
        if let GridRow::ComplexChild { data, mut path } = origin {
            while !path.is_empty() {
                path = path.parent();
                let candidate = if path.is_empty() {
                    GridRow::Data(data)
                } else {
                    GridRow::ComplexChild { data, path }
                };
                if let Some(row) = self.display_row_of_origin(candidate) {
                    return Some(row);
                }
            }
        }
        None
    }

    /// The inverse of [`display_row_origin`] for any origin including complex child rows.
    pub(super) fn display_row_of_origin(&self, origin: GridRow) -> Option<usize> {
        let quick = self
            .find_quick_filter
            .as_ref()
            .map(|filter| filter.data_rows.as_slice());
        let data_rows = self.state.rows.len();
        let blocks = self.complex_blocks();
        let base_origin = match origin {
            GridRow::ComplexChild { data, .. } => GridRow::Data(data),
            other => other,
        };
        let base = identity_display_row(base_origin, quick, &self.inserts, data_rows)?;
        let shift_before = |limit: usize| -> usize {
            blocks
                .iter()
                .filter(|block| block.base < limit)
                .map(|block| block.rows.len())
                .sum()
        };
        match origin {
            GridRow::ComplexChild { data, path } => {
                let block = blocks
                    .iter()
                    .find(|block| block.data == data && block.base == base)?;
                let offset = block.offset_of(&path)?;
                Some(base + shift_before(base) + offset)
            }
            _ => Some(base + shift_before(base)),
        }
    }

    /// Toggle one data row's complex cell expansion at any nesting path.
    pub(super) fn toggle_complex_cell(
        &mut self,
        data: usize,
        col: usize,
        path: ComplexPath,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.complex_enabled || col >= self.state.visible_columns {
            return;
        }
        if !path.is_empty() && !self.is_complex_expanded_at(data, col, &path.parent()) {
            return;
        }
        let Some(parsed) = self.parsed_complex(data, col) else {
            return;
        };
        let Some((value, _)) = parsed.path_value(&path) else {
            return;
        };
        let expanded = self.is_complex_expanded_at(data, col, &path);
        if value.child_count() == 0 && !expanded {
            return;
        }
        let origins = self.snapshot_selection_origins();
        if expanded {
            let now_empty = if let Some(columns) = self.complex_expanded.get_mut(&data) {
                columns.remove(&(col, path));
                columns.is_empty()
            } else {
                false
            };
            if now_empty {
                self.complex_expanded.remove(&data);
            }
        } else {
            self.complex_expanded
                .entry(data)
                .or_default()
                .insert((col, path));
        }
        self.restore_selection_origins(origins);
        cx.notify();
    }

    /// The expandable columns of a row (data row or complex child row) and their expanded state:
    /// `(col, expanded)`.
    pub(super) fn complex_row_expandable_columns(&self, origin: GridRow) -> Vec<(usize, bool)> {
        if !self.complex_enabled {
            return Vec::new();
        }
        let (data, path) = match origin {
            GridRow::Data(data) => (data, ComplexPath::ROOT),
            GridRow::ComplexChild { data, path } => (data, path),
            GridRow::Insert(_) => return Vec::new(),
        };
        let mut result = Vec::new();
        for col in 0..self.state.visible_columns {
            if !path.is_empty() && !self.is_complex_expanded_at(data, col, &path.parent()) {
                continue;
            }
            let Some(parsed) = self.parsed_complex(data, col) else {
                continue;
            };
            let Some((value, _)) = parsed.path_value(&path) else {
                continue;
            };
            if value.child_count() == 0 {
                continue;
            }
            result.push((col, self.is_complex_expanded_at(data, col, &path)));
        }
        result
    }

    /// The row/cell under the keyboard cursor as a complex expand/collapse target when the cell
    /// is expandable (non-empty complex value on a data or nested child row).
    pub(super) fn selection_complex_target(
        &self,
        row: usize,
        col: usize,
    ) -> Option<(usize, ComplexPath)> {
        if !self.complex_enabled || col >= self.state.visible_columns {
            return None;
        }
        let (data, path) = match self.row_at(row)? {
            GridRow::Data(data) => (data, ComplexPath::ROOT),
            GridRow::ComplexChild { data, path } => (data, path),
            GridRow::Insert(_) => return None,
        };
        if !path.is_empty() && !self.is_complex_expanded_at(data, col, &path.parent()) {
            return None;
        }
        let parsed = self.parsed_complex(data, col)?;
        let (value, _) = parsed.path_value(&path)?;
        (value.child_count() > 0).then_some((data, path))
    }

    /// DBeaver's row-header expander (`LightGrid.toggleRowExpand(row, null)`): expand every
    /// expandable cell of the row, or collapse them all when they are all expanded already.
    pub(super) fn toggle_complex_row(&mut self, origin: GridRow, cx: &mut Context<'_, Self>) {
        if !self.complex_enabled {
            return;
        }
        let (data, path) = match origin {
            GridRow::Data(data) => (data, ComplexPath::ROOT),
            GridRow::ComplexChild { data, path } => (data, path),
            GridRow::Insert(_) => return,
        };
        let columns = self.complex_row_expandable_columns(origin);
        if columns.is_empty() {
            return;
        }
        let collapse_all = columns.iter().all(|(_, expanded)| *expanded);
        let origins = self.snapshot_selection_origins();
        for (col, expanded) in columns {
            if collapse_all {
                let now_empty = if let Some(entries) = self.complex_expanded.get_mut(&data) {
                    entries.remove(&(col, path));
                    entries.is_empty()
                } else {
                    false
                };
                if now_empty {
                    self.complex_expanded.remove(&data);
                }
            } else if !expanded {
                self.complex_expanded
                    .entry(data)
                    .or_default()
                    .insert((col, path));
            }
        }
        self.restore_selection_origins(origins);
        cx.notify();
    }

    /// The child cell of an expanded complex cell at `path` (for painting, copying or the context
    /// menu), or `None` when the cell is not visible (parent row not expanded / path missing).
    pub(super) fn complex_child_cell(
        &self,
        data: usize,
        col: usize,
        path: &ComplexPath,
    ) -> Option<ComplexChild> {
        if col >= self.state.visible_columns {
            return None;
        }
        if !path.is_empty() && !self.is_complex_expanded_at(data, col, &path.parent()) {
            return None;
        }
        let parsed = self.parsed_complex(data, col)?;
        let (value, field) = parsed.path_value(path)?;
        let expanded = self.is_complex_expanded_at(data, col, path);
        Some(complex_cell_view(value, field, expanded))
    }

    /// DBeaver's result-set "Open link" command (Alt+Space, `SpreadsheetPresentation.navigateLink`):
    /// toggles a boolean checkbox, expands/collapses a complex cell, or opens a hyperlink cell.
    pub(super) fn navigate_link_cell(&mut self, cx: &mut Context<'_, Self>) {
        if self.record_view.is_some() || self.state.key_status.is_some() {
            return;
        }
        let Some((row, col)) = self
            .state
            .selection
            .as_ref()
            .map(CellSelection::active_cursor)
        else {
            return;
        };
        if self.is_bool_cell(row, col, cx) {
            self.toggle_bool_cell((row, col), cx);
            return;
        }
        let target = match self.row_at(row) {
            Some(GridRow::Data(data)) => Some((data, ComplexPath::ROOT)),
            Some(GridRow::ComplexChild { data, path }) => Some((data, path)),
            _ => None,
        };
        if let Some((data, path)) = target
            && let Some(parsed) = self.parsed_complex(data, col)
            && let Some((value, _)) = parsed.path_value(&path)
            && value.child_count() > 0
        {
            self.toggle_complex_cell(data, col, path, cx);
            return;
        }
        if let Some(value) = self.cell_edit_value(row, col)
            && super::grid_view::is_hyperlink_text(&value)
        {
            cx.open_url(&value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dbear_core::{ComplexField, ComplexType};

    fn array_type(element: Option<ComplexType>) -> ComplexType {
        ComplexType::Array {
            element: element.map(Box::new),
        }
    }

    fn struct_type(fields: Vec<(&str, Option<ComplexType>)>) -> ComplexType {
        ComplexType::Struct {
            fields: fields
                .into_iter()
                .map(|(name, complex)| ComplexField {
                    name: name.to_string(),
                    data_type: String::new(),
                    complex: complex.map(Box::new),
                })
                .collect(),
        }
    }

    #[test]
    fn parses_postgres_array_literals_like_dbeaver() {
        let ty = array_type(None);
        assert_eq!(
            parse_complex("{1,2,3}", &ty),
            Some(ComplexValue::Array(vec![
                ComplexValue::Scalar("1".into()),
                ComplexValue::Scalar("2".into()),
                ComplexValue::Scalar("3".into()),
            ]))
        );
        assert_eq!(
            parse_complex("{}", &ty),
            Some(ComplexValue::Array(Vec::new()))
        );
        assert_eq!(
            parse_complex("{\"a,b\",\"say \\\"hi\\\"\",NULL,\"NULL\",\"\"}", &ty),
            Some(ComplexValue::Array(vec![
                ComplexValue::Scalar("a,b".into()),
                ComplexValue::Scalar("say \"hi\"".into()),
                ComplexValue::Null,
                ComplexValue::Scalar("NULL".into()),
                ComplexValue::Scalar(String::new()),
            ]))
        );
        assert_eq!(
            parse_complex("{{1,2},{3,4}}", &ty),
            Some(ComplexValue::Array(vec![
                ComplexValue::Array(vec![
                    ComplexValue::Scalar("1".into()),
                    ComplexValue::Scalar("2".into())
                ]),
                ComplexValue::Array(vec![
                    ComplexValue::Scalar("3".into()),
                    ComplexValue::Scalar("4".into())
                ]),
            ]))
        );
        // Non-default bounds prefix is ignored like pgjdbc's parser.
        assert_eq!(
            parse_complex("[0:1]={7,8}", &ty),
            Some(ComplexValue::Array(vec![
                ComplexValue::Scalar("7".into()),
                ComplexValue::Scalar("8".into()),
            ]))
        );
        assert!(parse_complex("not-an-array", &ty).is_none());
    }

    #[test]
    fn parses_postgres_composite_and_nested_composites() {
        let ty = struct_type(vec![
            ("id", None),
            ("name", None),
            ("tags", Some(array_type(None))),
            ("other", Some(struct_type(vec![("x", None)]))),
        ]);
        let parsed = parse_complex("(1,\"a,b\",\"{x,y}\",\"(9)\")", &ty).unwrap();
        match parsed {
            ComplexValue::Struct(fields) => {
                assert_eq!(fields.len(), 4);
                assert_eq!(fields[0].0, "id");
                assert_eq!(fields[0].1, ComplexValue::Scalar("1".into()));
                assert_eq!(fields[1].1, ComplexValue::Scalar("a,b".into()));
                assert_eq!(
                    fields[2].1,
                    ComplexValue::Array(vec![
                        ComplexValue::Scalar("x".into()),
                        ComplexValue::Scalar("y".into())
                    ])
                );
                assert_eq!(
                    fields[3].1,
                    ComplexValue::Struct(vec![("x".to_string(), ComplexValue::Scalar("9".into()))])
                );
            }
            other => panic!("expected struct, got {other:?}"),
        }
        // Unquoted empty fields are NULL, quoted empty is the empty string.
        let nulls = parse_complex(
            "(,,\"\",)",
            &struct_type(vec![("a", None), ("b", None), ("c", None), ("d", None)]),
        )
        .unwrap();
        match nulls {
            ComplexValue::Struct(fields) => {
                assert_eq!(fields[0].1, ComplexValue::Null);
                assert_eq!(fields[1].1, ComplexValue::Null);
                assert_eq!(fields[2].1, ComplexValue::Scalar(String::new()));
                assert_eq!(fields[3].1, ComplexValue::Null);
            }
            other => panic!("expected struct, got {other:?}"),
        }
        // Doubled quotes escape a quote.
        assert_eq!(
            parse_composite_literal("(\"a\"\"b\")"),
            Some(vec![Some("a\"b".to_string())])
        );
    }

    #[test]
    fn array_of_composites_expands_and_resolves_nested_fields() {
        let ty = array_type(Some(struct_type(vec![("id", None), ("name", None)])));
        let parsed = parse_complex("{\"(1,alice)\",\"(2,bob)\"}", &ty).unwrap();
        assert_eq!(parsed.child_count(), 2);
        let first = parsed.child_at(0).unwrap();
        assert_eq!(first.display, "(1,alice)");
        assert_eq!(first.copy.as_deref(), Some("(1,alice)"));
        match &parsed {
            ComplexValue::Array(items) => {
                assert!(matches!(items[0], ComplexValue::Struct(_)));
            }
            other => panic!("expected array, got {other:?}"),
        }
        // Grandchildren: path [0] is the first composite, [0, 1] its `name` field.
        let element = ComplexPath::ROOT.push(0).unwrap();
        let (value, field) = parsed.path_value(&element).unwrap();
        assert_eq!(field, None);
        assert_eq!(value.child_count(), 2);
        let field_path = element.push(1).unwrap();
        let (value, field) = parsed.path_value(&field_path).unwrap();
        assert_eq!(field, Some("name"));
        let cell = complex_cell_view(value, field, false);
        assert_eq!(cell.display, "name: alice");
        assert_eq!(cell.copy.as_deref(), Some("alice"));
    }

    #[test]
    fn struct_children_prefix_field_names_for_display_and_copy_values() {
        let ty = struct_type(vec![("id", None), ("tags", Some(array_type(None)))]);
        let parsed = parse_complex("(7,\"{a,b}\")", &ty).unwrap();
        let first = parsed.child_at(0).unwrap();
        assert_eq!(first.display, "id: 7");
        assert_eq!(first.copy.as_deref(), Some("7"));
        let second = parsed.child_at(1).unwrap();
        assert_eq!(second.display, "tags: {a,b}");
        assert_eq!(second.copy.as_deref(), Some("{a,b}"));
        assert!(parsed.child_at(2).is_none());
        // Expanding the nested array field: path [1, 0] resolves the first tag.
        let path = ComplexPath::ROOT.push(1).unwrap().push(0).unwrap();
        let (value, field) = parsed.path_value(&path).unwrap();
        let cell = complex_cell_view(value, field, false);
        assert_eq!(cell.display, "a");
        assert_eq!(cell.copy.as_deref(), Some("a"));
        // Expanded non-empty array cells render `[N]`; empty arrays render blank.
        let expanded = complex_cell_view(
            &parse_complex("{{1,2},{3}}", &array_type(None)).unwrap(),
            None,
            true,
        );
        assert_eq!(expanded.display, "[2]");
        let empty = complex_cell_view(&ComplexValue::Array(Vec::new()), None, true);
        assert_eq!(empty.display, "");
    }

    #[test]
    fn complex_path_parent_push_and_labels() {
        let root = ComplexPath::ROOT;
        assert!(root.is_empty());
        assert_eq!(root.row_label(1), "2");
        let first = root.push(0).unwrap();
        let second = first.push(2).unwrap();
        assert_eq!(second.len(), 2);
        assert_eq!(second.parent(), first);
        assert_eq!(second.row_label(1), "2.1.3");
        let mut deep = root;
        for index in 0..MAX_COMPLEX_DEPTH {
            deep = deep.push(index).unwrap();
        }
        assert!(deep.push(0).is_none());
    }

    #[test]
    fn expanded_rows_insert_children_after_their_data_row() {
        let inserts = vec![PendingInsert::appended()];
        // Base display: Data(0), Data(1), Insert(0); expanding Data(0) adds two children.
        let child0 = ComplexPath::ROOT.push(0).unwrap();
        let child1 = ComplexPath::ROOT.push(1).unwrap();
        let blocks = vec![ComplexBlock {
            base: 0,
            data: 0,
            rows: vec![
                ComplexChildRow { path: child0 },
                ComplexChildRow { path: child1 },
            ],
        }];
        assert_eq!(
            display_row_origin(None, &inserts, 2, &blocks, 0),
            Some(GridRow::Data(0))
        );
        assert_eq!(
            display_row_origin(None, &inserts, 2, &blocks, 1),
            Some(GridRow::ComplexChild {
                data: 0,
                path: child0
            })
        );
        assert_eq!(
            display_row_origin(None, &inserts, 2, &blocks, 2),
            Some(GridRow::ComplexChild {
                data: 0,
                path: child1
            })
        );
        assert_eq!(
            display_row_origin(None, &inserts, 2, &blocks, 3),
            Some(GridRow::Data(1))
        );
        assert_eq!(
            display_row_origin(None, &inserts, 2, &blocks, 4),
            Some(GridRow::Insert(0))
        );
        // Nested pre-order: child [0], its children [0,0], [0,1], then sibling [1].
        let nested0 = child0.push(0).unwrap();
        let nested1 = child0.push(1).unwrap();
        let blocks = vec![ComplexBlock {
            base: 0,
            data: 0,
            rows: vec![
                ComplexChildRow { path: child0 },
                ComplexChildRow { path: nested0 },
                ComplexChildRow { path: nested1 },
                ComplexChildRow { path: child1 },
            ],
        }];
        assert_eq!(
            display_row_origin(None, &[], 1, &blocks, 3),
            Some(GridRow::ComplexChild {
                data: 0,
                path: nested1
            })
        );
        assert_eq!(blocks[0].offset_of(&nested1), Some(3));
        // Two expanded rows: children of the first shift the second row's position.
        let blocks = vec![
            ComplexBlock {
                base: 0,
                data: 0,
                rows: vec![
                    ComplexChildRow { path: child0 },
                    ComplexChildRow { path: child1 },
                ],
            },
            ComplexBlock {
                base: 2,
                data: 2,
                rows: vec![ComplexChildRow { path: child0 }],
            },
        ];
        assert_eq!(
            display_row_origin(None, &[], 3, &blocks, 4),
            Some(GridRow::Data(2))
        );
        assert_eq!(
            display_row_origin(None, &[], 3, &blocks, 5),
            Some(GridRow::ComplexChild {
                data: 2,
                path: child0
            })
        );
        // Quick filter: matching Data(1) only; inserts follow matching rows, expansion of hidden
        // rows contributes no blocks.
        let quick = [1usize];
        assert_eq!(
            display_row_origin(Some(&quick), &inserts, 2, &[], 0),
            Some(GridRow::Data(1))
        );
        assert_eq!(
            display_row_origin(Some(&quick), &inserts, 2, &[], 1),
            Some(GridRow::Insert(0))
        );
    }

    #[test]
    fn inferred_array_metadata_comes_from_bracket_suffix() {
        let column = ColumnInfo {
            name: "tags".into(),
            data_type: "integer[]".into(),
            nullable: true,
            primary_key: false,
            auto_increment: false,
            generated: false,
            comment: String::new(),
            complex: None,
        };
        assert!(matches!(
            column_complex_type(&column),
            Some(ComplexType::Array { .. })
        ));
    }

    #[test]
    fn recursive_array_elements_parse_nested_composites() {
        let ty = array_type(Some(struct_type(vec![
            ("id", None),
            ("tags", Some(array_type(None))),
        ])));
        let parsed = parse_complex("{\"(1,\\\"{a,b}\\\")\"}", &ty).unwrap();
        let path = ComplexPath::ROOT
            .push(0)
            .unwrap()
            .push(1)
            .unwrap()
            .push(0)
            .unwrap();
        let (value, field) = parsed.path_value(&path).unwrap();
        assert_eq!(field, None);
        let cell = complex_cell_view(value, field, false);
        assert_eq!(cell.display, "a");
        assert_eq!(cell.copy.as_deref(), Some("a"));
    }
}
