//! DBeaver's "Visualize complex columns" expansion for PostgreSQL-style complex values.
//!
//! [`SpreadsheetPresentation`] renders a `DBDCollection` / `DBDComposite` cell with an
//! expand/collapse icon and, when expanded, inserts child rows under the owning row (one per
//! element/field). The value itself stays the engine's text literal; this module parses it
//! lazily from [`dbear_core::ComplexType`] metadata resolved by the driver (PostgreSQL's
//! `pg_type` shape) and shares the same PG literal rules as DBeaver's `PostgreValueParser`.

use super::grid::{filtered_row_origin, identity_display_row};
use super::*;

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
    pub(super) fn is_array(&self) -> bool {
        matches!(self, ComplexValue::Array(_))
    }

    /// Number of direct child rows (array length / composite field count).
    pub(super) fn child_count(&self) -> usize {
        match self {
            ComplexValue::Array(items) => items.len(),
            ComplexValue::Struct(fields) => fields.len(),
            ComplexValue::Scalar(_) | ComplexValue::Null => 0,
        }
    }

    /// The child at `index`, or `None` when out of range.
    pub(super) fn child_at(&self, index: usize) -> Option<ComplexChild> {
        match self {
            ComplexValue::Array(items) => {
                let value = items.get(index)?;
                Some(child_from_value(value))
            }
            ComplexValue::Struct(fields) => {
                let (name, value) = fields.get(index)?;
                Some(match value {
                    ComplexValue::Null => ComplexChild {
                        display: format!("{name}: "),
                        copy: None,
                        is_null: true,
                    },
                    other => {
                        let text = other.render();
                        ComplexChild {
                            display: format!("{name}: {text}"),
                            copy: Some(text),
                            is_null: false,
                        }
                    }
                })
            }
            ComplexValue::Scalar(_) | ComplexValue::Null => None,
        }
    }

    /// PostgreSQL-like literal text for nested arrays/records (used when an element is itself
    /// complex and shown on a child row).
    pub(super) fn render(&self) -> String {
        match self {
            ComplexValue::Null => String::new(),
            ComplexValue::Scalar(text) => text.clone(),
            ComplexValue::Array(items) => {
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
            ComplexValue::Struct(fields) => {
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
        }
    }
}

fn render_nested(value: &ComplexValue) -> String {
    match value {
        ComplexValue::Null => String::new(),
        ComplexValue::Scalar(text) => text.clone(),
        other => other.render(),
    }
}

fn child_from_value(value: &ComplexValue) -> ComplexChild {
    match value {
        ComplexValue::Null => ComplexChild {
            display: String::new(),
            copy: None,
            is_null: true,
        },
        ComplexValue::Scalar(text) => ComplexChild {
            display: text.clone(),
            copy: Some(text.clone()),
            is_null: false,
        },
        other => {
            let text = other.render();
            ComplexChild {
                display: text.clone(),
                copy: Some(text),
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
/// (`{"(1,foo)","(2,bar)"}`); parse them with the element type.
fn coerce_array_items(
    items: Vec<ComplexValue>,
    element: Option<&dbear_core::ComplexType>,
) -> Vec<ComplexValue> {
    let Some(element) = element else {
        return items;
    };
    if !matches!(element, dbear_core::ComplexType::Struct { .. }) {
        return items;
    }
    items
        .into_iter()
        .map(|item| match item {
            ComplexValue::Scalar(text) => {
                parse_complex(&text, element).unwrap_or(ComplexValue::Scalar(text))
            }
            other => other,
        })
        .collect()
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

/// A block of complex child rows inserted right after one data row's base display position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ComplexBlock {
    /// Base display position of the owning data row (before complex children were inserted).
    pub base: usize,
    pub data: usize,
    /// Number of child rows (max over the expanded complex columns of this row).
    pub count: usize,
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
        if display < start + 1 + block.count {
            return Some(GridRow::ComplexChild {
                data: block.data,
                index: display - start - 1,
            });
        }
        shift += block.count;
    }
    filtered_row_origin(
        quick_data_rows,
        inserts,
        data_rows,
        display.checked_sub(shift)?,
    )
}

impl GridView {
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

    pub(super) fn is_complex_expanded(&self, data: usize, col: usize) -> bool {
        self.complex_expanded
            .get(&data)
            .is_some_and(|columns| columns.contains(&col))
    }

    /// The number of child rows shown under `data` (the max child count over its expanded columns,
    /// matching DBeaver's `RowExpandState.getMaxLength`).
    fn expanded_child_count(&self, data: usize) -> usize {
        self.complex_expanded
            .get(&data)
            .map(|columns| {
                columns
                    .iter()
                    .map(|&col| {
                        self.parsed_complex(data, col)
                            .map(|value| value.child_count())
                            .unwrap_or(0)
                    })
                    .max()
                    .unwrap_or(0)
            })
            .unwrap_or(0)
    }

    /// The complex child blocks for the current page (empty when nothing is expanded or no
    /// expanded row is visible under the Find All quick filter).
    pub(super) fn complex_blocks(&self) -> Vec<ComplexBlock> {
        if self.complex_expanded.is_empty() {
            return Vec::new();
        }
        let quick = self
            .find_quick_filter
            .as_ref()
            .map(|filter| filter.data_rows.as_slice());
        let data_rows = self.state.rows.len();
        let mut blocks = Vec::with_capacity(self.complex_expanded.len());
        for &data in self.complex_expanded.keys() {
            let count = self.expanded_child_count(data);
            if count == 0 {
                continue;
            }
            let Some(base) =
                identity_display_row(GridRow::Data(data), quick, &self.inserts, data_rows)
            else {
                continue;
            };
            blocks.push(ComplexBlock { base, data, count });
        }
        blocks.sort_unstable_by_key(|block| block.base);
        blocks
    }

    /// Drop every expansion (page reload, sort/filter, quick filter change).
    pub(super) fn clear_complex_expansion(&mut self) {
        self.complex_expanded.clear();
        self.complex_cache.borrow_mut().clear();
    }

    /// Toggle one data row's complex cell expansion.
    pub(super) fn toggle_complex_cell(
        &mut self,
        data: usize,
        col: usize,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(value) = self.parsed_complex(data, col) else {
            return;
        };
        let expanded = self.is_complex_expanded(data, col);
        if value.child_count() == 0 && !expanded {
            return;
        }
        let parent_display = self.complex_data_display_row(data);
        let old_count = self.expanded_child_count(data);
        if expanded {
            if let Some(columns) = self.complex_expanded.get_mut(&data) {
                columns.remove(&col);
                if columns.is_empty() {
                    self.complex_expanded.remove(&data);
                }
            }
        } else {
            self.complex_expanded.entry(data).or_default().insert(col);
        }
        let new_count = self.expanded_child_count(data);
        if let Some(parent_display) = parent_display {
            self.adjust_selection_for_complex_change(parent_display, old_count, new_count);
        }
        cx.notify();
    }

    /// The display row of a data row including the child rows of expansions above it.
    fn complex_data_display_row(&self, data: usize) -> Option<usize> {
        let quick = self
            .find_quick_filter
            .as_ref()
            .map(|filter| filter.data_rows.as_slice());
        let base = identity_display_row(
            GridRow::Data(data),
            quick,
            &self.inserts,
            self.state.rows.len(),
        )?;
        let shift: usize = self
            .complex_blocks()
            .iter()
            .filter(|block| block.base < base)
            .map(|block| block.count)
            .sum();
        Some(base + shift)
    }

    /// Keep the selection on the same cells when child rows are inserted/removed after
    /// `parent_display` (mirrors DBeaver's grid re-selecting the same row positions).
    fn adjust_selection_for_complex_change(
        &mut self,
        parent_display: usize,
        old_count: usize,
        new_count: usize,
    ) {
        if old_count == new_count {
            return;
        }
        let old_end = parent_display + 1 + old_count;
        let new_end = parent_display + 1 + new_count;
        let moved = |row: usize| -> Option<usize> {
            if new_count > old_count {
                Some(if row >= old_end {
                    row + (new_count - old_count)
                } else {
                    row
                })
            } else if row >= old_end {
                Some(row - (old_count - new_count))
            } else if row >= new_end {
                Some(if new_count > 0 {
                    new_end - 1
                } else {
                    parent_display
                })
            } else {
                Some(row)
            }
        };
        let row_count = self.display_row_count();
        if let Some(selection) = self.state.selection.as_mut() {
            for range in selection.ranges.iter_mut() {
                if let Some(row) = moved(range.anchor.0) {
                    range.anchor.0 = row;
                }
                if let Some(row) = moved(range.cursor.0) {
                    range.cursor.0 = row;
                }
            }
            selection
                .ranges
                .retain(|range| range.anchor.0 < row_count && range.cursor.0 < row_count);
            if selection.ranges.is_empty() {
                self.state.selection = None;
            } else if selection.active >= selection.ranges.len() {
                selection.active = selection.ranges.len() - 1;
            }
        }
    }

    /// The child cell of an expanded complex column at `index`, for painting a child row.
    pub(super) fn complex_child_cell(
        &self,
        data: usize,
        col: usize,
        index: usize,
    ) -> Option<ComplexChild> {
        self.parsed_complex(data, col)?.child_at(index)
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
        if let Some(GridRow::Data(data)) = self.row_at(row)
            && let Some(parsed) = self.parsed_complex(data, col)
            && parsed.child_count() > 0
        {
            self.toggle_complex_cell(data, col, cx);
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
    fn array_of_composites_expands_into_struct_children() {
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
    }

    #[test]
    fn expanded_rows_insert_children_after_their_data_row() {
        let inserts = vec![PendingInsert::appended()];
        // Base display: Data(0), Data(1), Insert(0); expanding Data(0) adds two children.
        let blocks = vec![ComplexBlock {
            base: 0,
            data: 0,
            count: 2,
        }];
        assert_eq!(
            display_row_origin(None, &inserts, 2, &blocks, 0),
            Some(GridRow::Data(0))
        );
        assert_eq!(
            display_row_origin(None, &inserts, 2, &blocks, 1),
            Some(GridRow::ComplexChild { data: 0, index: 0 })
        );
        assert_eq!(
            display_row_origin(None, &inserts, 2, &blocks, 2),
            Some(GridRow::ComplexChild { data: 0, index: 1 })
        );
        assert_eq!(
            display_row_origin(None, &inserts, 2, &blocks, 3),
            Some(GridRow::Data(1))
        );
        assert_eq!(
            display_row_origin(None, &inserts, 2, &blocks, 4),
            Some(GridRow::Insert(0))
        );
        // Two expanded rows: children of the first shift the second row's position.
        let blocks = vec![
            ComplexBlock {
                base: 0,
                data: 0,
                count: 2,
            },
            ComplexBlock {
                base: 2,
                data: 2,
                count: 1,
            },
        ];
        assert_eq!(
            display_row_origin(None, &[], 3, &blocks, 4),
            Some(GridRow::Data(2))
        );
        assert_eq!(
            display_row_origin(None, &[], 3, &blocks, 5),
            Some(GridRow::ComplexChild { data: 2, index: 0 })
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
}
