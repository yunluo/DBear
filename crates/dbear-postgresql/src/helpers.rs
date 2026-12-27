//! PostgreSQL dialect helpers: identifier/literal quoting, qualified-name handling, script
//! splitting, filter translation and value decoding. Kept free of any app dependency so it can be
//! unit tested without a server.

use dbear_core::{
    CellValue, ColumnInfo, FilterCondition, FilterConjunction, FilterNode, FilterOperator,
    PageRequest,
};
use sqlx::{Row, ValueRef};

/// Quote an identifier with double quotes, escaping an embedded `"` as `""`.
pub(crate) fn quote_identifier(identifier: &str) -> String {
    let mut out = String::with_capacity(identifier.len() + 2);
    out.push('"');
    for character in identifier.chars() {
        if character == '"' {
            out.push('"');
        }
        out.push(character);
    }
    out.push('"');
    out
}

/// Quote a string as a standard `'...'` literal, escaping an embedded `'` as `''`. A backslash is
/// literal under PostgreSQL's default `standard_conforming_strings = on`.
pub(crate) fn quote_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// A fully qualified `"schema"."object"` name.
pub(crate) fn qualify(schema: &str, name: &str) -> String {
    format!("{}.{}", quote_identifier(schema), quote_identifier(name))
}

/// Escape a value for a `LIKE` pattern: `\`, `%` and `_` become literals. The generated SQL
/// appends `ESCAPE '\'` (see [`like_escape`]'s call sites).
fn like_escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// The positional placeholder for the `index`-th bound parameter (1-based).
pub(crate) fn placeholder(index: usize) -> String {
    format!("${index}")
}

/// Split an optional `schema.object` name at the first dot. A name without a usable prefix (or
/// with an empty part) is returned whole with `None`.
pub(crate) fn split_qualified(name: &str) -> Option<(&str, &str)> {
    match name.split_once('.') {
        Some((schema, object)) if !schema.is_empty() && !object.is_empty() => {
            Some((schema, object))
        }
        _ => None,
    }
}

/// The first keyword of a statement, skipping leading whitespace and comments.
pub(crate) fn leading_keyword(sql: &str) -> String {
    let mut rest = sql;
    loop {
        rest = rest.trim_start();
        if let Some(stripped) = rest.strip_prefix("--") {
            rest = stripped
                .split_once('\n')
                .map(|(_, after)| after)
                .unwrap_or("");
        } else if let Some(stripped) = rest.strip_prefix("/*") {
            rest = stripped
                .split_once("*/")
                .map(|(_, after)| after)
                .unwrap_or("");
        } else {
            break;
        }
    }
    rest.chars()
        .take_while(|character| character.is_ascii_alphanumeric() || *character == '_')
        .collect::<String>()
        .to_ascii_uppercase()
}

/// Whether a statement is expected to produce a result set. PostgreSQL cannot tell the client
/// before executing on the text protocol, so the leading keyword decides.
pub(crate) fn returns_result_set(sql: &str) -> bool {
    let keyword = leading_keyword(sql);
    if matches!(
        keyword.as_str(),
        "SELECT"
            | "WITH"
            | "VALUES"
            | "TABLE"
            | "SHOW"
            | "EXPLAIN"
            | "DESCRIBE"
            | "FETCH"
            | "CALL"
            | "EXECUTE"
    ) {
        return true;
    }
    matches!(keyword.as_str(), "INSERT" | "UPDATE" | "DELETE" | "MERGE")
        && sql.to_ascii_uppercase().contains("RETURNING")
}

/// Split a SQL script into top-level statements on semicolons, respecting string literals,
/// quoted identifiers, dollar-quoted strings (`$$...$$`, `$tag$...$tag$`), comments, escape
/// strings (`E'...'`, where a backslash escapes the next character) and SQL-standard function
/// bodies (`BEGIN ATOMIC ... END`, whose statements are separated by semicolons that do not end
/// the function).
///
/// `BEGIN; INSERT ...; COMMIT;` is split into three statements: a bare `BEGIN` opens a
/// transaction, not a PL/pgSQL block (those live inside dollar quotes and are covered by the
/// dollar-quote rule). A `BEGIN ATOMIC` body, however, is kept whole: splitting it would replay
/// its statements outside the function. If a string, identifier or dollar quote is left
/// unterminated the whole script is returned as one statement.
///
/// This is only used to pair result sets with their statement text and to prepare zero-row
/// result sets; execution still hands the whole script to the server.
pub(crate) fn split_statements(sql: &str) -> Vec<String> {
    let bytes = sql.as_bytes();
    let mut statements = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut balanced = true;
    // The word before the current one, used to recognize `BEGIN ATOMIC`.
    let mut previous_word: Option<String> = None;
    // The first significant word of the current statement (`CREATE` for a function body).
    let mut first_word: Option<String> = None;
    // `Some(depth)` while inside a `BEGIN ATOMIC … END` body: `CASE` nests, `END` closes.
    let mut atomic_depth: Option<usize> = None;

    while i < bytes.len() {
        match bytes[i] {
            quote @ (b'\'' | b'"') => {
                let escaped = quote == b'\'' && is_escape_string(bytes, i);
                i += 1;
                let mut closed = false;
                while i < bytes.len() {
                    if escaped && bytes[i] == b'\\' {
                        i = (i + 2).min(bytes.len());
                        continue;
                    }
                    if bytes[i] == quote {
                        if i + 1 < bytes.len() && bytes[i + 1] == quote {
                            i += 2;
                            continue;
                        }
                        i += 1;
                        closed = true;
                        break;
                    }
                    i += 1;
                }
                if !closed {
                    balanced = false;
                }
            }
            b'-' if bytes.get(i + 1) == Some(&b'-') => {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                let mut depth = 1usize;
                while i + 1 < bytes.len() && depth > 0 {
                    if bytes[i] == b'/' && bytes[i + 1] == b'*' {
                        depth += 1;
                        i += 2;
                    } else if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                        depth -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                if depth > 0 {
                    balanced = false;
                }
            }
            b'$' => {
                if let Some((tag, end)) = dollar_quote_at(bytes, i) {
                    // Find the matching closing `$tag$`.
                    let close = format!("${tag}$");
                    let close_bytes = close.as_bytes();
                    let mut j = end;
                    let mut found = false;
                    while j + close_bytes.len() <= bytes.len() {
                        if &bytes[j..j + close_bytes.len()] == close_bytes {
                            j += close_bytes.len();
                            found = true;
                            break;
                        }
                        j += 1;
                    }
                    if found {
                        i = j;
                    } else {
                        balanced = false;
                        i = bytes.len();
                    }
                } else {
                    i += 1;
                }
            }
            b';' if atomic_depth.is_none() => {
                let fragment = sql[start..i].trim();
                if has_sql_content(fragment) {
                    statements.push(fragment.to_string());
                }
                i += 1;
                start = i;
                previous_word = None;
                first_word = None;
            }
            byte if byte.is_ascii_alphabetic() => {
                let word_start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let word = sql[word_start..i].to_ascii_uppercase();
                match atomic_depth {
                    Some(depth) => match word.as_str() {
                        "CASE" => atomic_depth = Some(depth + 1),
                        "END" => {
                            atomic_depth = if depth == 1 { None } else { Some(depth - 1) };
                            if atomic_depth.is_none() {
                                previous_word = None;
                                first_word = None;
                            }
                        }
                        _ => {}
                    },
                    None => {
                        // A `BEGIN ATOMIC` body only exists in a CREATE FUNCTION/PROCEDURE; the
                        // CREATE guard keeps `SELECT begin, atomic` from being mistaken for one.
                        if word == "ATOMIC"
                            && previous_word.as_deref() == Some("BEGIN")
                            && first_word.as_deref() == Some("CREATE")
                        {
                            atomic_depth = Some(1);
                            previous_word = None;
                        } else {
                            if first_word.is_none() {
                                first_word = Some(word.clone());
                            }
                            previous_word = Some(word);
                        }
                    }
                }
            }
            _ => i += 1,
        }
    }

    if !balanced {
        return vec![sql.trim().to_string()];
    }

    let fragment = sql[start..].trim();
    if has_sql_content(fragment) {
        statements.push(fragment.to_string());
    }
    statements
}

/// If a dollar-quote opener (`$$` or `$tag$`) starts at `index`, return its tag and the index just
/// past the opener. `$1`/`$2` placeholders are not dollar quotes because a tag cannot start with a
/// digit.
fn dollar_quote_at(bytes: &[u8], index: usize) -> Option<(String, usize)> {
    debug_assert_eq!(bytes[index], b'$');
    let mut j = index + 1;
    if bytes.get(j) == Some(&b'$') {
        return Some((String::new(), j + 1));
    }
    let tag_start = j;
    while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
        j += 1;
    }
    if j == tag_start || bytes[tag_start].is_ascii_digit() {
        return None;
    }
    if bytes.get(j) == Some(&b'$') {
        let tag = String::from_utf8_lossy(&bytes[tag_start..j]).into_owned();
        Some((tag, j + 1))
    } else {
        None
    }
}

/// Whether the single quote at `index` opens an `E'...'` escape string: the `E` is immediately
/// before it and is not the tail of a longer identifier.
fn is_escape_string(bytes: &[u8], index: usize) -> bool {
    index > 0
        && matches!(bytes[index - 1], b'E' | b'e')
        && (index < 2 || !(bytes[index - 2].is_ascii_alphanumeric() || bytes[index - 2] == b'_'))
}

/// Whether a SQL fragment contains anything besides whitespace and comments.
fn has_sql_content(fragment: &str) -> bool {
    let bytes = fragment.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            byte if byte.is_ascii_whitespace() => i += 1,
            b'-' if bytes.get(i + 1) == Some(&b'-') => {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
            }
            _ => return true,
        }
    }
    false
}

/// Build the SQL query for fetching a page of rows.
///
/// Every column is projected to `::text` so sqlx's binary protocol path (taken whenever a
/// filter is bound) can decode arbitrary types. The FROM clause binds the table to the alias
/// `_rg_t`, and all ORDER BY column expressions are qualified with `_rg_t.` so PostgreSQL
/// evaluates the sort against the underlying typed table columns instead of matching the
/// `::text` output aliases.
pub(crate) fn build_fetch_page_sql(
    qualified: &str,
    columns: &[ColumnInfo],
    page: &PageRequest,
    where_clause: &str,
) -> String {
    const TABLE_ALIAS: &str = "_rg_t";
    let projection = if columns.is_empty() {
        format!("{TABLE_ALIAS}.*")
    } else {
        columns
            .iter()
            .map(|column| {
                let name = quote_identifier(&column.name);
                format!("{TABLE_ALIAS}.{name}::text AS {name}")
            })
            .collect::<Vec<_>>()
            .join(", ")
    };

    // With no sort of the user's, keep PostgreSQL's natural order, matching DBeaver's default
    // `OrderingPolicy.DEFAULT` (no ORDER BY until the user sorts). Adding a default
    // `ORDER BY <primary key>` can sort a whole large or partitioned table before `LIMIT` takes
    // the first page whenever the planner does not pick the key's index scan.
    let order = order_clause(page, Some(TABLE_ALIAS));

    if page.seek.is_empty() {
        format!(
            "SELECT {projection} FROM {qualified} AS {TABLE_ALIAS}{where_clause}{order} LIMIT {} OFFSET {}",
            page.page_size,
            page.offset()
        )
    } else {
        // A keyset page needs no OFFSET: the seek predicate positions it (a deep page no longer
        // scans every row before it).
        format!(
            "SELECT {projection} FROM {qualified} AS {TABLE_ALIAS}{where_clause}{order} LIMIT {}",
            page.page_size
        )
    }
}

/// The `ORDER BY` clause for a page, or an empty string when unsorted. When `qualifier` is
/// provided (e.g. a table alias), each column is qualified so PostgreSQL does not resolve the
/// order term to an output-column alias (such as a `::text` projection).
pub(crate) fn order_clause(page: &PageRequest, qualifier: Option<&str>) -> String {
    if page.order_by.is_empty() {
        return String::new();
    }
    let mut terms = page
        .order_by
        .iter()
        .map(|sort| {
            let column = quote_identifier(&sort.column);
            let target = match qualifier {
                Some(q) => format!("{q}.{column}"),
                None => column,
            };
            format!("{target} {}", if sort.descending { "DESC" } else { "ASC" })
        })
        .collect::<Vec<_>>();
    // A keyset page's tuple comparison needs a total order: the seek columns that are not
    // already sort columns (the primary-key tie-breakers) join the ORDER BY ascending.
    for column in page.tie_breaker_columns() {
        let column = quote_identifier(column);
        let target = match qualifier {
            Some(q) => format!("{q}.{column}"),
            None => column,
        };
        terms.push(format!("{target} ASC"));
    }
    format!(" ORDER BY {}", terms.join(", "))
}

/// The keyset predicate `(c1, c2) > (CAST($n AS t1), …)` for a seek page, appending its binds
/// with each value cast to its column's type (the same placeholder scheme the filter uses).
/// Empty when there is no seek key or any seek value is `NULL` (the grid falls back to the
/// offset page for NULL keys, so the tuple comparison stays total).
pub(crate) fn seek_clause(
    seek: &[(String, Option<String>)],
    columns: &[ColumnInfo],
    values: &mut Vec<String>,
) -> String {
    if seek.is_empty() || seek.iter().any(|(_, value)| value.is_none()) {
        return String::new();
    }
    let left = seek
        .iter()
        .map(|(column, _)| quote_identifier(column))
        .collect::<Vec<_>>()
        .join(", ");
    let right = seek
        .iter()
        .map(|(column, value)| {
            cast_placeholder(
                values,
                value.clone().unwrap_or_default(),
                column_type(columns, column),
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("({left}) > ({right})")
}

/// Translate the filter tree into a `WHERE` fragment plus its ordered bind values. Every value is
/// cast to the column's `format_type` (when the column is known) so PostgreSQL's strong typing
/// accepts the text parameter.
pub(crate) fn filter_clause(
    filter: &[FilterNode],
    columns: &[ColumnInfo],
) -> (String, Vec<String>) {
    let mut values: Vec<String> = Vec::new();
    match filter_fragment(filter, columns, &mut values) {
        Some(expression) => (format!(" WHERE {expression}"), values),
        None => (String::new(), Vec::new()),
    }
}

fn column_type<'a>(columns: &'a [ColumnInfo], name: &str) -> Option<&'a str> {
    columns
        .iter()
        .find(|column| column.name == name)
        .map(|column| column.data_type.as_str())
}

/// A placeholder cast to `column_type`, or a bare placeholder when the type is unknown.
fn cast_placeholder(values: &mut Vec<String>, value: String, data_type: Option<&str>) -> String {
    values.push(value);
    let index = values.len();
    match data_type {
        Some(data_type) if !data_type.trim().is_empty() => {
            format!("CAST({} AS {})", placeholder(index), data_type.trim())
        }
        _ => placeholder(index),
    }
}

fn filter_fragment(
    filter: &[FilterNode],
    columns: &[ColumnInfo],
    values: &mut Vec<String>,
) -> Option<String> {
    let mut clauses: Vec<String> = Vec::new();
    for node in filter {
        let piece = match node {
            FilterNode::Condition(condition) => condition_piece(condition, columns, values),
            FilterNode::Group(group) => {
                if !group.enabled {
                    None
                } else {
                    filter_fragment(&group.children, columns, values)
                        .map(|inner| format!("({inner})"))
                }
            }
            FilterNode::Expression(expression) => expression.sql_fragment(),
        };
        let Some(piece) = piece else {
            continue;
        };
        if clauses.is_empty() {
            clauses.push(piece);
        } else {
            let conjunction = match node.conjunction() {
                FilterConjunction::And => "AND",
                FilterConjunction::Or => "OR",
            };
            clauses.push(format!("{conjunction} {piece}"));
        }
    }
    (!clauses.is_empty()).then(|| clauses.join(" "))
}

fn condition_piece(
    condition: &FilterCondition,
    columns: &[ColumnInfo],
    values: &mut Vec<String>,
) -> Option<String> {
    if !condition.enabled || condition.column.is_empty() {
        return None;
    }
    let operator = condition.operator;
    if !condition.has_values() {
        return None;
    }

    let column = quote_identifier(&condition.column);
    let data_type = column_type(columns, &condition.column);
    // Pattern matches compare the column's text form, so no cast is needed on the value.
    let text_column = format!("{column}::text");
    let piece = match operator {
        FilterOperator::Equal => {
            let value = cast_placeholder(values, condition.value.clone(), data_type);
            format!("{column} = {value}")
        }
        FilterOperator::NotEqual => {
            let value = cast_placeholder(values, condition.value.clone(), data_type);
            format!("{column} <> {value}")
        }
        FilterOperator::LessThan => {
            let value = cast_placeholder(values, condition.value.clone(), data_type);
            format!("{column} < {value}")
        }
        FilterOperator::LessOrEqual => {
            let value = cast_placeholder(values, condition.value.clone(), data_type);
            format!("{column} <= {value}")
        }
        FilterOperator::GreaterThan => {
            let value = cast_placeholder(values, condition.value.clone(), data_type);
            format!("{column} > {value}")
        }
        FilterOperator::GreaterOrEqual => {
            let value = cast_placeholder(values, condition.value.clone(), data_type);
            format!("{column} >= {value}")
        }
        FilterOperator::Contains => {
            let value =
                cast_placeholder(values, format!("%{}%", like_escape(&condition.value)), None);
            format!("{text_column} LIKE {value} ESCAPE '\\'")
        }
        FilterOperator::NotContains => {
            let value =
                cast_placeholder(values, format!("%{}%", like_escape(&condition.value)), None);
            format!("{text_column} NOT LIKE {value} ESCAPE '\\'")
        }
        FilterOperator::StartsWith => {
            let value =
                cast_placeholder(values, format!("{}%", like_escape(&condition.value)), None);
            format!("{text_column} LIKE {value} ESCAPE '\\'")
        }
        FilterOperator::NotStartsWith => {
            let value =
                cast_placeholder(values, format!("{}%", like_escape(&condition.value)), None);
            format!("{text_column} NOT LIKE {value} ESCAPE '\\'")
        }
        FilterOperator::EndsWith => {
            let value =
                cast_placeholder(values, format!("%{}", like_escape(&condition.value)), None);
            format!("{text_column} LIKE {value} ESCAPE '\\'")
        }
        FilterOperator::NotEndsWith => {
            let value =
                cast_placeholder(values, format!("%{}", like_escape(&condition.value)), None);
            format!("{text_column} NOT LIKE {value} ESCAPE '\\'")
        }
        FilterOperator::IsNull => format!("{column} IS NULL"),
        FilterOperator::IsNotNull => format!("{column} IS NOT NULL"),
        FilterOperator::IsEmpty => format!("({column} IS NULL OR {text_column} = '')"),
        FilterOperator::IsNotEmpty => format!("({column} IS NOT NULL AND {text_column} <> '')"),
        FilterOperator::Between => {
            let first = cast_placeholder(values, condition.value.clone(), data_type);
            let second = cast_placeholder(values, condition.value2.clone(), data_type);
            format!("{column} BETWEEN {first} AND {second}")
        }
        FilterOperator::NotBetween => {
            let first = cast_placeholder(values, condition.value.clone(), data_type);
            let second = cast_placeholder(values, condition.value2.clone(), data_type);
            format!("{column} NOT BETWEEN {first} AND {second}")
        }
        FilterOperator::InList => {
            let list = condition.list_values();
            if list.is_empty() {
                return None;
            }
            let placeholders = list
                .into_iter()
                .map(|value| cast_placeholder(values, value, data_type))
                .collect::<Vec<_>>()
                .join(", ");
            format!("{column} IN ({placeholders})")
        }
        FilterOperator::NotInList => {
            let list = condition.list_values();
            if list.is_empty() {
                return None;
            }
            let placeholders = list
                .into_iter()
                .map(|value| cast_placeholder(values, value, data_type))
                .collect::<Vec<_>>()
                .join(", ");
            format!("{column} NOT IN ({placeholders})")
        }
    };
    Some(piece)
}

/// Map a text-format cell (raw SQL protocol, where every value arrives as text) to a
/// [`CellValue`], using the column's upper-cased wire type name. The million-row query path
/// computes the names once per result set instead of allocating one per cell.
pub(crate) fn decode_text_cell_with_type(
    row: &sqlx::postgres::PgRow,
    index: usize,
    type_name: &str,
) -> CellValue {
    let is_null = row
        .try_get_raw(index)
        .map(|raw| raw.is_null())
        .unwrap_or(true);
    if is_null {
        return CellValue::Null;
    }
    match row.try_get_unchecked::<String, _>(index) {
        Ok(text) => cell_from_text(type_name, text),
        Err(_) => match row.try_get_unchecked::<Vec<u8>, _>(index) {
            Ok(bytes) => CellValue::Bytes(bytes),
            Err(_) => CellValue::Null,
        },
    }
}

/// Map a value read as text to a [`CellValue`], dispatching on the Postgres type name (e.g.
/// `INT4`, `BOOL`, `FLOAT8`, `BYTEA`). Everything else stays text, which is exact for `numeric`,
/// `json(b)`, `uuid`, `inet`, arrays and the temporal types.
pub(crate) fn cell_from_text(type_name: &str, text: String) -> CellValue {
    match type_name {
        "BOOL" => CellValue::Bool(text == "t" || text.eq_ignore_ascii_case("true")),
        "INT2" | "INT4" | "INT8" => match text.trim().parse::<i64>() {
            Ok(value) => CellValue::Int(value),
            Err(_) => CellValue::Text(text),
        },
        "OID" | "XID" | "CID" => match text.trim().parse::<u64>() {
            Ok(value) => CellValue::Uint(value),
            Err(_) => CellValue::Text(text),
        },
        "FLOAT4" | "FLOAT8" => match text.trim().parse::<f64>() {
            Ok(value) => CellValue::Float(value),
            Err(_) => CellValue::Text(text),
        },
        "BYTEA" => decode_bytea_text(&text),
        _ => CellValue::Text(text),
    }
}

/// Map a value read from a `::text` projection to a [`CellValue`], using the column's
/// `format_type` (e.g. `integer`, `boolean`, `numeric(10,2)`, `timestamp with time zone`).
#[cfg(test)]
pub(crate) fn cell_from_format_type(format_type: &str, text: String) -> CellValue {
    format_type_decoder(format_type).decode(text)
}

/// The decoder `cell_from_format_type` selects for a column's `format_type`, resolved once per
/// column so a result set never re-parses the type name for every cell.
#[derive(Clone, Copy)]
pub(crate) enum FormatTypeDecoder {
    Boolean,
    Int,
    Uint,
    Float,
    Bytea,
    Text,
}

pub(crate) fn format_type_decoder(format_type: &str) -> FormatTypeDecoder {
    let base = format_type.trim();
    let base = base.split('(').next().unwrap_or(base).trim();
    match base {
        "boolean" => FormatTypeDecoder::Boolean,
        "smallint" | "integer" | "bigint" => FormatTypeDecoder::Int,
        "oid" | "xid" | "cid" => FormatTypeDecoder::Uint,
        "real" | "double precision" => FormatTypeDecoder::Float,
        "bytea" => FormatTypeDecoder::Bytea,
        _ => FormatTypeDecoder::Text,
    }
}

impl FormatTypeDecoder {
    pub(crate) fn decode(self, text: String) -> CellValue {
        match self {
            Self::Boolean => CellValue::Bool(text == "t" || text.eq_ignore_ascii_case("true")),
            Self::Int => match text.trim().parse::<i64>() {
                Ok(value) => CellValue::Int(value),
                Err(_) => CellValue::Text(text),
            },
            Self::Uint => match text.trim().parse::<u64>() {
                Ok(value) => CellValue::Uint(value),
                Err(_) => CellValue::Text(text),
            },
            Self::Float => match text.trim().parse::<f64>() {
                Ok(value) => CellValue::Float(value),
                Err(_) => CellValue::Text(text),
            },
            Self::Bytea => decode_bytea_text(&text),
            Self::Text => CellValue::Text(text),
        }
    }
}

/// Decode a PostgreSQL `bytea` text representation (`\x...`) into raw bytes.
fn decode_bytea_text(text: &str) -> CellValue {
    if let Some(hex) = text.strip_prefix("\\x")
        && hex.len() % 2 == 0
    {
        let input = hex.as_bytes();
        let mut bytes = Vec::with_capacity(input.len() / 2);
        let mut ok = true;
        for pair in input.chunks_exact(2) {
            match (hex_nibble(pair[0]), hex_nibble(pair[1])) {
                (Some(high), Some(low)) => bytes.push((high << 4) | low),
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        if ok {
            return CellValue::Bytes(bytes);
        }
    }
    CellValue::Text(text.to_string())
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Render one decoded cell as a PostgreSQL SQL literal, for the backup container.
pub(crate) fn render_literal(value: &CellValue) -> String {
    match value {
        CellValue::Null => "NULL".to_string(),
        CellValue::Bool(value) => {
            if *value {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        CellValue::Int(value) => value.to_string(),
        CellValue::Uint(value) => value.to_string(),
        CellValue::Float(value) => {
            if value.is_finite() {
                value.to_string()
            } else {
                "NULL".to_string()
            }
        }
        CellValue::Text(text) => quote_literal(text),
        CellValue::Bytes(bytes) => {
            use std::fmt::Write;
            let mut hex = String::with_capacity(bytes.len() * 2 + 3);
            hex.push_str("'\\x");
            for byte in bytes {
                let _ = write!(hex, "{byte:02x}");
            }
            hex.push('\'');
            hex
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(name: &str, data_type: &str) -> ColumnInfo {
        ColumnInfo {
            name: name.to_string(),
            data_type: data_type.to_string(),
            nullable: true,
            primary_key: false,
            auto_increment: false,
            generated: false,
            comment: String::new(),
            complex: None,
        }
    }

    #[test]
    fn quotes_identifiers_and_escapes_quotes() {
        assert_eq!(quote_identifier("users"), "\"users\"");
        assert_eq!(quote_identifier("we\"ird"), "\"we\"\"ird\"");
    }

    #[test]
    fn quotes_literals() {
        assert_eq!(quote_literal("O'Brien"), "'O''Brien'");
        assert_eq!(quote_literal("中文"), "'中文'");
    }

    #[test]
    fn splits_qualified_names() {
        assert_eq!(split_qualified("public.users"), Some(("public", "users")));
        assert_eq!(split_qualified("users"), None);
        assert_eq!(split_qualified("a.b.c"), Some(("a", "b.c")));
    }

    #[test]
    fn splits_simple_statements() {
        assert_eq!(
            split_statements("SELECT 1; SELECT 2;"),
            vec!["SELECT 1", "SELECT 2"]
        );
        assert_eq!(
            split_statements("BEGIN; INSERT INTO t VALUES (1); COMMIT;"),
            vec!["BEGIN", "INSERT INTO t VALUES (1)", "COMMIT"]
        );
    }

    #[test]
    fn does_not_split_inside_dollar_quotes() {
        let script =
            "CREATE FUNCTION f() RETURNS int AS $$ BEGIN; RETURN 1; END; $$ LANGUAGE plpgsql;";
        assert_eq!(
            split_statements(script),
            vec!["CREATE FUNCTION f() RETURNS int AS $$ BEGIN; RETURN 1; END; $$ LANGUAGE plpgsql"]
        );
        let tagged = "DO $tag$ BEGIN; PERFORM 1; END; $tag$";
        assert_eq!(split_statements(tagged), vec![tagged]);
    }

    #[test]
    fn keeps_a_begin_atomic_function_body_together() {
        let script = "CREATE FUNCTION f() RETURNS int LANGUAGE SQL BEGIN ATOMIC \
                      SELECT 1; DELETE FROM t; RETURN 2; END; SELECT 3;";
        assert_eq!(
            split_statements(script),
            vec![
                "CREATE FUNCTION f() RETURNS int LANGUAGE SQL BEGIN ATOMIC SELECT 1; \
                 DELETE FROM t; RETURN 2; END",
                "SELECT 3",
            ]
        );
        let with_case = "CREATE FUNCTION f() RETURNS int LANGUAGE SQL BEGIN ATOMIC \
                         SELECT CASE WHEN x THEN 1 ELSE 2 END; END;";
        assert_eq!(split_statements(with_case).len(), 1);
    }

    #[test]
    fn splits_escape_strings_on_their_escaped_quotes() {
        assert_eq!(
            split_statements(r"SELECT E'it\'s; ok'; SELECT 2"),
            vec![r"SELECT E'it\'s; ok'", "SELECT 2"]
        );
    }

    #[test]
    fn placeholders_are_not_dollar_quotes() {
        assert_eq!(
            split_statements("SELECT $1; SELECT $2"),
            vec!["SELECT $1", "SELECT $2"]
        );
    }

    #[test]
    fn does_not_split_inside_strings_or_comments() {
        assert_eq!(
            split_statements("SELECT ';' -- ; comment\n; SELECT 2"),
            vec!["SELECT ';' -- ; comment", "SELECT 2"]
        );
        assert_eq!(
            split_statements("SELECT /* a;b */ 1; SELECT 2"),
            vec!["SELECT /* a;b */ 1", "SELECT 2"]
        );
    }

    #[test]
    fn filter_numbers_placeholders_and_casts() {
        let columns = vec![
            column("name", "character varying(50)"),
            column("age", "integer"),
        ];
        let mut equals = FilterCondition::new("name");
        equals.value = "ann".to_string();
        let mut between = FilterCondition::new("age");
        between.operator = FilterOperator::Between;
        between.value = "18".to_string();
        between.value2 = "30".to_string();
        let (clause, values) = filter_clause(
            &[
                FilterNode::Condition(equals),
                FilterNode::Condition(between),
            ],
            &columns,
        );
        assert_eq!(
            clause,
            " WHERE \"name\" = CAST($1 AS character varying(50)) \
             AND \"age\" BETWEEN CAST($2 AS integer) AND CAST($3 AS integer)"
        );
        assert_eq!(values, vec!["ann", "18", "30"]);
    }

    #[test]
    fn raw_sql_expression_is_embedded_and_joined_with_conditions() {
        let columns = vec![column("id", "integer")];
        let mut equals = FilterCondition::new("id");
        equals.value = "7".to_string();
        let expression =
            FilterNode::Expression(dbear_core::FilterExpression::new("name ILIKE 'a%'"));
        let (clause, values) =
            filter_clause(&[FilterNode::Condition(equals), expression], &columns);
        assert_eq!(
            clause,
            " WHERE \"id\" = CAST($1 AS integer) AND (name ILIKE 'a%')"
        );
        assert_eq!(values, vec!["7"]);
        let (clause, values) = filter_clause(
            &[FilterNode::Expression(dbear_core::FilterExpression::new(
                "  ",
            ))],
            &columns,
        );
        assert_eq!(clause, "");
        assert!(values.is_empty());
    }

    #[test]
    fn filter_casts_in_lists() {
        let columns = vec![column("id", "integer")];
        let condition = FilterCondition {
            column: "id".to_string(),
            operator: FilterOperator::InList,
            value: "1, 2 ,3".to_string(),
            value2: String::new(),
            values: Vec::new(),
            conjunction: FilterConjunction::And,
            enabled: true,
        };
        let (clause, values) = filter_clause(&[FilterNode::Condition(condition)], &columns);
        assert_eq!(
            clause,
            " WHERE \"id\" IN (CAST($1 AS integer), CAST($2 AS integer), CAST($3 AS integer))"
        );
        assert_eq!(values, vec!["1", "2", "3"]);
    }

    #[test]
    fn order_clause_qualifies_when_requested() {
        use dbear_core::SortColumn;

        let page = PageRequest::new(0, 10).with_order_by(vec![
            SortColumn {
                column: "id".to_string(),
                descending: false,
            },
            SortColumn {
                column: "created_at".to_string(),
                descending: true,
            },
        ]);
        assert_eq!(
            order_clause(&page, Some("_rg_t")),
            " ORDER BY _rg_t.\"id\" ASC, _rg_t.\"created_at\" DESC"
        );
        assert_eq!(
            order_clause(&page, None),
            " ORDER BY \"id\" ASC, \"created_at\" DESC"
        );
        assert_eq!(order_clause(&PageRequest::new(0, 10), Some("_rg_t")), "");
    }

    #[test]
    fn build_fetch_page_sql_orders_by_id_and_time_with_table_qualifier() {
        use dbear_core::SortColumn;

        let mut id_col = column("id", "integer");
        id_col.primary_key = true;
        let time_col = column("created_at", "timestamp with time zone");
        let name_col = column("name", "character varying(50)");
        let columns = vec![id_col, time_col, name_col];

        // 1. Sort by numeric id: verifies table alias _rg_t is attached to "id" so PostgreSQL
        // does not match the output text projection alias "id"::text AS "id".
        let page_id_asc = PageRequest::new(0, 50).with_order_by(vec![SortColumn {
            column: "id".to_string(),
            descending: false,
        }]);
        let sql = build_fetch_page_sql("\"public\".\"users\"", &columns, &page_id_asc, "");
        assert!(
            sql.contains("ORDER BY _rg_t.\"id\" ASC"),
            "Expected ORDER BY _rg_t.\"id\" ASC, got: {sql}"
        );
        assert!(sql.contains("SELECT _rg_t.\"id\"::text AS \"id\""));
        assert!(sql.contains("FROM \"public\".\"users\" AS _rg_t"));

        // 2. Sort by time/timestamp column: verifies table alias is attached to "created_at"
        // so sorting preserves chronological timestamp semantics rather than lexicographical string comparison.
        let page_time_desc = PageRequest::new(0, 50).with_order_by(vec![SortColumn {
            column: "created_at".to_string(),
            descending: true,
        }]);
        let sql = build_fetch_page_sql("\"public\".\"users\"", &columns, &page_time_desc, "");
        assert!(
            sql.contains("ORDER BY _rg_t.\"created_at\" DESC"),
            "Expected ORDER BY _rg_t.\"created_at\" DESC, got: {sql}"
        );

        // 3. Multi-column sort: both id and time columns qualified.
        let page_multi = PageRequest::new(1, 25).with_order_by(vec![
            SortColumn {
                column: "id".to_string(),
                descending: false,
            },
            SortColumn {
                column: "created_at".to_string(),
                descending: true,
            },
        ]);
        let sql = build_fetch_page_sql("\"public\".\"users\"", &columns, &page_multi, "");
        assert!(
            sql.contains("ORDER BY _rg_t.\"id\" ASC, _rg_t.\"created_at\" DESC"),
            "Expected multi-column qualified order, got: {sql}"
        );
        assert!(sql.contains("LIMIT 25 OFFSET 25"));

        // 4. An unsorted initial page keeps the engine's natural order even when the table has a
        // primary key (DBeaver's default `OrderingPolicy.DEFAULT`): sorting a whole large table
        // before LIMIT takes its first page is what times out when opening it.
        let page_default = PageRequest::new(0, 100);
        for sql in [
            build_fetch_page_sql("\"public\".\"users\"", &columns, &page_default, ""),
            {
                let mut non_pk_cols = columns.clone();
                non_pk_cols[0].primary_key = false;
                build_fetch_page_sql("\"public\".\"logs\"", &non_pk_cols, &page_default, "")
            },
        ] {
            assert!(
                !sql.contains("ORDER BY"),
                "Expected no ORDER BY for an unsorted page, got: {sql}"
            );
        }
    }

    #[test]
    fn maps_text_values_by_type() {
        assert!(matches!(
            cell_from_text("BOOL", "t".into()),
            CellValue::Bool(true)
        ));
        assert!(matches!(
            cell_from_text("INT4", "42".into()),
            CellValue::Int(42)
        ));
        assert!(matches!(
            cell_from_text("FLOAT8", "1.5".into()),
            CellValue::Float(_)
        ));
        assert!(matches!(
            cell_from_text("NUMERIC", "12.30".into()),
            CellValue::Text(text) if text == "12.30"
        ));
        assert!(matches!(
            cell_from_text("BYTEA", "\\x0aff".into()),
            CellValue::Bytes(bytes) if bytes == vec![0x0a, 0xff]
        ));
    }

    #[test]
    fn decodes_bytea_hex_and_keeps_invalid_text() {
        assert!(matches!(
            decode_bytea_text("\\x0AFF"),
            CellValue::Bytes(bytes) if bytes == vec![0x0a, 0xff]
        ));
        assert!(matches!(
            decode_bytea_text("\\x0g"),
            CellValue::Text(text) if text == "\\x0g"
        ));
        assert!(matches!(
            decode_bytea_text("\\x0"),
            CellValue::Text(text) if text == "\\x0"
        ));
    }

    #[test]
    fn maps_format_types() {
        assert!(matches!(
            cell_from_format_type("boolean", "f".into()),
            CellValue::Bool(false)
        ));
        assert!(matches!(
            cell_from_format_type("numeric(10,2)", "1.00".into()),
            CellValue::Text(text) if text == "1.00"
        ));
        assert!(matches!(
            cell_from_format_type("integer", "7".into()),
            CellValue::Int(7)
        ));
    }

    #[test]
    fn classifies_statements() {
        assert!(returns_result_set("SELECT 1"));
        assert!(returns_result_set(
            "  -- x\n WITH c AS (SELECT 1) SELECT * FROM c"
        ));
        assert!(returns_result_set("INSERT INTO t VALUES (1) RETURNING id"));
        // `EXECUTE name` runs a prepared statement, which can return rows.
        assert!(returns_result_set("EXECUTE find_users(1)"));
        assert!(!returns_result_set("UPDATE t SET a = 1"));
    }
}
