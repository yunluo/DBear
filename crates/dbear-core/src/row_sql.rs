//! Row-change SQL preview shared by the grid's generated-SQL commands.
//!
//! The grid builds a [`RowChange`] from the selected rows and their staged edits, then renders
//! it with [`render_change_sql`]: values are the edit strings the connection methods would bind,
//! `None` renders as `NULL`, and string values are quoted per dialect.

use crate::dialect::DriverDialect;

/// The kind of change a row needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowChangeKind {
    Insert,
    Update,
    Delete,
}

/// The optimistic-locking failure an engine reports when an `UPDATE`/`DELETE` matched no rows:
/// the row was changed or removed by another client between load and save, so the whole save
/// rolls back. DBeaver only warns about such statements ("The database reported 0 affected rows
/// for one or more data changes"); DBear treats them as conflicts and aborts the save.
pub fn row_conflict_error(kind: RowChangeKind) -> crate::error::Error {
    let statement = match kind {
        RowChangeKind::Insert => "INSERT",
        RowChangeKind::Update => "UPDATE",
        RowChangeKind::Delete => "DELETE",
    };
    crate::error::Error::Query(format!(
        "The database reported 0 affected rows for one {statement} — the row was changed or \
         deleted by another client. The whole save was rolled back; refresh the data to verify."
    ))
}

/// One changed column of an updated row. `None` is SQL `NULL`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellChange {
    pub column: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

/// One row-level change for the grid's generated SQL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowChange {
    pub kind: RowChangeKind,
    /// The row's key columns, used by the `WHERE` clause of an update/delete.
    pub keys: Vec<(String, Option<String>)>,
    /// The values to write: every copied column for an insert, the changed columns for an update.
    pub values: Vec<(String, Option<String>)>,
    /// The changed columns with both values.
    pub changes: Vec<CellChange>,
}

/// Render one row change as a single SQL statement.
pub fn render_change_sql(table: &str, change: &RowChange, dialect: DriverDialect) -> String {
    let target = dialect.quote_table_name(table);
    match change.kind {
        RowChangeKind::Insert => {
            let columns = change
                .values
                .iter()
                .map(|(column, _)| dialect.quote_identifier(column))
                .collect::<Vec<_>>()
                .join(", ");
            let values = change
                .values
                .iter()
                .map(|(_, value)| render_literal(value, dialect))
                .collect::<Vec<_>>()
                .join(", ");
            format!("INSERT INTO {target} ({columns}) VALUES ({values});")
        }
        RowChangeKind::Update => {
            let assignments = change
                .values
                .iter()
                .map(|(column, value)| {
                    format!(
                        "{} = {}",
                        dialect.quote_identifier(column),
                        render_literal(value, dialect)
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "UPDATE {target} SET {assignments} WHERE {};",
                render_keys(&change.keys, dialect)
            )
        }
        RowChangeKind::Delete => format!(
            "DELETE FROM {target} WHERE {};",
            render_keys(&change.keys, dialect)
        ),
    }
}

/// Render a bind value as a SQL literal.
pub fn render_literal(value: &Option<String>, dialect: DriverDialect) -> String {
    let Some(text) = value else {
        return "NULL".to_string();
    };
    match dialect {
        DriverDialect::Mysql => quote_string(text, true),
        DriverDialect::Sqlite => quote_string(text, false),
        DriverDialect::SqlServer => format!("N{}", quote_string(text, false)),
        DriverDialect::Postgres | DriverDialect::Oracle | DriverDialect::Generic => {
            quote_string(text, false)
        }
    }
}

fn quote_string(value: &str, escape_backslash: bool) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for character in value.chars() {
        match character {
            '\'' => out.push_str("''"),
            '\\' if escape_backslash => out.push_str("\\\\"),
            '\0' if escape_backslash => out.push_str("\\0"),
            '\n' if escape_backslash => out.push_str("\\n"),
            '\r' if escape_backslash => out.push_str("\\r"),
            '\t' if escape_backslash => out.push_str("\\t"),
            _ => out.push(character),
        }
    }
    out.push('\'');
    out
}

fn render_keys(keys: &[(String, Option<String>)], dialect: DriverDialect) -> String {
    if keys.is_empty() {
        return "1 = 0".to_string();
    }
    keys.iter()
        .map(|(column, value)| {
            // Oracle's pseudo-column ROWID cannot be quoted; quoting it looks for a real column.
            let name = if dialect == DriverDialect::Oracle && column.eq_ignore_ascii_case("ROWID") {
                "ROWID".to_string()
            } else {
                dialect.quote_identifier(column)
            };
            match value {
                None => format!("{name} IS NULL"),
                Some(_) => format!("{name} = {}", render_literal(value, dialect)),
            }
        })
        .collect::<Vec<_>>()
        .join(" AND ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_preview_quotes_identifiers_and_literals() {
        let change = RowChange {
            kind: RowChangeKind::Update,
            keys: vec![("id".to_string(), Some("7".to_string()))],
            values: vec![("name".to_string(), Some("O'Brien".to_string()))],
            changes: Vec::new(),
        };
        let sql = render_change_sql("users", &change, DriverDialect::Mysql);
        assert_eq!(
            sql,
            "UPDATE `users` SET `name` = 'O''Brien' WHERE `id` = '7';"
        );
        let delete = RowChange {
            kind: RowChangeKind::Delete,
            keys: vec![("id".to_string(), None)],
            values: Vec::new(),
            changes: Vec::new(),
        };
        assert_eq!(
            render_change_sql("users", &delete, DriverDialect::SqlServer),
            "DELETE FROM [users] WHERE [id] IS NULL;"
        );
        // A schema-qualified name is quoted one part at a time, so the dot stays a separator.
        assert_eq!(
            render_change_sql("public.users", &delete, DriverDialect::Postgres),
            "DELETE FROM \"public\".\"users\" WHERE \"id\" IS NULL;"
        );
        // Oracle's ROWID pseudo-column is never quoted in the generated WHERE.
        let rowid_delete = RowChange {
            kind: RowChangeKind::Delete,
            keys: vec![("ROWID".to_string(), Some("AAAR3sAAEAAAACXAAA".to_string()))],
            values: Vec::new(),
            changes: Vec::new(),
        };
        assert_eq!(
            render_change_sql("app.users", &rowid_delete, DriverDialect::Oracle),
            "DELETE FROM \"app\".\"users\" WHERE ROWID = 'AAAR3sAAEAAAACXAAA';"
        );
    }
}
