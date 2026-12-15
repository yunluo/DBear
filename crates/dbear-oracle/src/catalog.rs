//! Oracle's DBeaver-style read-only catalog listings: the connection's Global metadata / Storage /
//! Security nodes and each schema's object folders. Every query goes through the shared `with_conn`
//! pool and returns plain `CatalogList` rows (the app localizes the column headers).

use dbear_core::{CatalogKind, CatalogList, CellValue, Error, OracleCatalog, Result};
use oracledb::Row;

use crate::connection::{OracleConnection, bind_refs, map_query_error};
use crate::helpers::decode_cell;

/// One attempt in a fallback chain: the query, its column count, and whether it takes the schema
/// bind (`:1`).
type Attempt = (&'static str, usize, bool);

fn cell_text(cell: CellValue) -> String {
    match cell {
        CellValue::Null => String::new(),
        CellValue::Bool(value) => {
            if value {
                "✓".to_string()
            } else {
                "—".to_string()
            }
        }
        other => other.as_display(),
    }
}

fn read_rows(
    raw: &oracledb::Connection,
    sql: &str,
    columns: usize,
    binds: &[String],
) -> Result<CatalogList> {
    let refs = bind_refs(binds);
    let cursor = raw.query(sql, &refs).map_err(map_query_error)?;
    let mut rows = Vec::new();
    for row in cursor {
        let row: Row = row.map_err(map_query_error)?;
        let mut values = Vec::with_capacity(columns);
        for index in 0..columns {
            values.push(cell_text(decode_cell(&row, index)));
        }
        rows.push(values);
    }
    Ok(CatalogList { rows })
}

/// Run the first attempt that the account has privileges for (DBA views fall back to ALL/USER
/// views). Each fallback produces the same column shape.
fn try_queries(
    raw: &oracledb::Connection,
    attempts: &[Attempt],
    binds: &[String],
) -> Result<CatalogList> {
    let mut last_error = None;
    for &(sql, columns, bound) in attempts {
        let used: &[String] = if bound { binds } else { &[] };
        match read_rows(raw, sql, columns, used) {
            Ok(list) => return Ok(list),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| Error::Query("catalog query failed".to_string())))
}

/// Connection-level Oracle catalog listings (Global metadata / Storage / Security).
pub(crate) async fn list_catalog(
    connection: &OracleConnection,
    kind: CatalogKind,
) -> Result<CatalogList> {
    let CatalogKind::Oracle(kind) = kind else {
        return Err(Error::Query(format!(
            "{kind:?} is not an Oracle catalog listing"
        )));
    };
    connection
        .with_conn(move |raw| query_global(raw, kind))
        .await
}

/// Schema-scoped Oracle catalog listings (the folders under a schema node).
pub(crate) async fn list_schema_catalog(
    connection: &OracleConnection,
    _database: &str,
    schema: &str,
    kind: CatalogKind,
) -> Result<CatalogList> {
    let CatalogKind::Oracle(kind) = kind else {
        return Err(Error::Query(format!(
            "{kind:?} is not an Oracle catalog listing"
        )));
    };
    let schema = schema.to_string();
    connection
        .with_conn(move |raw| query_schema(raw, &schema, kind))
        .await
}

fn query_global(raw: &oracledb::Connection, kind: OracleCatalog) -> Result<CatalogList> {
    match kind {
        OracleCatalog::GlobalTypes => try_queries(
            raw,
            &[(
                "SELECT type_name, typecode FROM all_types \
                 WHERE owner IS NULL ORDER BY type_name",
                2,
                false,
            )],
            &[],
        ),
        OracleCatalog::PublicSynonyms => try_queries(
            raw,
            &[
                (
                    "SELECT synonym_name, table_owner, table_name FROM all_synonyms \
                     WHERE owner = 'PUBLIC' ORDER BY synonym_name",
                    3,
                    false,
                ),
                (
                    "SELECT synonym_name, table_owner, table_name FROM dba_synonyms \
                     WHERE owner = 'PUBLIC' ORDER BY synonym_name",
                    3,
                    false,
                ),
            ],
            &[],
        ),
        OracleCatalog::PublicDatabaseLinks => try_queries(
            raw,
            &[
                (
                    "SELECT db_link, username, host FROM all_db_links \
                     WHERE owner = 'PUBLIC' ORDER BY db_link",
                    3,
                    false,
                ),
                (
                    "SELECT db_link, username, host FROM dba_db_links \
                     WHERE owner = 'PUBLIC' ORDER BY db_link",
                    3,
                    false,
                ),
            ],
            &[],
        ),
        OracleCatalog::UserRecycleBin => try_queries(
            raw,
            &[(
                "SELECT original_name, object_name, type, \
                        TO_CHAR(droptime, 'YYYY-MM-DD HH24:MI:SS') \
                 FROM user_recyclebin ORDER BY droptime DESC",
                4,
                false,
            )],
            &[],
        ),
        OracleCatalog::Tablespaces => try_queries(
            raw,
            &[
                (
                    "SELECT tablespace_name, status, contents FROM user_tablespaces \
                     ORDER BY tablespace_name",
                    3,
                    false,
                ),
                (
                    "SELECT tablespace_name, status, contents FROM dba_tablespaces \
                     ORDER BY tablespace_name",
                    3,
                    false,
                ),
            ],
            &[],
        ),
        OracleCatalog::Users => try_queries(
            raw,
            &[
                (
                    "SELECT username, account_status, default_tablespace, profile \
                     FROM dba_users ORDER BY username",
                    4,
                    false,
                ),
                (
                    "SELECT username, CAST(NULL AS VARCHAR2(32)), \
                            CAST(NULL AS VARCHAR2(32)), CAST(NULL AS VARCHAR2(32)) \
                     FROM all_users ORDER BY username",
                    4,
                    false,
                ),
            ],
            &[],
        ),
        OracleCatalog::Roles => try_queries(
            raw,
            &[
                ("SELECT role FROM dba_roles ORDER BY role", 1, false),
                ("SELECT role FROM all_roles ORDER BY role", 1, false),
                ("SELECT role FROM session_roles ORDER BY role", 1, false),
            ],
            &[],
        ),
        OracleCatalog::Profiles => try_queries(
            raw,
            &[
                (
                    "SELECT DISTINCT profile FROM dba_profiles ORDER BY profile",
                    1,
                    false,
                ),
                (
                    "SELECT DISTINCT profile FROM dba_users ORDER BY profile",
                    1,
                    false,
                ),
            ],
            &[],
        ),
        other => Err(Error::Query(format!(
            "{other:?} is not a connection-level Oracle catalog"
        ))),
    }
}

fn query_schema(
    raw: &oracledb::Connection,
    schema: &str,
    kind: OracleCatalog,
) -> Result<CatalogList> {
    let binds = vec![schema.to_string()];
    match kind {
        OracleCatalog::MaterializedViews => try_queries(
            raw,
            &[(
                "SELECT mview_name, refresh_mode, refresh_method FROM all_mviews \
                 WHERE owner = :1 ORDER BY mview_name",
                3,
                true,
            )],
            &binds,
        ),
        OracleCatalog::Indexes => try_queries(
            raw,
            &[(
                "SELECT index_name, table_name, uniqueness, index_type FROM all_indexes \
                 WHERE owner = :1 ORDER BY index_name",
                4,
                true,
            )],
            &binds,
        ),
        OracleCatalog::Sequences => try_queries(
            raw,
            &[(
                "SELECT sequence_name, min_value, max_value, increment_by FROM all_sequences \
                 WHERE sequence_owner = :1 ORDER BY sequence_name",
                4,
                true,
            )],
            &binds,
        ),
        OracleCatalog::Queues => try_queries(
            raw,
            &[(
                "SELECT name, queue_table, queue_type FROM all_queues \
                 WHERE owner = :1 ORDER BY name",
                3,
                true,
            )],
            &binds,
        ),
        OracleCatalog::Types => try_queries(
            raw,
            &[(
                "SELECT type_name, typecode FROM all_types \
                 WHERE owner = :1 ORDER BY type_name",
                2,
                true,
            )],
            &binds,
        ),
        OracleCatalog::Packages => try_queries(
            raw,
            &[(
                "SELECT object_name, status FROM all_objects \
                 WHERE owner = :1 AND object_type = 'PACKAGE' ORDER BY object_name",
                2,
                true,
            )],
            &binds,
        ),
        OracleCatalog::Procedures => try_queries(
            raw,
            &[(
                "SELECT object_name, status FROM all_objects \
                 WHERE owner = :1 AND object_type = 'PROCEDURE' ORDER BY object_name",
                2,
                true,
            )],
            &binds,
        ),
        OracleCatalog::Functions => try_queries(
            raw,
            &[(
                "SELECT object_name, status FROM all_objects \
                 WHERE owner = :1 AND object_type = 'FUNCTION' ORDER BY object_name",
                2,
                true,
            )],
            &binds,
        ),
        OracleCatalog::Synonyms => try_queries(
            raw,
            &[(
                "SELECT synonym_name, table_owner, table_name FROM all_synonyms \
                 WHERE owner = :1 ORDER BY synonym_name",
                3,
                true,
            )],
            &binds,
        ),
        OracleCatalog::SchemaTriggers => try_queries(
            raw,
            &[(
                "SELECT trigger_name, trigger_type, status FROM all_triggers \
                 WHERE owner = :1 AND TRIM(base_object_type) IN ('DATABASE','SCHEMA') \
                 ORDER BY trigger_name",
                3,
                true,
            )],
            &binds,
        ),
        OracleCatalog::TableTriggers => try_queries(
            raw,
            &[(
                "SELECT trigger_name, table_name, status FROM all_triggers \
                 WHERE table_owner = :1 AND base_object_type = 'TABLE' \
                 ORDER BY trigger_name",
                3,
                true,
            )],
            &binds,
        ),
        OracleCatalog::DatabaseLinks => try_queries(
            raw,
            &[(
                "SELECT db_link, username, host FROM all_db_links \
                 WHERE owner = :1 ORDER BY db_link",
                3,
                true,
            )],
            &binds,
        ),
        OracleCatalog::JavaClasses => try_queries(
            raw,
            &[
                (
                    "SELECT name, kind, status FROM all_java_classes \
                     WHERE owner = :1 ORDER BY name",
                    3,
                    true,
                ),
                (
                    "SELECT object_name, object_type, status FROM all_objects \
                     WHERE owner = :1 AND object_type = 'JAVA CLASS' ORDER BY object_name",
                    3,
                    true,
                ),
            ],
            &binds,
        ),
        OracleCatalog::Jobs => try_queries(
            raw,
            &[(
                "SELECT job, schema_user, broken FROM all_jobs \
                 WHERE schema_user = :1 ORDER BY job",
                3,
                true,
            )],
            &binds,
        ),
        OracleCatalog::SchedulerJobs => try_queries(
            raw,
            &[(
                "SELECT job_name, job_type, enabled, state FROM all_scheduler_jobs \
                 WHERE owner = :1 ORDER BY job_name",
                4,
                true,
            )],
            &binds,
        ),
        OracleCatalog::SchedulerPrograms => try_queries(
            raw,
            &[(
                "SELECT program_name, program_type, enabled FROM all_scheduler_programs \
                 WHERE owner = :1 ORDER BY program_name",
                3,
                true,
            )],
            &binds,
        ),
        OracleCatalog::RecycleBin => try_queries(
            raw,
            &[
                (
                    "SELECT original_name, object_name, type, \
                            TO_CHAR(droptime, 'YYYY-MM-DD HH24:MI:SS') \
                     FROM dba_recyclebin WHERE owner = :1 ORDER BY droptime DESC",
                    4,
                    true,
                ),
                (
                    "SELECT original_name, object_name, type, \
                            TO_CHAR(droptime, 'YYYY-MM-DD HH24:MI:SS') \
                     FROM user_recyclebin ORDER BY droptime DESC",
                    4,
                    false,
                ),
            ],
            &binds,
        ),
        other => Err(Error::Query(format!(
            "{other:?} is not a schema-scoped Oracle catalog"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_text_leaves_nulls_empty_and_marks_booleans() {
        assert_eq!(cell_text(CellValue::Null), "");
        assert_eq!(cell_text(CellValue::Bool(true)), "✓");
        assert_eq!(cell_text(CellValue::Bool(false)), "—");
        assert_eq!(cell_text(CellValue::Int(42)), "42");
        assert_eq!(cell_text(CellValue::Text("SCOTT".into())), "SCOTT");
    }
}
