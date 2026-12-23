//! Turning a Redis reply into the engine-agnostic [`QueryResult`] the grid renders.
//!
//! A reply is either a scalar (a status line, an integer, a bulk string) or a nested array. Scalar
//! replies become a one-row `value` grid; an array of scalars becomes one row per element; an array
//! of arrays becomes `index`/`value` rows with the nested part rendered as JSON-like text.

use dbear_core::{CellValue, ColumnInfo, QueryResult};
use redis::Value;

/// Builds the result grid for one command's reply, consuming the reply so text and byte payloads
/// move into [`CellValue`] instead of being cloned. `limit` caps the rows kept (`truncated` then
/// reports that more elements were present).
pub(crate) fn reply_result(statement: &str, value: Value, limit: Option<usize>) -> QueryResult {
    let mut result = QueryResult {
        statement: statement.to_string(),
        columns: Vec::new(),
        rows: Vec::new(),
        rows_affected: 0,
        has_result_set: true,
        last_insert_id: None,
        truncated: false,
    };

    match unwrap_envelope_owned(value) {
        Value::Array(items) | Value::Set(items) => {
            if items.is_empty() {
                result.columns = vec![column("value")];
                return result;
            }
            let nested = items
                .iter()
                .any(|item| matches!(item, Value::Array(_) | Value::Map(_) | Value::Set(_)));
            result.columns = if nested {
                vec![column("index"), column("value")]
            } else {
                vec![column("value")]
            };
            for (index, item) in items.into_iter().enumerate() {
                if let Some(limit) = limit
                    && result.rows.len() >= limit
                {
                    result.truncated = true;
                    break;
                }
                let row = if nested {
                    vec![
                        CellValue::Int(index as i64),
                        CellValue::Text(nested_text_owned(item)),
                    ]
                } else {
                    vec![cell_owned(item)]
                };
                result.rows.push(row);
            }
        }
        Value::Map(pairs) => {
            result.columns = vec![column("key"), column("value")];
            for (key, value) in pairs {
                if let Some(limit) = limit
                    && result.rows.len() >= limit
                {
                    result.truncated = true;
                    break;
                }
                result.rows.push(vec![cell_owned(key), cell_owned(value)]);
            }
        }
        Value::Push { data, .. } => return reply_result(statement, Value::Array(data), limit),
        other => {
            result.columns = vec![column("value")];
            result.rows = vec![vec![cell_owned(other)]];
        }
    }

    result
}

/// Consume the RESP3 attribute envelope around a reply payload.
fn unwrap_envelope_owned(value: Value) -> Value {
    match value {
        Value::Attribute { data, .. } => unwrap_envelope_owned(*data),
        other => other,
    }
}

/// A reply's payload, unwrapping the RESP3 attribute envelope.
fn unwrap_envelope(value: &Value) -> &Value {
    match value {
        Value::Attribute { data, .. } => unwrap_envelope(data),
        other => other,
    }
}

fn column(name: &str) -> ColumnInfo {
    ColumnInfo {
        name: name.to_string(),
        data_type: "text".to_string(),
        nullable: true,
        primary_key: false,
        auto_increment: false,
        generated: false,
        comment: String::new(),
        complex: None,
    }
}

/// Builds a two-column `key`/`value` grid for replies that are a flat list of pairs.
///
/// `HGETALL`, `CONFIG GET` and `PUBSUB NUMSUB` return `[k1, v1, k2, v2, …]`; rendering them as four
/// rows would lose the pairing. Other array replies keep the plain one-row-per-element shape.
pub(crate) fn pairs_result(statement: &str, value: Value, limit: Option<usize>) -> QueryResult {
    let mut result = QueryResult {
        statement: statement.to_string(),
        columns: vec![column("key"), column("value")],
        rows: Vec::new(),
        rows_affected: 0,
        has_result_set: true,
        last_insert_id: None,
        truncated: false,
    };
    match unwrap_envelope_owned(value) {
        Value::Array(items) => {
            let mut items = items.into_iter();
            while let Some(key) = items.next() {
                if let Some(limit) = limit
                    && result.rows.len() >= limit
                {
                    result.truncated = true;
                    break;
                }
                let value = items.next().unwrap_or(Value::Nil);
                result.rows.push(vec![cell_owned(key), cell_owned(value)]);
            }
        }
        Value::Map(pairs) => {
            for (key, value) in pairs {
                if let Some(limit) = limit
                    && result.rows.len() >= limit
                {
                    result.truncated = true;
                    break;
                }
                result.rows.push(vec![cell_owned(key), cell_owned(value)]);
            }
        }
        _ => {}
    }
    result
}

/// One reply value as a grid cell, moving payload strings/bytes instead of cloning them.
pub(crate) fn cell_owned(value: Value) -> CellValue {
    match unwrap_envelope_owned(value) {
        Value::Nil => CellValue::Null,
        Value::Int(number) => CellValue::Int(number),
        Value::Double(number) => CellValue::Float(number),
        Value::Boolean(flag) => CellValue::Bool(flag),
        Value::BulkString(bytes) => match String::from_utf8(bytes) {
            Ok(text) => CellValue::Text(text),
            Err(error) => CellValue::Bytes(error.into_bytes()),
        },
        Value::SimpleString(text) => CellValue::Text(text),
        Value::VerbatimString { text, .. } => CellValue::Text(text),
        Value::Okay => CellValue::Text("OK".to_string()),
        Value::BigNumber(number) => CellValue::Text(String::from_utf8_lossy(&number).into_owned()),
        Value::ServerError(error) => CellValue::Text(format!("{error:?}")),
        nested => CellValue::Text(nested_text_owned(nested)),
    }
}

/// Owned counterpart of [`reply_text`].
pub(crate) fn reply_text_owned(value: Value) -> Option<String> {
    match unwrap_envelope_owned(value) {
        Value::BulkString(bytes) => Some(match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
        }),
        Value::SimpleString(text) => Some(text),
        Value::VerbatimString { text, .. } => Some(text),
        Value::Okay => Some("OK".to_string()),
        Value::Int(number) => Some(number.to_string()),
        _ => None,
    }
}

/// A nested reply rendered as compact JSON-like text, consuming it.
fn nested_text_owned(value: Value) -> String {
    match unwrap_envelope_owned(value) {
        Value::Nil => "null".to_string(),
        Value::Int(number) => number.to_string(),
        Value::Double(number) => number.to_string(),
        Value::Boolean(flag) => flag.to_string(),
        Value::BulkString(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Value::SimpleString(text) => text,
        Value::VerbatimString { text, .. } => text,
        Value::Okay => "OK".to_string(),
        Value::BigNumber(number) => String::from_utf8_lossy(&number).into_owned(),
        Value::ServerError(error) => format!("{error:?}"),
        Value::Array(items) | Value::Set(items) => {
            let mut rendered = String::from("[");
            for (index, item) in items.into_iter().enumerate() {
                if index > 0 {
                    rendered.push_str(", ");
                }
                rendered.push_str(&nested_text_owned(item));
            }
            rendered.push(']');
            rendered
        }
        Value::Map(pairs) => {
            let mut rendered = String::from("{");
            for (index, (key, value)) in pairs.into_iter().enumerate() {
                if index > 0 {
                    rendered.push_str(", ");
                }
                rendered.push_str(&nested_text_owned(key));
                rendered.push_str(": ");
                rendered.push_str(&nested_text_owned(value));
            }
            rendered.push('}');
            rendered
        }
        Value::Push { data, .. } => {
            let mut rendered = String::from("[");
            for (index, item) in data.into_iter().enumerate() {
                if index > 0 {
                    rendered.push_str(", ");
                }
                rendered.push_str(&nested_text_owned(item));
            }
            rendered.push(']');
            rendered
        }
        Value::Attribute { data, .. } => nested_text_owned(*data),
        other => format!("{other:?}"),
    }
}

/// A nested reply rendered as compact JSON-like text for a single cell.
pub(crate) fn nested_text(value: &Value) -> String {
    match unwrap_envelope(value) {
        Value::Nil => "null".to_string(),
        Value::Int(number) => number.to_string(),
        Value::Double(number) => number.to_string(),
        Value::Boolean(flag) => flag.to_string(),
        Value::BulkString(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        Value::SimpleString(text) => text.clone(),
        Value::VerbatimString { text, .. } => text.clone(),
        Value::Okay => "OK".to_string(),
        Value::BigNumber(number) => String::from_utf8_lossy(number).into_owned(),
        Value::ServerError(error) => format!("{error:?}"),
        Value::Array(items) | Value::Set(items) => {
            let rendered: Vec<String> = items.iter().map(nested_text).collect();
            format!("[{}]", rendered.join(", "))
        }
        Value::Map(pairs) => {
            let rendered: Vec<String> = pairs
                .iter()
                .map(|(key, value)| format!("{}: {}", nested_text(key), nested_text(value)))
                .collect();
            format!("{{{}}}", rendered.join(", "))
        }
        Value::Push { data, .. } => {
            let rendered: Vec<String> = data.iter().map(nested_text).collect();
            format!("[{}]", rendered.join(", "))
        }
        Value::Attribute { data, .. } => nested_text(data),
        // redis 1.x may add reply variants; render whatever arrives rather than fail.
        other => format!("{other:?}"),
    }
}

/// A reply read as an integer, accepting the bulk-string form older servers use.
pub(crate) fn reply_integer(value: &Value) -> Option<i64> {
    match unwrap_envelope(value) {
        Value::Int(number) => Some(*number),
        Value::BulkString(bytes) => std::str::from_utf8(bytes).ok()?.trim().parse().ok(),
        Value::SimpleString(text) => text.trim().parse().ok(),
        _ => None,
    }
}

/// A reply read as text (`TYPE`, `INFO`, `GET` on a text value, …).
pub(crate) fn reply_text(value: &Value) -> Option<String> {
    match unwrap_envelope(value) {
        Value::BulkString(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
        Value::SimpleString(text) => Some(text.clone()),
        Value::VerbatimString { text, .. } => Some(text.clone()),
        Value::Okay => Some("OK".to_string()),
        Value::Int(number) => Some(number.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scalar_replies_become_one_row() {
        let result = reply_result("PING", Value::SimpleString("PONG".into()), None);
        assert_eq!(result.columns.len(), 1);
        assert_eq!(result.rows.len(), 1);
        assert!(matches!(&result.rows[0][0], CellValue::Text(text) if text == "PONG"));
    }

    #[test]
    fn flat_arrays_are_one_column() {
        let result = reply_result(
            "KEYS *",
            Value::Array(vec![
                Value::BulkString(b"a".to_vec()),
                Value::BulkString(b"b".to_vec()),
            ]),
            None,
        );
        assert_eq!(result.columns.len(), 1);
        assert_eq!(result.rows.len(), 2);
        assert!(matches!(&result.rows[1][0], CellValue::Text(text) if text == "b"));
    }

    #[test]
    fn nested_arrays_add_an_index_column() {
        let result = reply_result(
            "XRANGE s - +",
            Value::Array(vec![Value::Array(vec![
                Value::BulkString(b"1-0".to_vec()),
                Value::Array(vec![
                    Value::BulkString(b"f".to_vec()),
                    Value::BulkString(b"v".to_vec()),
                ]),
            ])]),
            None,
        );
        assert_eq!(result.columns.len(), 2);
        assert_eq!(result.rows.len(), 1);
        assert!(matches!(&result.rows[0][0], CellValue::Int(0)));
        assert!(matches!(&result.rows[0][1], CellValue::Text(text) if text.contains("1-0")));
    }

    #[test]
    fn empty_arrays_still_expose_a_column() {
        let result = reply_result("KEYS x", Value::Array(vec![]), None);
        assert_eq!(result.columns.len(), 1);
        assert!(result.rows.is_empty());
        assert!(result.has_result_set);
    }

    #[test]
    fn row_limit_truncates_array_and_pairs_replies() {
        let array = Value::Array(
            (0..5)
                .map(|index| Value::BulkString(index.to_string().into_bytes()))
                .collect(),
        );
        let limited = reply_result("KEYS *", array, Some(3));
        assert_eq!(limited.rows.len(), 3);
        assert!(limited.truncated);
        let pairs = Value::Array(vec![
            Value::BulkString(b"a".to_vec()),
            Value::BulkString(b"1".to_vec()),
            Value::BulkString(b"b".to_vec()),
            Value::BulkString(b"2".to_vec()),
        ]);
        let limited = pairs_result("HGETALL h", pairs, Some(1));
        assert_eq!(limited.columns.len(), 2);
        assert_eq!(limited.rows.len(), 1);
        assert!(limited.truncated);
    }

    #[test]
    fn reads_numbers_from_both_encodings() {
        assert_eq!(reply_integer(&Value::Int(3)), Some(3));
        assert_eq!(reply_integer(&Value::BulkString(b"42".to_vec())), Some(42));
    }
}
