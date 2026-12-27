//! Source-file readers for DBear's Import Wizard.
//!
//! The wizard needs a source's table names (to auto-match fields) and their data rows (to write
//! into the destination table), with every cell rendered as text. The readers live here rather
//! than in the UI so adding another source format is a change to one crate; the app only depends
//! on [`SourceKind`], [`SheetData`] and [`ColumnDef`](dbear_core::ColumnDef).
//!
//! Excel workbooks (`.xlsx`, `.xls`, `.xlsm`, `.xlsb`, `.ods`) are read through `calamine` with
//! its `dates` feature, so date-formatted cells arrive as dates instead of serial numbers. CSV
//! (comma preferred) and text (tab preferred) detect their field delimiter from the header and
//! early rows with a small delimiter-aware parser that understands RFC 4180 quoting; both decode
//! as UTF-8, UTF-16 with a BOM, or fall back to GB18030 for legacy Chinese files.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use calamine::{Data, Reader, open_workbook_auto};
use dbear_core::ColumnDef;

/// A source-file error, rendered to the user by the wizard.
#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("could not open the file: {0}")]
    Open(String),

    #[error("could not read the file: {0}")]
    Read(String),
}

pub type Result<T> = std::result::Result<T, ImportError>;

/// The source formats the Import Wizard can read, in the order it offers them. A workbook has one
/// table per worksheet; delimited text, JSON and XML files have a single table named after the
/// file; a SQL file has one table per `INSERT INTO` target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    Excel,
    Csv,
    Text,
    Json,
    Xml,
    Sql,
}

impl SourceKind {
    /// The source's table names: a workbook's worksheets, the file stem for a single-table file, or
    /// the distinct `INSERT INTO` targets of a SQL script.
    pub fn tables(self, path: &Path) -> Result<Vec<String>> {
        match self {
            SourceKind::Excel => sheet_names(path),
            SourceKind::Csv | SourceKind::Text | SourceKind::Json | SourceKind::Xml => {
                validate_source_file(path)?;
                Ok(vec![file_stem(path)])
            }
            SourceKind::Sql => sql_table_names(path),
        }
    }

    /// Read one of [`SourceKind::tables`]. For single-table formats `table` is only a label and
    /// the whole file is read.
    pub fn read(self, path: &Path, table: &str) -> Result<SheetData> {
        match self {
            SourceKind::Excel => read_sheet(path, table),
            // Both kinds detect their delimiter; CSV prefers a comma on a tie, TXT prefers a tab.
            SourceKind::Csv => read_delimited(path, None, true),
            SourceKind::Text => read_delimited(path, None, false),
            SourceKind::Json => read_json(path),
            SourceKind::Xml => read_xml(path),
            SourceKind::Sql => read_sql(path, table),
        }
    }
}

/// Validate that a single-table source path names a readable regular file before the mapping page
/// opens, so a mistyped path fails as soon as it is loaded.
fn validate_source_file(path: &Path) -> Result<()> {
    let metadata = std::fs::metadata(path).map_err(|error| ImportError::Open(error.to_string()))?;
    if !metadata.is_file() {
        return Err(ImportError::Open("the path is not a file".to_string()));
    }
    Ok(())
}

/// Read a source file as text: UTF-8 (with an optional BOM) or GB18030 fallback for legacy files.
fn read_source_text(path: &Path) -> Result<String> {
    let bytes = std::fs::read(path).map_err(|error| ImportError::Open(error.to_string()))?;
    Ok(decode_text(&bytes))
}

// ---------------------------------------------------------------------------------------------
// JSON
// ---------------------------------------------------------------------------------------------

/// Read a JSON document as one sheet. A top-level array is the row list; a top-level object with
/// an array property uses the longest such array (DBeaver's JSON importer's row container), and
/// otherwise the object itself is one row. NDJSON (one object per line) is accepted when the whole
/// file is not a single JSON document.
fn read_json(path: &Path) -> Result<SheetData> {
    let text = read_source_text(path)?;
    let value = parse_json_document(&text)?;
    Ok(json_to_sheet(&value))
}

/// Parse a JSON document, falling back to one JSON value per line.
fn parse_json_document(text: &str) -> Result<serde_json::Value> {
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(value) => Ok(value),
        Err(document_error) => {
            let mut values = Vec::new();
            for (index, line) in text
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .enumerate()
            {
                match serde_json::from_str::<serde_json::Value>(line) {
                    Ok(value) => values.push(value),
                    Err(error) => {
                        return Err(ImportError::Read(format!(
                            "invalid JSON (line {}): {error}",
                            index + 1
                        )));
                    }
                }
            }
            if values.is_empty() {
                return Err(ImportError::Read(format!("invalid JSON: {document_error}")));
            }
            Ok(serde_json::Value::Array(values))
        }
    }
}

/// The row values of a JSON document.
fn json_record_values(value: &serde_json::Value) -> Vec<&serde_json::Value> {
    match value {
        serde_json::Value::Array(items) => items.iter().collect(),
        serde_json::Value::Object(map) => map
            .values()
            .filter_map(|value| match value {
                serde_json::Value::Array(items) if !items.is_empty() => Some(items.as_slice()),
                _ => None,
            })
            .max_by_key(|items| items.len())
            .map(|items| items.iter().collect())
            .unwrap_or_else(|| vec![value]),
        other => vec![other],
    }
}

/// Render one JSON value as a text cell: scalars keep their JSON spelling, nested objects and
/// arrays serialize back to compact JSON, and `null` is an empty cell.
fn json_cell(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::Null => None,
        serde_json::Value::String(text) => Some(text.clone()),
        serde_json::Value::Bool(value) => Some(value.to_string()),
        serde_json::Value::Number(value) => Some(value.to_string()),
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => {
            serde_json::to_string(value).ok()
        }
    }
}

/// Turn parsed JSON into a sheet: every object key becomes a column (union in first-appearance
/// order), non-object rows go into a single `value` column.
fn json_to_sheet(value: &serde_json::Value) -> SheetData {
    let records = json_record_values(value);
    if records.is_empty() {
        return SheetData::default();
    }
    let mut names: Vec<String> = Vec::new();
    let mut name_index: HashMap<String, usize> = HashMap::new();
    let mut rows: Vec<Vec<Option<String>>> = Vec::with_capacity(records.len());
    for record in records {
        if let serde_json::Value::Object(map) = record {
            let mut row: Vec<Option<String>> = Vec::new();
            for (key, value) in map {
                let index = match name_index.get(key.as_str()) {
                    Some(&index) => index,
                    None => {
                        let index = names.len();
                        names.push(key.clone());
                        name_index.insert(key.clone(), index);
                        index
                    }
                };
                if row.len() <= index {
                    row.resize(index + 1, None);
                }
                row[index] = json_cell(value);
            }
            rows.push(row);
        } else {
            let index = match name_index.get("value") {
                Some(&index) => index,
                None => {
                    let index = names.len();
                    names.push("value".to_string());
                    name_index.insert("value".to_string(), index);
                    index
                }
            };
            let mut row = vec![None; index + 1];
            row[index] = json_cell(record);
            rows.push(row);
        }
    }
    finish_sheet(names.into_iter().map(Some).collect(), rows)
}

// ---------------------------------------------------------------------------------------------
// XML
// ---------------------------------------------------------------------------------------------

/// A minimal XML tree node: enough to find the repeated record elements and read each field's
/// text, without pulling an extra DOM crate into the tree.
struct XmlNode {
    name: String,
    attrs: Vec<(String, String)>,
    text: String,
    children: Vec<XmlNode>,
}

/// Read an XML file as one sheet. The repeated child elements under the root become rows (as in
/// `<rows><row>…</row><row>…</row></rows>`); a root with distinct child fields is itself one row.
fn read_xml(path: &Path) -> Result<SheetData> {
    let text = read_source_text(path)?;
    let roots = parse_xml_tree(&text)?;
    Ok(xml_to_sheet(&roots))
}

fn parse_xml_tree(text: &str) -> Result<Vec<XmlNode>> {
    let mut reader = quick_xml::Reader::from_str(text);
    // Keep text chunks untrimmed so spaces around entity references (`A &amp; B`) survive; the
    // finished cell text is trimmed once in `xml_node_text`.
    reader.config_mut().trim_text(false);
    let mut roots: Vec<XmlNode> = Vec::new();
    let mut stack: Vec<XmlNode> = Vec::new();
    loop {
        match reader.read_event() {
            Err(error) => return Err(ImportError::Read(format!("invalid XML: {error}"))),
            Ok(quick_xml::events::Event::Eof) => break,
            Ok(quick_xml::events::Event::Start(element)) => {
                stack.push(xml_node_from_start(&element));
            }
            Ok(quick_xml::events::Event::Empty(element)) => {
                let node = xml_node_from_start(&element);
                attach_xml_node(&mut roots, &mut stack, node);
            }
            Ok(quick_xml::events::Event::End(_)) => {
                if let Some(node) = stack.pop() {
                    attach_xml_node(&mut roots, &mut stack, node);
                }
            }
            Ok(quick_xml::events::Event::Text(data)) => {
                if let Some(node) = stack.last_mut() {
                    node.text.push_str(data.as_ref());
                }
            }
            Ok(quick_xml::events::Event::CData(data)) => {
                if let Some(node) = stack.last_mut() {
                    node.text.push_str(data.as_ref());
                }
            }
            Ok(quick_xml::events::Event::GeneralRef(reference)) => {
                if let Some(node) = stack.last_mut() {
                    let name = reference.as_ref();
                    if let Some(rest) = name.strip_prefix('#') {
                        let code = if let Some(hex) = rest.strip_prefix(['x', 'X']) {
                            u32::from_str_radix(hex, 16).ok()
                        } else {
                            rest.parse::<u32>().ok()
                        };
                        if let Some(character) = code.and_then(char::from_u32) {
                            node.text.push(character);
                        }
                    } else if let Some(entity) = quick_xml::escape::resolve_predefined_entity(name)
                    {
                        node.text.push_str(entity);
                    } else {
                        node.text.push('&');
                        node.text.push_str(name);
                        node.text.push(';');
                    }
                }
            }
            _ => {}
        }
    }
    Ok(roots)
}

fn xml_node_from_start(element: &quick_xml::events::BytesStart<'_>) -> XmlNode {
    let mut attrs = Vec::new();
    for attribute in element.attributes().flatten() {
        let key = attribute.key.as_ref().to_string();
        let value = attribute
            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
            .map(|value| value.into_owned())
            .unwrap_or_default();
        attrs.push((key, value));
    }
    XmlNode {
        name: element.name().as_ref().to_string(),
        attrs,
        text: String::new(),
        children: Vec::new(),
    }
}

fn attach_xml_node(roots: &mut Vec<XmlNode>, stack: &mut [XmlNode], node: XmlNode) {
    if let Some(parent) = stack.last_mut() {
        parent.children.push(node);
    } else {
        roots.push(node);
    }
}

/// The elements acting as rows: repeated children of the root when one tag repeats (or all
/// children share a tag), otherwise the root itself.
fn xml_record_nodes(roots: &[XmlNode]) -> Vec<&XmlNode> {
    let Some(root) = roots.first() else {
        return Vec::new();
    };
    if root.children.is_empty() {
        return vec![root];
    }
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for child in &root.children {
        match counts
            .iter_mut()
            .find(|(name, _)| *name == child.name.as_str())
        {
            Some((_, count)) => *count += 1,
            None => counts.push((child.name.as_str(), 1)),
        }
    }
    let chosen = if counts.len() == 1 {
        Some(counts[0].0)
    } else {
        counts
            .iter()
            .filter(|(_, count)| *count > 1)
            .max_by_key(|(_, count)| *count)
            .map(|(name, _)| *name)
    };
    match chosen {
        Some(name) => root
            .children
            .iter()
            .filter(|child| child.name == name)
            .collect(),
        None => vec![root],
    }
}

fn xml_node_text(node: &XmlNode) -> String {
    let mut text = node.text.clone();
    for child in &node.children {
        text.push_str(&xml_node_text(child));
    }
    text.trim().to_string()
}

/// Turn the parsed XML tree into a sheet: the repeated record elements are the rows and each
/// record's child elements (then attributes) are its cells.
fn xml_to_sheet(roots: &[XmlNode]) -> SheetData {
    let records = xml_record_nodes(roots);
    if records.is_empty() {
        return SheetData::default();
    }
    let mut names: Vec<String> = Vec::new();
    let mut name_index: HashMap<String, usize> = HashMap::new();
    let mut rows: Vec<Vec<Option<String>>> = Vec::with_capacity(records.len());
    for record in records {
        let mut row: Vec<Option<String>> = Vec::new();
        let put = |name: &str,
                   value: Option<String>,
                   names: &mut Vec<String>,
                   name_index: &mut HashMap<String, usize>,
                   row: &mut Vec<Option<String>>| {
            let index = match name_index.get(name) {
                Some(&index) => index,
                None => {
                    let index = names.len();
                    names.push(name.to_string());
                    name_index.insert(name.to_string(), index);
                    index
                }
            };
            if row.len() <= index {
                row.resize(index + 1, None);
            }
            row[index] = value;
        };
        for child in &record.children {
            let text = xml_node_text(child);
            put(
                &child.name,
                (!text.is_empty()).then_some(text),
                &mut names,
                &mut name_index,
                &mut row,
            );
        }
        for (name, value) in &record.attrs {
            put(
                name,
                (!value.is_empty()).then(|| value.clone()),
                &mut names,
                &mut name_index,
                &mut row,
            );
        }
        if record.children.is_empty() && record.attrs.is_empty() {
            let text = xml_node_text(record);
            put(
                "value",
                (!text.is_empty()).then_some(text),
                &mut names,
                &mut name_index,
                &mut row,
            );
        }
        if row.iter().any(Option::is_some) {
            rows.push(row);
        }
    }
    finish_sheet(names.into_iter().map(Some).collect(), rows)
}

// ---------------------------------------------------------------------------------------------
// SQL (INSERT statements)
// ---------------------------------------------------------------------------------------------

/// One parsed `INSERT`/`REPLACE` statement's data.
struct SqlInsert {
    /// The target table's unquoted bare name (the last part of a qualified name).
    table: String,
    /// The explicit column list, each unquoted; `None` when the statement lists no columns.
    columns: Option<Vec<String>>,
    rows: Vec<Vec<Option<String>>>,
}

/// The distinct tables a SQL file inserts into, in first-appearance order.
fn sql_table_names(path: &Path) -> Result<Vec<String>> {
    let text = read_source_text(path)?;
    let inserts = parse_sql_inserts(&text)?;
    let mut names: Vec<String> = Vec::new();
    for insert in inserts {
        if !names
            .iter()
            .any(|name| name.eq_ignore_ascii_case(&insert.table))
        {
            names.push(insert.table);
        }
    }
    if names.is_empty() {
        return Err(ImportError::Read(
            "no INSERT statements found in the SQL file".to_string(),
        ));
    }
    Ok(names)
}

/// Read one table's rows out of a SQL file's `INSERT` statements.
fn read_sql(path: &Path, table: &str) -> Result<SheetData> {
    let text = read_source_text(path)?;
    let inserts: Vec<SqlInsert> = parse_sql_inserts(&text)?
        .into_iter()
        .filter(|insert| insert.table.eq_ignore_ascii_case(table))
        .collect();
    Ok(sql_inserts_to_sheet(&inserts))
}

/// Build one sheet from a table's INSERT statements: explicit column lists form the header union
/// (in first-appearance order); statements without a column list fall back to positional
/// `column_N` headers.
fn sql_inserts_to_sheet(inserts: &[SqlInsert]) -> SheetData {
    let has_explicit = inserts.iter().any(|insert| insert.columns.is_some());
    let mut header_names: Vec<String> = Vec::new();
    let mut header_index: HashMap<String, usize> = HashMap::new();
    if has_explicit {
        for insert in inserts {
            if let Some(columns) = &insert.columns {
                for column in columns {
                    let key = column.to_ascii_lowercase();
                    if !header_index.contains_key(&key) {
                        header_index.insert(key, header_names.len());
                        header_names.push(column.clone());
                    }
                }
            }
        }
    } else {
        let width = inserts
            .iter()
            .flat_map(|insert| insert.rows.iter())
            .map(Vec::len)
            .max()
            .unwrap_or(0);
        for index in 0..width {
            header_names.push(format!("column_{}", index + 1));
        }
    }
    if header_names.is_empty() {
        return SheetData::default();
    }
    let mut rows: Vec<Vec<Option<String>>> = Vec::new();
    for insert in inserts {
        // Resolve the statement's column list to sheet columns once instead of scanning the
        // header union for every cell of every row.
        let positions: Option<Vec<(usize, usize)>> = insert.columns.as_ref().map(|columns| {
            columns
                .iter()
                .enumerate()
                .filter_map(|(position, column)| {
                    header_index
                        .get(&column.to_ascii_lowercase())
                        .map(|&index| (position, index))
                })
                .collect()
        });
        for values in &insert.rows {
            let mut row = vec![None; header_names.len()];
            match &positions {
                Some(positions) => {
                    for &(position, index) in positions {
                        let Some(value) = values.get(position) else {
                            break;
                        };
                        row[index] = value.clone();
                    }
                }
                None => {
                    for (index, value) in values.iter().enumerate() {
                        if index >= row.len() {
                            break;
                        }
                        row[index] = value.clone();
                    }
                }
            }
            if row.iter().any(Option::is_some) {
                rows.push(row);
            }
        }
    }
    finish_sheet(header_names.into_iter().map(Some).collect(), rows)
}

/// A cursor over a SQL script with helpers for the INSERT subset the importer understands.
struct SqlCursor<'a> {
    text: &'a str,
    pos: usize,
    /// Whether plain single/double-quoted strings use MySQL-style backslash escapes. Standard
    /// SQL (PostgreSQL with standard_conforming_strings, SQLite, SQL Server, Oracle) treats the
    /// backslash as an ordinary character; PostgreSQL `E'...'` strings always escape.
    backslash_escapes: bool,
}

impl<'a> SqlCursor<'a> {
    fn new(text: &'a str, backslash_escapes: bool) -> Self {
        Self {
            text,
            pos: 0,
            backslash_escapes,
        }
    }

    fn rest(&self) -> &'a str {
        self.text.get(self.pos..).unwrap_or("")
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let character = self.peek()?;
        self.pos += character.len_utf8();
        Some(character)
    }

    fn skip_ws(&mut self) {
        loop {
            while self.peek().is_some_and(char::is_whitespace) {
                self.bump();
            }
            if self.rest().starts_with("--") {
                while let Some(character) = self.bump() {
                    if character == '\n' {
                        break;
                    }
                }
            } else if self.rest().starts_with("/*") {
                self.pos += 2;
                if let Some(end) = self.rest().find("*/") {
                    self.pos += end + 2;
                } else {
                    self.pos = self.text.len();
                }
            } else if self.rest().starts_with('#') {
                while let Some(character) = self.bump() {
                    if character == '\n' {
                        break;
                    }
                }
            } else {
                break;
            }
        }
    }

    /// Consume `keyword` when it appears next (case-insensitive, word boundary). Restores the
    /// cursor and returns `false` otherwise.
    fn eat_keyword(&mut self, keyword: &str) -> bool {
        let saved = self.pos;
        self.skip_ws();
        let rest = self.rest();
        let Some(head) = rest.get(..keyword.len()) else {
            self.pos = saved;
            return false;
        };
        if !head.eq_ignore_ascii_case(keyword) {
            self.pos = saved;
            return false;
        }
        let boundary = rest[keyword.len()..]
            .chars()
            .next()
            .is_none_or(|character| !(character.is_alphanumeric() || character == '_'));
        if !boundary {
            self.pos = saved;
            return false;
        }
        self.pos += keyword.len();
        true
    }

    /// Read one identifier: backtick/double-quote/bracket quoted, or a bare word.
    fn read_identifier(&mut self) -> Option<String> {
        self.skip_ws();
        let close = match self.peek()? {
            '`' => Some('`'),
            '"' => Some('"'),
            '[' => Some(']'),
            _ => None,
        };
        if let Some(close) = close {
            self.bump();
            let mut name = String::new();
            loop {
                let character = self.bump()?;
                if character == close {
                    if self.peek() == Some(close) {
                        self.bump();
                        name.push(close);
                    } else {
                        break;
                    }
                } else {
                    name.push(character);
                }
            }
            return Some(name);
        }
        let mut name = String::new();
        while let Some(character) = self.peek() {
            if character.is_alphanumeric() || matches!(character, '_' | '$' | '@' | '#') {
                name.push(character);
                self.bump();
            } else {
                break;
            }
        }
        (!name.is_empty()).then_some(name)
    }

    /// Read a dotted qualified name, returning its parts unquoted (`db..table` keeps an empty
    /// middle part).
    fn read_qualified_name(&mut self) -> Option<Vec<String>> {
        let mut parts = vec![self.read_identifier()?];
        loop {
            let saved = self.pos;
            self.skip_ws();
            if self.peek() != Some('.') {
                self.pos = saved;
                break;
            }
            self.bump();
            self.skip_ws();
            if self.peek() == Some('.') {
                parts.push(String::new());
                continue;
            }
            match self.read_identifier() {
                Some(part) => parts.push(part),
                None => {
                    self.pos = saved;
                    break;
                }
            }
        }
        Some(parts)
    }

    /// Try to read a parenthesised identifier list (an INSERT column list). Restores the cursor
    /// and returns `None` when the parentheses hold something else.
    fn try_read_column_list(&mut self) -> Option<Vec<String>> {
        let saved = self.pos;
        self.skip_ws();
        if self.peek() != Some('(') {
            return None;
        }
        self.bump();
        let mut columns = Vec::new();
        loop {
            self.skip_ws();
            match self.read_identifier() {
                Some(column) => columns.push(column),
                None => {
                    self.pos = saved;
                    return None;
                }
            }
            self.skip_ws();
            match self.peek() {
                Some(',') => {
                    self.bump();
                }
                Some(')') => {
                    self.bump();
                    return Some(columns);
                }
                _ => {
                    self.pos = saved;
                    return None;
                }
            }
        }
    }

    /// Read one `( … )` VALUES tuple. Returns `None` when the tuple is malformed.
    fn read_value_tuple(&mut self) -> Option<Vec<Option<String>>> {
        self.skip_ws();
        if self.peek() != Some('(') {
            return None;
        }
        self.bump();
        let mut values = Vec::new();
        loop {
            let expression = self.read_expression()?;
            values.push(sql_literal(&expression, self.backslash_escapes));
            self.skip_ws();
            match self.peek() {
                Some(',') => {
                    self.bump();
                }
                Some(')') => {
                    self.bump();
                    return Some(values);
                }
                _ => return None,
            }
        }
    }

    /// Read one raw expression up to the next top-level comma or closing parenthesis, keeping
    /// quoted strings and nested parentheses intact.
    fn read_expression(&mut self) -> Option<String> {
        let start = self.pos;
        let mut depth = 0usize;
        while let Some(character) = self.peek() {
            match character {
                '\'' | '"' | '`' => {
                    self.skip_quoted(character)?;
                }
                '[' => {
                    self.skip_quoted(']')?;
                }
                '(' => {
                    depth += 1;
                    self.bump();
                }
                ')' => {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                    self.bump();
                }
                ',' if depth == 0 => break,
                _ => {
                    self.bump();
                }
            }
        }
        Some(
            self.text
                .get(start..self.pos)
                .unwrap_or("")
                .trim()
                .to_string(),
        )
    }

    /// Whether the single quote at `quote_pos` is the start of a PostgreSQL `E'...'` escape
    /// string (the prefix must be a standalone word, not the tail of an identifier).
    fn is_e_string_prefix(&self, quote_pos: usize) -> bool {
        let bytes = self.text.as_bytes();
        if quote_pos == 0 {
            return false;
        }
        if !matches!(bytes[quote_pos - 1], b'e' | b'E') {
            return false;
        }
        quote_pos == 1
            || !(bytes[quote_pos - 2].is_ascii_alphanumeric() || bytes[quote_pos - 2] == b'_')
    }

    /// Consume a quoted region starting at its opening quote (which is already known to be next)
    /// through its closing quote, handling doubled quotes and dialect-appropriate backslash
    /// escapes. Backticks and bracket identifiers never use backslash escapes.
    fn skip_quoted(&mut self, close: char) -> Option<()> {
        let quote_pos = self.pos;
        let open = self.bump()?;
        let _ = open;
        let backslash = matches!(close, '\'' | '"')
            && (self.backslash_escapes || (close == '\'' && self.is_e_string_prefix(quote_pos)));
        loop {
            let character = self.bump()?;
            if character == '\\' && backslash {
                self.bump();
                continue;
            }
            if character == close {
                if self.peek() == Some(close) {
                    self.bump();
                } else {
                    return Some(());
                }
            }
        }
    }

    /// Skip one statement (through its terminating `;` at the top level).
    fn skip_statement(&mut self) {
        while let Some(character) = self.peek() {
            match character {
                ';' => {
                    self.bump();
                    return;
                }
                '\'' | '"' | '`' => {
                    if self.skip_quoted(character).is_none() {
                        return;
                    }
                }
                '[' => {
                    if self.skip_quoted(']').is_none() {
                        return;
                    }
                }
                '-' if self.rest().starts_with("--") => {
                    while let Some(character) = self.bump() {
                        if character == '\n' {
                            break;
                        }
                    }
                }
                '/' if self.rest().starts_with("/*") => {
                    self.pos += 2;
                    if let Some(end) = self.rest().find("*/") {
                        self.pos += end + 2;
                    } else {
                        self.pos = self.text.len();
                    }
                }
                _ => {
                    self.bump();
                }
            }
        }
    }
}

/// Whether a SQL script's plain quoted strings almost certainly use MySQL backslash escapes:
/// backtick-quoted identifiers or MySQL conditional comments (`/*!...*/`) mark a MySQL dump.
fn sql_uses_backslash_escapes(text: &str) -> bool {
    text.contains('`') || text.contains("/*!")
}

/// Parse every `INSERT`/`REPLACE` statement in a SQL script. Scripts with MySQL markers use
/// backslash escapes directly; otherwise the script is parsed as standard SQL and, only if that
/// fails while backslashes are present, retried with MySQL escapes (covers marker-less MySQL
/// dumps without changing standard literals like `'C:\temp'`).
fn parse_sql_inserts(text: &str) -> Result<Vec<SqlInsert>> {
    let backslash = sql_uses_backslash_escapes(text);
    match parse_sql_inserts_with(text, backslash) {
        Ok(inserts) => Ok(inserts),
        Err(error) if !backslash && text.contains('\\') => {
            parse_sql_inserts_with(text, true).or(Err(error))
        }
        Err(error) => Err(error),
    }
}

fn parse_sql_inserts_with(text: &str, backslash_escapes: bool) -> Result<Vec<SqlInsert>> {
    let mut cursor = SqlCursor::new(text, backslash_escapes);
    let mut inserts = Vec::new();
    loop {
        cursor.skip_ws();
        if cursor.peek().is_none() {
            break;
        }
        if cursor.peek() == Some(';') {
            cursor.bump();
            continue;
        }
        let is_insert = cursor.eat_keyword("INSERT") || cursor.eat_keyword("REPLACE");
        if !is_insert {
            cursor.skip_statement();
            continue;
        }
        // Optional modifiers before INTO: IGNORE, LOW_PRIORITY, DELAYED, HIGH_PRIORITY, OR ...
        loop {
            let saved = cursor.pos;
            if cursor.eat_keyword("INTO")
                || cursor.eat_keyword("IGNORE")
                || cursor.eat_keyword("LOW_PRIORITY")
                || cursor.eat_keyword("DELAYED")
                || cursor.eat_keyword("HIGH_PRIORITY")
                || cursor.eat_keyword("OVERWRITE")
            {
                continue;
            }
            if cursor.eat_keyword("OR") {
                // SQLite / MySQL conflict clause: `INSERT OR REPLACE|IGNORE|ABORT|FAIL|ROLLBACK`.
                let _ = cursor.eat_keyword("REPLACE")
                    || cursor.eat_keyword("IGNORE")
                    || cursor.eat_keyword("ABORT")
                    || cursor.eat_keyword("FAIL")
                    || cursor.eat_keyword("ROLLBACK");
                continue;
            }
            cursor.pos = saved;
            break;
        }
        let Some(parts) = cursor.read_qualified_name() else {
            cursor.skip_statement();
            continue;
        };
        let table = parts
            .into_iter()
            .rev()
            .find(|part| !part.is_empty())
            .unwrap_or_default();
        if table.is_empty() {
            cursor.skip_statement();
            continue;
        }
        let columns = cursor.try_read_column_list();
        cursor.skip_ws();
        if !cursor.eat_keyword("VALUES") && !cursor.eat_keyword("VALUE") {
            cursor.skip_statement();
            continue;
        }
        let mut rows = Vec::new();
        loop {
            cursor.skip_ws();
            if cursor.peek() != Some('(') {
                break;
            }
            let Some(values) = cursor.read_value_tuple() else {
                return Err(ImportError::Read(format!(
                    "could not parse VALUES for table `{table}`"
                )));
            };
            rows.push(values);
            cursor.skip_ws();
            if cursor.peek() == Some(',') {
                cursor.bump();
            } else {
                break;
            }
        }
        inserts.push(SqlInsert {
            table,
            columns,
            rows,
        });
    }
    Ok(inserts)
}

/// Turn one SQL literal token into a cell: `NULL`/`DEFAULT` are empty, quoted strings unquote
/// (doubled quotes, plus MySQL backslash escapes when `backslash_plain` or an `E'...'` prefix
/// enables them), and everything else keeps its SQL spelling.
fn sql_literal(token: &str, backslash_plain: bool) -> Option<String> {
    let trimmed = token.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("NULL")
        || trimmed.eq_ignore_ascii_case("DEFAULT")
    {
        return None;
    }
    let (prefix, rest) = match trimmed.chars().next() {
        Some(prefix @ ('E' | 'e' | 'N' | 'n'))
            if trimmed[prefix.len_utf8()..].starts_with('\'') =>
        {
            (Some(prefix), &trimmed[prefix.len_utf8()..])
        }
        _ => (None, trimmed),
    };
    if rest.starts_with('\'') && rest.ends_with('\'') && rest.len() >= 2 {
        let inner = &rest[1..rest.len() - 1];
        let control_escapes = matches!(prefix, Some('E' | 'e'));
        let slash_escapes = control_escapes || backslash_plain;
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars().peekable();
        while let Some(character) = chars.next() {
            if character == '\'' && chars.peek() == Some(&'\'') {
                chars.next();
                out.push('\'');
            } else if character == '\\' && slash_escapes {
                // MySQL-style dumps escape quotes and backslashes; the control-letter escapes
                // stay E-string only so a plain `'C:\temp'` path is not rewritten.
                match chars.peek().copied() {
                    Some(next @ ('\'' | '\\')) => {
                        chars.next();
                        out.push(next);
                    }
                    Some('n') if control_escapes => {
                        chars.next();
                        out.push('\n');
                    }
                    Some('r') if control_escapes => {
                        chars.next();
                        out.push('\r');
                    }
                    Some('t') if control_escapes => {
                        chars.next();
                        out.push('\t');
                    }
                    Some('0') if control_escapes => {
                        chars.next();
                        out.push('\0');
                    }
                    _ => out.push(character),
                }
            } else {
                out.push(character);
            }
        }
        return Some(out);
    }
    // Double-quoted identifiers used as string values in SQL dumps.
    if rest.starts_with('"') && rest.ends_with('"') && rest.len() >= 2 {
        return Some(rest[1..rest.len() - 1].replace("\"\"", "\""));
    }
    Some(trimmed.to_string())
}

/// Turn raw header names and rows into a [`SheetData`] (headers normalised, rows padded/truncated,
/// all-empty rows dropped).
fn finish_sheet(raw_headers: Vec<Option<String>>, mut rows: Vec<Vec<Option<String>>>) -> SheetData {
    if raw_headers.is_empty() {
        return SheetData::default();
    }
    let headers = normalise_headers(raw_headers);
    for row in &mut rows {
        row.resize(headers.len(), None);
        row.truncate(headers.len());
    }
    rows.retain(|row| row.iter().any(Option::is_some));
    SheetData { headers, rows }
}

/// The destination engine whose DDL types [`infer_columns_for`] produces when the Import Wizard
/// creates a table. Inferred types are engine-specific: `longtext`/`datetime`/`tinyint` are MySQL
/// names and are rejected by PostgreSQL, Oracle, SQL Server or Access.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TargetEngine {
    MySql,
    Postgres,
    Sqlite,
    SqlServer,
    Oracle,
    Access,
    /// ODBC or an engine without a dedicated mapping: portable SQL types.
    #[default]
    Generic,
}

impl TargetEngine {
    /// Map a driver id (`mysql`, `postgresql`, `access`, ...) to its inference target.
    pub fn from_driver(driver: &str) -> Self {
        match driver.to_ascii_lowercase().as_str() {
            "mysql" | "mariadb" => TargetEngine::MySql,
            "postgresql" | "postgres" => TargetEngine::Postgres,
            "sqlite" => TargetEngine::Sqlite,
            "sqlserver" | "mssql" => TargetEngine::SqlServer,
            "oracle" => TargetEngine::Oracle,
            "access" => TargetEngine::Access,
            _ => TargetEngine::Generic,
        }
    }
}

/// One source table's header and data rows. Every cell is text; `None` is an empty cell.
#[derive(Debug, Clone, Default)]
pub struct SheetData {
    /// The column names, taken from the first non-empty row. Empty headers are named
    /// `column_N` and duplicates are suffixed so the names are usable as table columns.
    pub headers: Vec<String>,
    /// The data rows, each padded/truncated to `headers.len()`. Fully empty rows are dropped.
    pub rows: Vec<Vec<Option<String>>>,
}

/// The worksheet names of a workbook, in workbook order.
pub fn sheet_names(path: &Path) -> Result<Vec<String>> {
    let workbook =
        open_workbook_auto(path).map_err(|error| ImportError::Open(error.to_string()))?;
    Ok(workbook.sheet_names().to_vec())
}

/// Read one worksheet's header and data rows.
pub fn read_sheet(path: &Path, sheet: &str) -> Result<SheetData> {
    let mut workbook =
        open_workbook_auto(path).map_err(|error| ImportError::Open(error.to_string()))?;
    let range = workbook
        .worksheet_range(sheet)
        .map_err(|error| ImportError::Read(error.to_string()))?;

    let raw = range
        .rows()
        .map(|row| row.iter().map(cell_to_string).collect())
        .collect();
    Ok(build_sheet(raw))
}

/// Read a delimited text file. `delimiter` is `None` to auto-detect the field delimiter, with
/// `comma_first` choosing the preferred candidate on a tie (CSV vs TXT).
fn read_delimited(path: &Path, delimiter: Option<u8>, comma_first: bool) -> Result<SheetData> {
    let bytes = std::fs::read(path).map_err(|error| ImportError::Open(error.to_string()))?;
    let text = decode_text(&bytes);
    Ok(parse_delimited_source(&text, delimiter, comma_first))
}

/// Turn already-decoded delimited text into a sheet, detecting its delimiter when `delimiter` is
/// `None`.
fn parse_delimited_source(text: &str, delimiter: Option<u8>, comma_first: bool) -> SheetData {
    let delimiter = delimiter.unwrap_or_else(|| {
        if comma_first {
            detect_delimiter_with(text, &CSV_DELIMITER_CANDIDATES, b',')
        } else {
            detect_delimiter(text)
        }
    });
    build_sheet(parse_delimited(text, delimiter))
}

/// The candidates tried when a text file's field delimiter is not fixed.
const DELIMITER_CANDIDATES: [u8; 4] = *b"\t,;|";
/// CSV files prefer a comma over the other common delimiters on a tie.
const CSV_DELIMITER_CANDIDATES: [u8; 4] = *b",\t;|";
/// Non-empty lines sampled when detecting the delimiter, keeping detection cheap on large files.
const DELIMITER_SAMPLE_LINES: usize = 50;

/// Guess a text file's field delimiter by trying each candidate and keeping the one that splits
/// the sample into the most consistent number of columns per line. Falls back to a tab, so a
/// single-column file stays one column.
fn detect_delimiter(text: &str) -> u8 {
    detect_delimiter_with(text, &DELIMITER_CANDIDATES, b'\t')
}

/// The shared delimiter detector: tries `candidates` in order (the first wins a tie) and falls
/// back to `fallback` when no candidate splits the sample into multiple columns.
fn detect_delimiter_with(text: &str, candidates: &[u8], fallback: u8) -> u8 {
    let sample: Vec<&str> = text
        .split(['\r', '\n'])
        .filter(|line| !line.trim().is_empty())
        .take(DELIMITER_SAMPLE_LINES)
        .collect();
    if sample.is_empty() {
        return fallback;
    }
    let sample = sample.join("\n");

    let mut best = (fallback, 0usize);
    for &candidate in candidates {
        // Count lines per column count, ignoring single-column lines (no delimiter of this kind).
        let mut counts: Vec<usize> = parse_delimited(&sample, candidate)
            .iter()
            .map(Vec::len)
            .filter(|&columns| columns > 1)
            .collect();
        if counts.is_empty() {
            continue;
        }
        counts.sort_unstable();
        let (mut modal, mut modal_count) = (0usize, 0usize);
        let mut index = 0;
        while index < counts.len() {
            let mut end = index;
            while end < counts.len() && counts[end] == counts[index] {
                end += 1;
            }
            if end - index > modal_count {
                modal_count = end - index;
                modal = counts[index];
            }
            index = end;
        }
        let score = modal_count * modal;
        if score > best.1 {
            best = (candidate, score);
        }
    }
    best.0
}

/// Decode file bytes as UTF-8, falling back to GB18030 so legacy Chinese CSV/TXT files stay
/// readable. A UTF-8 BOM is stripped.
fn decode_text(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        Err(_) => encoding_rs::GB18030.decode(bytes).0.into_owned(),
    }
}

/// Parse delimited text into rows of optional cells. Understands RFC 4180 quoting (`"` quoting,
/// `""` escapes, embedded delimiters/newlines) and treats an empty field as `None` (SQL `NULL`).
fn parse_delimited(text: &str, delimiter: u8) -> Vec<Vec<Option<String>>> {
    let delimiter = delimiter as char;
    let mut rows: Vec<Vec<Option<String>>> = Vec::new();
    let mut row: Vec<Option<String>> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = text.chars().peekable();

    while let Some(character) = chars.next() {
        if in_quotes {
            if character == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(character);
            }
        } else if character == '"' && field.is_empty() {
            in_quotes = true;
        } else if character == delimiter {
            row.push(take_cell(&mut field));
        } else if character == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            row.push(take_cell(&mut field));
            rows.push(std::mem::take(&mut row));
        } else if character == '\n' {
            row.push(take_cell(&mut field));
            rows.push(std::mem::take(&mut row));
        } else {
            field.push(character);
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(take_cell(&mut field));
        rows.push(row);
    }
    rows
}

/// Take the current field as a cell, mapping an empty field to `None`.
fn take_cell(field: &mut String) -> Option<String> {
    if field.is_empty() {
        None
    } else {
        Some(std::mem::take(field))
    }
}

/// The table name a delimited file imports as: its file stem, else `import`.
fn file_stem(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .filter(|stem| !stem.trim().is_empty())
        .unwrap_or_else(|| "import".to_string())
}

/// Turn raw rows into a [`SheetData`]: the first non-empty row is the header, later rows are data,
/// padded/truncated to the header width, with fully empty rows dropped.
fn build_sheet(mut raw: Vec<Vec<Option<String>>>) -> SheetData {
    let mut iter = raw.drain(..);
    let headers = loop {
        match iter.next() {
            Some(row) if row.iter().any(Option::is_some) => break normalise_headers(row),
            Some(_) => continue,
            None => return SheetData::default(),
        }
    };

    let mut rows = Vec::new();
    for mut row in iter {
        row.resize(headers.len(), None);
        row.truncate(headers.len());
        if row.iter().all(Option::is_none) {
            continue;
        }
        rows.push(row);
    }
    SheetData { headers, rows }
}

/// Turn a raw header row into usable column names: blank cells become `column_N` and duplicates
/// get a numeric suffix, so the names can be used verbatim as table columns. Duplicates are
/// compared case-insensitively because MySQL rejects `A` and `a` in one table.
fn normalise_headers(raw: Vec<Option<String>>) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    raw.into_iter()
        .enumerate()
        .map(|(index, value)| {
            let mut name = value
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| format!("column_{}", index + 1));
            if !seen.insert(name.to_lowercase()) {
                let mut suffix = 2;
                loop {
                    let candidate = format!("{name}_{suffix}");
                    if seen.insert(candidate.to_lowercase()) {
                        name = candidate;
                        break;
                    }
                    suffix += 1;
                }
            }
            name
        })
        .collect()
}

/// Render one cell as text. Dates become `YYYY-MM-DD` (date-only) or `YYYY-MM-DD HH:MM:SS`;
/// booleans become `1`/`0` so they read as numbers into any destination column.
fn cell_to_string(cell: &Data) -> Option<String> {
    match cell {
        Data::Empty => None,
        Data::String(value) => {
            if value.is_empty() {
                None
            } else {
                Some(value.clone())
            }
        }
        Data::Int(value) => Some(value.to_string()),
        Data::Float(value) => Some(format_float(*value)),
        Data::Bool(value) => Some(if *value { "1" } else { "0" }.to_string()),
        Data::DateTime(value) => Some(excel_datetime_to_string(value)),
        Data::DateTimeIso(value) => Some(value.clone()),
        Data::DurationIso(value) => Some(value.clone()),
        Data::Error(_) => None,
    }
}

/// Format a float without a trailing `.0` for whole numbers.
fn format_float(value: f64) -> String {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        value.to_string()
    }
}

/// Format an Excel date/time cell. Time-only cells (`[hh]:mm:ss`) render as `HH:MM:SS`.
fn excel_datetime_to_string(value: &calamine::ExcelDateTime) -> String {
    if value.is_duration() {
        let seconds = (value.as_f64() * 86_400.0).round() as i64;
        let seconds = seconds.rem_euclid(86_400);
        return format!(
            "{:02}:{:02}:{:02}",
            seconds / 3600,
            (seconds % 3600) / 60,
            seconds % 60
        );
    }
    let (year, month, day, hour, minute, second, _milli) = value.to_ymd_hms_milli();
    if hour == 0 && minute == 0 && second == 0 {
        format!("{year:04}-{month:02}-{day:02}")
    } else {
        format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
    }
}

/// Rows sampled per column when inferring a destination type, so a large sheet does not scan
/// every value on the mapping page.
const INFER_SAMPLE_ROWS: usize = 200;

/// The coarse type inferred for one source column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColumnKind {
    Integer,
    Decimal,
    Date,
    DateTime,
    Bool,
    Text,
}

/// Infer a destination [`ColumnDef`] per source column from a worksheet's data, for a table the
/// wizard creates, using MySQL's type names (see [`infer_columns_for`] to choose the engine).
/// Every column is nullable; the caller marks a primary key if it wants one.
pub fn infer_columns(headers: &[String], rows: &[Vec<Option<String>>]) -> Vec<ColumnDef> {
    infer_columns_for(headers, rows, TargetEngine::MySql)
}

/// Infer a destination [`ColumnDef`] per source column using types the target engine accepts.
/// Every column is nullable; the caller marks a primary key if it wants one.
pub fn infer_columns_for(
    headers: &[String],
    rows: &[Vec<Option<String>>],
    engine: TargetEngine,
) -> Vec<ColumnDef> {
    headers
        .iter()
        .enumerate()
        .map(|(index, name)| {
            let values = rows
                .iter()
                .take(INFER_SAMPLE_ROWS)
                .filter_map(|row| row.get(index))
                .filter_map(|cell| cell.as_deref());
            let (kind, max_length) = infer_kind(values);
            let (data_type, length, decimals) = inferred_type(kind, max_length, engine);
            ColumnDef {
                name: name.clone(),
                data_type,
                length,
                decimals,
                nullable: true,
                ..Default::default()
            }
        })
        .collect()
}

/// The `(data_type, length, decimals)` an inferred [`ColumnKind`] becomes on `engine`.
fn inferred_type(
    kind: ColumnKind,
    max_length: usize,
    engine: TargetEngine,
) -> (String, String, String) {
    let constant = |data_type: &str, length: &str, decimals: &str| {
        (
            data_type.to_string(),
            length.to_string(),
            decimals.to_string(),
        )
    };
    match kind {
        ColumnKind::Integer => match engine {
            TargetEngine::Sqlite => constant("INTEGER", "", ""),
            TargetEngine::Oracle => constant("NUMBER", "19", ""),
            TargetEngine::Access => constant("LONG", "", ""),
            _ => constant("bigint", "", ""),
        },
        ColumnKind::Decimal => match engine {
            TargetEngine::Postgres | TargetEngine::Sqlite => constant("numeric", "20", "6"),
            TargetEngine::Oracle => constant("NUMBER", "20", "6"),
            TargetEngine::Access => constant("DOUBLE", "", ""),
            _ => constant("decimal", "20", "6"),
        },
        ColumnKind::Date => match engine {
            TargetEngine::Sqlite => constant("TEXT", "", ""),
            TargetEngine::Access => constant("DATETIME", "", ""),
            TargetEngine::Oracle => constant("DATE", "", ""),
            _ => constant("date", "", ""),
        },
        ColumnKind::DateTime => match engine {
            TargetEngine::Postgres | TargetEngine::Generic => constant("timestamp", "", ""),
            TargetEngine::SqlServer => constant("datetime2", "", ""),
            TargetEngine::Oracle => constant("TIMESTAMP", "", ""),
            TargetEngine::Access => constant("DATETIME", "", ""),
            TargetEngine::Sqlite => constant("TEXT", "", ""),
            TargetEngine::MySql => constant("datetime", "", ""),
        },
        ColumnKind::Bool => match engine {
            TargetEngine::Postgres | TargetEngine::Generic => constant("boolean", "", ""),
            TargetEngine::SqlServer => constant("bit", "", ""),
            TargetEngine::Oracle => constant("NUMBER", "1", ""),
            TargetEngine::Access => constant("BIT", "", ""),
            TargetEngine::Sqlite => constant("INTEGER", "", ""),
            TargetEngine::MySql => constant("tinyint", "1", ""),
        },
        ColumnKind::Text => match engine {
            TargetEngine::Postgres | TargetEngine::Generic => {
                if max_length <= 255 {
                    constant("varchar", "255", "")
                } else {
                    constant("text", "", "")
                }
            }
            TargetEngine::SqlServer => {
                if max_length <= 255 {
                    constant("nvarchar", "255", "")
                } else {
                    constant("nvarchar", "max", "")
                }
            }
            TargetEngine::Oracle => {
                // VARCHAR2 sizes are bytes by default; budget 4 bytes per character and cap at
                // Oracle's 4000-byte SQL VARCHAR2 limit, falling back to CLOB beyond that.
                let bytes = max_length.saturating_mul(4).max(255);
                if bytes <= 4000 {
                    ("VARCHAR2".to_string(), bytes.to_string(), String::new())
                } else {
                    constant("CLOB", "", "")
                }
            }
            TargetEngine::Sqlite => constant("TEXT", "", ""),
            TargetEngine::Access => {
                if max_length <= 255 {
                    constant("TEXT", "255", "")
                } else {
                    constant("MEMO", "", "")
                }
            }
            TargetEngine::MySql => {
                if max_length <= 255 {
                    constant("varchar", "255", "")
                } else {
                    constant("longtext", "", "")
                }
            }
        },
    }
}

/// Classify a set of sample values: all integers, all decimals, all dates/datetimes, all
/// booleans, or text. An empty sample is text. Also returns the longest value so text columns can
/// choose between `varchar` and `longtext`.
fn infer_kind<'a>(values: impl Iterator<Item = &'a str>) -> (ColumnKind, usize) {
    let mut any = false;
    let mut integer = true;
    let mut decimal = true;
    let mut boolean = true;
    let mut date_like = true;
    let mut has_datetime = false;
    let mut max_length = 0usize;

    for value in values {
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        any = true;
        max_length = max_length.max(value.chars().count());
        if integer && !is_integer(value) {
            integer = false;
        }
        if decimal && !is_decimal(value) {
            decimal = false;
        }
        if boolean && !is_bool(value) {
            boolean = false;
        }
        match datetime_kind(value) {
            Some(false) => has_datetime = true,
            Some(true) => {}
            None => date_like = false,
        }
    }

    if !any {
        return (ColumnKind::Text, max_length);
    }
    let kind = if integer {
        ColumnKind::Integer
    } else if decimal {
        ColumnKind::Decimal
    } else if date_like {
        // A column mixing date-only and date-time cells becomes a datetime column.
        if has_datetime {
            ColumnKind::DateTime
        } else {
            ColumnKind::Date
        }
    } else if boolean {
        ColumnKind::Bool
    } else {
        ColumnKind::Text
    };
    (kind, max_length)
}

/// Whether `value` is an integer that can be stored losslessly. Values with a leading zero
/// (`007`, postal codes) stay text so the digits survive.
fn is_integer(value: &str) -> bool {
    let digits = value.strip_prefix('-').unwrap_or(value);
    if digits.is_empty() || digits.len() > 19 {
        return false;
    }
    if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    if digits.len() > 1 && digits.starts_with('0') {
        return false;
    }
    value.parse::<i64>().is_ok()
}

/// Whether `value` parses as a decimal number. A leading `+` or a leading-zero integer is
/// treated as text (phone numbers, codes) rather than a number.
fn is_decimal(value: &str) -> bool {
    if value.starts_with('+') {
        return false;
    }
    let digits = value.strip_prefix('-').unwrap_or(value);
    let digit_only = digits.bytes().all(|byte| byte.is_ascii_digit());
    if digit_only && digits.len() > 1 && digits.starts_with('0') {
        return false;
    }
    value.parse::<f64>().is_ok_and(f64::is_finite)
}

/// Whether `value` is a boolean literal.
fn is_bool(value: &str) -> bool {
    matches!(
        value.to_ascii_lowercase().as_str(),
        "true" | "false" | "yes" | "no"
    )
}

/// Classify a date-like value: `Some(true)` for date only, `Some(false)` for date+time, `None`
/// when it is not a date. Accepts `YYYY-MM-DD[ HH:MM[:SS]]` and `YYYY/MM/DD` with `:`/`-` times.
fn datetime_kind(value: &str) -> Option<bool> {
    let (date, time) = match value.split_once(['T', ' ']) {
        Some((date, time)) => (date, Some(time)),
        None => (value, None),
    };
    if !is_date(date) {
        return None;
    }
    match time {
        Some(time) if is_time(time) => Some(false),
        Some(_) => None,
        None => Some(true),
    }
}

/// Whether `value` is `YYYY-MM-DD`, `YYYY/MM/DD`, or a day-first `D/M/YYYY` / `D-M-YYYY` with a
/// real calendar date. Day-first matches the wizard's date normalization, so inference and
/// insertion agree on `26/6/2025`.
fn is_date(value: &str) -> bool {
    if value.starts_with(['-', '+', '/']) {
        return false;
    }
    let separator = if value.contains('/') {
        "/"
    } else if value.contains('-') {
        "-"
    } else {
        return false;
    };
    let parts: Vec<&str> = value.split(separator).collect();
    if parts.len() != 3 {
        return false;
    }
    let (year, month, day) = if parts[0].len() == 4 {
        (parts[0], parts[1], parts[2])
    } else if parts[2].len() == 4
        && (1..=2).contains(&parts[0].len())
        && (1..=2).contains(&parts[1].len())
    {
        (parts[2], parts[1], parts[0])
    } else {
        return false;
    };
    if month.is_empty() || day.is_empty() {
        return false;
    }
    let all_digits =
        |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    if !all_digits(year) || !all_digits(month) || !all_digits(day) {
        return false;
    }
    let (Ok(year), Ok(month), Ok(day)) = (
        year.parse::<i32>(),
        month.parse::<u32>(),
        day.parse::<u32>(),
    ) else {
        return false;
    };
    chrono::NaiveDate::from_ymd_opt(year, month, day).is_some()
}

/// Whether `value` is `HH:MM` or `HH:MM:SS`, optionally with trailing fractional seconds and a
/// `Z` suffix.
fn is_time(value: &str) -> bool {
    let value = value.trim_end_matches('Z');
    let parts: Vec<&str> = value.split(':').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return false;
    }
    parts.iter().all(|part| {
        let (whole, fraction) = part.split_once('.').unwrap_or((part, ""));
        !whole.is_empty()
            && whole.bytes().all(|byte| byte.is_ascii_digit())
            && (fraction.is_empty() || fraction.bytes().all(|byte| byte.is_ascii_digit()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_and_duplicate_headers_are_made_unique() {
        let headers = normalise_headers(vec![
            None,
            Some("  a  ".to_string()),
            Some("a".to_string()),
            Some(String::new()),
        ]);
        assert_eq!(headers, vec!["column_1", "a", "a_2", "column_4"]);
    }

    #[test]
    fn infers_numeric_date_and_text_columns() {
        let headers: Vec<String> = ["id", "price", "when", "code"]
            .iter()
            .map(|name| name.to_string())
            .collect();
        let cell = |value: &str| Some(value.to_string());
        let rows = vec![
            vec![cell("1"), cell("1.5"), cell("2024-01-02"), cell("007")],
            vec![cell("2"), cell("2.25"), cell("2024-03-04"), cell("x")],
        ];
        let columns = infer_columns(&headers, &rows);
        assert_eq!(columns[0].data_type, "bigint");
        assert_eq!(columns[1].data_type, "decimal");
        assert_eq!(columns[2].data_type, "date");
        // A leading-zero code stays text even though the other values are mixed.
        assert_eq!(columns[3].data_type, "varchar");
        assert!(columns.iter().all(|column| column.nullable));
    }

    #[test]
    fn an_empty_column_is_text() {
        let columns = infer_columns(&["note".to_string()], &[vec![None], vec![None]]);
        assert_eq!(columns[0].data_type, "varchar");
    }

    #[test]
    fn datetime_and_boolean_are_detected() {
        let headers: Vec<String> = ["at", "flag"].iter().map(|name| name.to_string()).collect();
        let rows = vec![
            vec![
                Some("2024-01-02 03:04:05".to_string()),
                Some("true".to_string()),
            ],
            vec![
                Some("2024-01-03 04:05:06".to_string()),
                Some("false".to_string()),
            ],
        ];
        let columns = infer_columns(&headers, &rows);
        assert_eq!(columns[0].data_type, "datetime");
        assert_eq!(columns[1].data_type, "tinyint");
        assert_eq!(columns[1].length, "1");
    }

    #[test]
    fn csv_parses_quotes_escapes_and_empty_cells() {
        let rows = parse_delimited(
            "id,name,note\r\n1,\"a,b\",\r\n2,\"say \"\"hi\"\"\",x\n",
            b',',
        );
        assert_eq!(
            rows,
            vec![
                vec![
                    Some("id".to_string()),
                    Some("name".to_string()),
                    Some("note".to_string())
                ],
                vec![Some("1".to_string()), Some("a,b".to_string()), None],
                vec![
                    Some("2".to_string()),
                    Some("say \"hi\"".to_string()),
                    Some("x".to_string())
                ],
            ]
        );
    }

    #[test]
    fn tab_delimited_keeps_commas_inside_fields() {
        let rows = parse_delimited("id\tname\n1\ta,b\n", b'\t');
        assert_eq!(
            rows,
            vec![
                vec![Some("id".to_string()), Some("name".to_string())],
                vec![Some("1".to_string()), Some("a,b".to_string())],
            ]
        );
    }

    #[test]
    fn delimited_sheet_uses_first_row_as_header() {
        let sheet = build_sheet(parse_delimited("\nid,name\n1,a\n\n2,b\n", b','));
        assert_eq!(sheet.headers, vec!["id", "name"]);
        assert_eq!(sheet.rows.len(), 2);
        assert_eq!(sheet.rows[0][0], Some("1".to_string()));
    }

    #[test]
    fn file_stem_is_the_table_name() {
        assert_eq!(file_stem(Path::new("/tmp/Report.csv")), "Report");
        assert_eq!(file_stem(Path::new("")), "import");
    }

    #[test]
    fn detects_common_field_delimiters() {
        assert_eq!(detect_delimiter("a\tb\tc\n1\t2\t3\n"), b'\t');
        assert_eq!(detect_delimiter("a,b,c\n1,2,3\n"), b',');
        assert_eq!(detect_delimiter("a;b;c\n1;2;3\n"), b';');
        assert_eq!(detect_delimiter("a|b|c\n1|2|3\n"), b'|');
    }

    #[test]
    fn detection_ignores_delimiters_inside_quotes() {
        // Commas inside tab-separated fields must not make comma win.
        assert_eq!(detect_delimiter("\"a,b\"\tc\n\"d,e\"\tf\n"), b'\t');
        // Tabs inside comma-separated fields must not make tab win.
        assert_eq!(detect_delimiter("\"a\tb\",c\n\"d\te\",f\n"), b',');
    }

    #[test]
    fn single_column_text_defaults_to_tab() {
        assert_eq!(detect_delimiter("name\nalice\nbob\n"), b'\t');
    }

    #[test]
    fn every_line_ending_style_is_understood() {
        for text in ["a,b\n1,2\n", "a,b\r\n1,2\r\n", "a,b\r1,2\r"] {
            let sheet = build_sheet(parse_delimited(text, b','));
            assert_eq!(sheet.headers, vec!["a", "b"], "for {text:?}");
            assert_eq!(sheet.rows, vec![vec![Some("1".into()), Some("2".into())]]);
        }
    }

    #[test]
    fn headers_that_differ_only_by_case_are_made_unique() {
        let headers = normalise_headers(vec![
            Some("Name".to_string()),
            Some("name".to_string()),
            Some("NAME".to_string()),
        ]);
        assert_eq!(headers, vec!["Name", "name_2", "NAME_3"]);
    }

    #[test]
    fn mixed_date_and_datetime_values_infer_datetime() {
        let headers = vec!["created".to_string()];
        let rows = vec![
            vec![Some("2025-06-26 14:02:23".to_string())],
            vec![Some("2025-06-27".to_string())],
        ];
        assert_eq!(
            infer_columns(&headers, &rows)[0].data_type,
            "datetime",
            "a date-only value next to a date-time value must stay a datetime column"
        );
        let only_dates = vec![vec![Some("2025-06-27".to_string())]];
        assert_eq!(infer_columns(&headers, &only_dates)[0].data_type, "date");
    }

    #[test]
    fn day_first_dates_are_recognized_for_inference() {
        let headers = vec!["when".to_string()];
        let rows = vec![
            vec![Some("26/6/2025 14:02:23".to_string())],
            vec![Some("27/6/2025".to_string())],
        ];
        assert_eq!(infer_columns(&headers, &rows)[0].data_type, "datetime");
        let dates = vec![
            vec![Some("26/6/2025".to_string())],
            vec![Some("27-06-2025".to_string())],
        ];
        assert_eq!(infer_columns(&headers, &dates)[0].data_type, "date");
    }

    #[test]
    fn csv_prefers_comma_and_detects_semicolon_and_tab() {
        let comma = parse_delimited_source("a,b\n1,2\n", None, true);
        assert_eq!(comma.headers, vec!["a", "b"]);
        let semicolon = parse_delimited_source("a;b;c\n1;2;3\n", None, true);
        assert_eq!(semicolon.headers, vec!["a", "b", "c"]);
        assert_eq!(
            semicolon.rows,
            vec![vec![
                Some("1".to_string()),
                Some("2".to_string()),
                Some("3".to_string())
            ]]
        );
        let tab = parse_delimited_source("a\tb\n1\t2\n", None, false);
        assert_eq!(tab.headers, vec!["a", "b"]);
        // A comma separator inside quoted fields does not turn a tab file into a comma file.
        let quoted = parse_delimited_source("\"a,b\"\tc\n\"d,e\"\tf\n", None, true);
        assert_eq!(quoted.headers, vec!["a,b", "c"]);
    }

    #[test]
    fn decodes_utf16_with_a_bom() {
        let text = "id,name\r\n1,张三\r\n";
        let mut le = vec![0xFF, 0xFE];
        let mut be = vec![0xFE, 0xFF];
        for unit in text.encode_utf16() {
            le.extend_from_slice(&unit.to_le_bytes());
            be.extend_from_slice(&unit.to_be_bytes());
        }
        assert_eq!(decode_text(&le), text);
        assert_eq!(decode_text(&be), text);
    }

    #[test]
    fn missing_delimited_file_fails_when_listing_tables() {
        let path = std::env::temp_dir().join("__dbear_missing_import_file__.csv");
        assert!(SourceKind::Csv.tables(&path).is_err());
        assert!(SourceKind::Text.tables(&path).is_err());
    }

    #[test]
    fn inferred_types_follow_the_destination_engine() {
        let headers: Vec<String> = ["id", "price", "active", "created", "name", "note"]
            .iter()
            .map(|name| name.to_string())
            .collect();
        let long = "x".repeat(300);
        let rows = vec![vec![
            Some("1".to_string()),
            Some("1.5".to_string()),
            Some("true".to_string()),
            Some("2025-06-26 14:02:23".to_string()),
            Some("apple".to_string()),
            Some(long),
        ]];
        let type_of = |engine| {
            infer_columns_for(&headers, &rows, engine)
                .into_iter()
                .map(|column| {
                    let mut rendered = column.data_type.clone();
                    if !column.length.is_empty() {
                        rendered.push('(');
                        rendered.push_str(&column.length);
                        if !column.decimals.is_empty() {
                            rendered.push(',');
                            rendered.push_str(&column.decimals);
                        }
                        rendered.push(')');
                    }
                    rendered
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            type_of(TargetEngine::MySql),
            vec![
                "bigint",
                "decimal(20,6)",
                "tinyint(1)",
                "datetime",
                "varchar(255)",
                "longtext"
            ]
        );
        assert_eq!(
            type_of(TargetEngine::Postgres),
            vec![
                "bigint",
                "numeric(20,6)",
                "boolean",
                "timestamp",
                "varchar(255)",
                "text"
            ]
        );
        assert_eq!(
            type_of(TargetEngine::SqlServer),
            vec![
                "bigint",
                "decimal(20,6)",
                "bit",
                "datetime2",
                "nvarchar(255)",
                "nvarchar(max)"
            ]
        );
        assert_eq!(
            type_of(TargetEngine::Oracle),
            vec![
                "NUMBER(19)",
                "NUMBER(20,6)",
                "NUMBER(1)",
                "TIMESTAMP",
                "VARCHAR2(255)",
                "VARCHAR2(1200)"
            ]
        );
        assert_eq!(
            type_of(TargetEngine::Sqlite),
            vec![
                "INTEGER",
                "numeric(20,6)",
                "INTEGER",
                "TEXT",
                "TEXT",
                "TEXT"
            ]
        );
        assert_eq!(
            type_of(TargetEngine::Access),
            vec!["LONG", "DOUBLE", "BIT", "DATETIME", "TEXT(255)", "MEMO"]
        );
        assert_eq!(
            TargetEngine::from_driver("postgresql"),
            TargetEngine::Postgres
        );
        assert_eq!(TargetEngine::from_driver("access"), TargetEngine::Access);
        assert_eq!(TargetEngine::from_driver("odbc"), TargetEngine::Generic);
    }

    #[test]
    fn json_array_and_object_documents_become_sheets() {
        let array = serde_json::from_str(
            r#"[{"id":1,"name":"a","meta":{"x":true},"tags":[1,2],"note":null},
                {"id":2,"name":"b","extra":"x"}]"#,
        )
        .unwrap();
        let sheet = json_to_sheet(&array);
        assert_eq!(
            sheet.headers,
            vec!["id", "name", "meta", "tags", "note", "extra"]
        );
        assert_eq!(sheet.rows.len(), 2);
        assert_eq!(sheet.rows[0][0], Some("1".to_string()));
        assert_eq!(sheet.rows[0][2], Some("{\"x\":true}".to_string()));
        assert_eq!(sheet.rows[0][3], Some("[1,2]".to_string()));
        assert_eq!(sheet.rows[0][4], None);
        assert_eq!(sheet.rows[1][5], Some("x".to_string()));

        let object = serde_json::from_str(r#"{"rows":[{"id":1},{"id":2}]}"#).unwrap();
        let sheet = json_to_sheet(&object);
        assert_eq!(sheet.headers, vec!["id"]);
        assert_eq!(sheet.rows.len(), 2);

        let single = serde_json::from_str(r#"{"id":1,"name":"one"}"#).unwrap();
        let sheet = json_to_sheet(&single);
        assert_eq!(sheet.headers, vec!["id", "name"]);
        assert_eq!(sheet.rows, vec![vec![Some("1".into()), Some("one".into())]]);

        // NDJSON falls back to one value per line.
        let ndjson = parse_json_document("{\"id\":1}\n{\"id\":2}\n").unwrap();
        assert_eq!(json_to_sheet(&ndjson).rows.len(), 2);
    }

    #[test]
    fn xml_repeated_records_and_attributes_become_sheets() {
        let roots = parse_xml_tree(
            "<rows><row id=\"1\"><name>Alice</name><city>A &amp; B</city></row>\
             <row id=\"2\"><name>Bob</name><city>Rome</city></row></rows>",
        )
        .unwrap();
        let sheet = xml_to_sheet(&roots);
        assert_eq!(sheet.headers, vec!["name", "city", "id"]);
        assert_eq!(sheet.rows.len(), 2);
        assert_eq!(
            sheet.rows[0],
            vec![
                Some("Alice".to_string()),
                Some("A & B".to_string()),
                Some("1".to_string())
            ]
        );

        // A root with distinct child fields is one row.
        let roots = parse_xml_tree("<row><id>7</id><note>hi</note></row>").unwrap();
        let sheet = xml_to_sheet(&roots);
        assert_eq!(sheet.headers, vec!["id", "note"]);
        assert_eq!(sheet.rows, vec![vec![Some("7".into()), Some("hi".into())]]);
    }

    #[test]
    fn sql_insert_statements_parse_tables_columns_and_values() {
        let script = "-- comment\n\
            INSERT INTO `public`.`users` (`id`, `name`, `note`) VALUES (1, 'O''Brien', NULL), (2, 'a,b', 'x');\n\
            insert into orders (id, total) values (10, 3.5);\n\
            INSERT INTO users VALUES (3, 'c', 'E:\\\\tmp');\n";
        let inserts = parse_sql_inserts(script).unwrap();
        assert_eq!(inserts.len(), 3);
        assert_eq!(inserts[0].table, "users");
        assert_eq!(
            inserts[0].columns.as_deref(),
            Some(["id".to_string(), "name".to_string(), "note".to_string()].as_slice())
        );
        assert_eq!(
            inserts[0].rows[0],
            vec![Some("1".to_string()), Some("O'Brien".to_string()), None]
        );
        assert_eq!(inserts[0].rows[1][1], Some("a,b".to_string()));
        assert_eq!(inserts[1].table, "orders");
        assert_eq!(inserts[2].columns, None);

        let users = sql_inserts_to_sheet(
            &parse_sql_inserts(script)
                .unwrap()
                .into_iter()
                .filter(|insert| insert.table == "users")
                .collect::<Vec<_>>(),
        );
        assert_eq!(users.headers, vec!["id", "name", "note"]);
        assert_eq!(users.rows.len(), 3);
        assert_eq!(users.rows[2][2], Some("E:\\tmp".to_string()));

        let orders = sql_inserts_to_sheet(
            &parse_sql_inserts(script)
                .unwrap()
                .into_iter()
                .filter(|insert| insert.table == "orders")
                .collect::<Vec<_>>(),
        );
        assert_eq!(orders.headers, vec!["id", "total"]);
        assert_eq!(
            orders.rows,
            vec![vec![Some("10".into()), Some("3.5".into())]]
        );
    }

    #[test]
    fn sql_literals_unquote_and_keep_other_tokens() {
        assert_eq!(sql_literal("NULL", false), None);
        assert_eq!(sql_literal("DEFAULT", false), None);
        assert_eq!(sql_literal("'it''s'", false), Some("it's".to_string()));
        assert_eq!(sql_literal("E'a\\nb'", false), Some("a\nb".to_string()));
        assert_eq!(sql_literal("N'wide'", false), Some("wide".to_string()));
        assert_eq!(sql_literal("42", false), Some("42".to_string()));
        assert_eq!(sql_literal("TRUE", false), Some("TRUE".to_string()));
        assert_eq!(sql_literal("'a\\'b'", true), Some("a'b".to_string()));
        // Standard SQL leaves backslashes alone; MySQL mode unescapes quotes and backslashes.
        assert_eq!(
            sql_literal("'C:\\temp'", false),
            Some("C:\\temp".to_string())
        );
        assert_eq!(sql_literal("'a\\\\b'", false), Some("a\\\\b".to_string()));
        assert_eq!(sql_literal("'a\\\\b'", true), Some("a\\b".to_string()));
    }

    #[test]
    fn sql_backslash_escapes_follow_the_source_dialect() {
        // Standard SQL keeps a Windows path's backslash literal.
        let standard = "INSERT INTO t (path, note) VALUES ('C:\\temp', 'O''Brien');";
        let sheet = sql_inserts_to_sheet(&parse_sql_inserts(standard).unwrap());
        assert_eq!(sheet.rows[0][0], Some("C:\\temp".to_string()));
        assert_eq!(sheet.rows[0][1], Some("O'Brien".to_string()));

        // Backtick identifiers mark a MySQL dump, where backslashes escape.
        let mysql = "INSERT INTO `t` (`note`) VALUES ('a\\'b'), ('x\\\\y');";
        let sheet = sql_inserts_to_sheet(&parse_sql_inserts(mysql).unwrap());
        assert_eq!(sheet.rows[0][0], Some("a'b".to_string()));
        assert_eq!(sheet.rows[1][0], Some("x\\y".to_string()));

        // A marker-less MySQL script parses on the fallback retry after standard parsing fails.
        let implicit_mysql = "INSERT INTO t (note) VALUES ('a\\'b');";
        let sheet = sql_inserts_to_sheet(&parse_sql_inserts(implicit_mysql).unwrap());
        assert_eq!(sheet.rows[0][0], Some("a'b".to_string()));

        // PostgreSQL E-strings escape even in a standard script.
        let e_string = "INSERT INTO t (note) VALUES (E'a\\nb');";
        let sheet = sql_inserts_to_sheet(&parse_sql_inserts(e_string).unwrap());
        assert_eq!(sheet.rows[0][0], Some("a\nb".to_string()));
    }

    #[test]
    fn sql_inserts_without_column_lists_use_the_tuple_width() {
        let script = "INSERT INTO t VALUES (1, 'a', 'b'), (2, NULL, 'c');";
        let inserts = parse_sql_inserts(script).unwrap();
        let sheet = sql_inserts_to_sheet(&inserts);
        assert_eq!(sheet.headers, vec!["column_1", "column_2", "column_3"]);
        assert_eq!(sheet.rows.len(), 2);
        assert_eq!(sheet.rows[0][2], Some("b".to_string()));
        assert_eq!(sheet.rows[1][1], None);
    }

    #[test]
    fn sql_inserts_accept_or_conflict_modifiers() {
        let script = "INSERT OR REPLACE INTO t (id, name) VALUES (1, 'x');\n\
                      INSERT OR IGNORE INTO t (id, name) VALUES (2, 'y');";
        let inserts = parse_sql_inserts(script).unwrap();
        assert_eq!(inserts.len(), 2);
        assert_eq!(inserts[0].table, "t");
        assert_eq!(inserts[1].table, "t");
        let sheet = sql_inserts_to_sheet(&inserts);
        assert_eq!(sheet.headers, vec!["id", "name"]);
        assert_eq!(sheet.rows.len(), 2);
    }
}
