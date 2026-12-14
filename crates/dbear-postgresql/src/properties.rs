//! Table properties for the 属性 editor. This mirrors DBeaver's PostgreSQL table pages: the header
//! form, columns, constraints, foreign keys, indexes, dependencies, references, partitions,
//! triggers, rules, row-level-security policies, statistics and grants.

use dbear_core::properties::{
    PrivilegeAction, PropertyColumn, PropertyConstraint, PropertyDependency, PropertyForeignKey,
    PropertyIndex, PropertyIndexColumn, PropertyPartition, PropertyPolicy, PropertyRule,
    PropertyTrigger, TablePrivilege, TableProperties, TablePropertyChanges, TableStatistics,
};
use dbear_core::{Error, Result};
use sqlx::{AssertSqlSafe, Row};

use crate::connection::{PostgresConnection, map_query_error};

/// The table's own `pg_class` row plus the header form's fields.
struct Header {
    oid: i64,
    schema: String,
    name: String,
    owner: String,
    tablespace: String,
    description: String,
    row_level_security: bool,
    partitioned: bool,
    partition_key: String,
    extra_options: String,
    row_estimate: i64,
    total_size: u64,
    relation_size: u64,
}

pub(crate) async fn table_properties(
    connection: &PostgresConnection,
    database: &str,
    table: &str,
) -> Result<TableProperties> {
    let (schema, bare) = connection.resolve_object(database, table).await?;
    let pool = connection.pool_for(database).await?;

    let header_row = sqlx::query(
        "SELECT c.oid::bigint, n.nspname, c.relname, pg_get_userbyid(c.relowner), \
                COALESCE(ts.spcname, ''), \
                COALESCE(obj_description(c.oid, 'pg_class'), ''), \
                c.relrowsecurity, c.relkind = 'p', \
                COALESCE(pg_get_partkeydef(c.oid), ''), \
                COALESCE(array_to_string(c.reloptions, ', '), ''), \
                c.reltuples::bigint, \
                pg_total_relation_size(c.oid)::bigint, \
                pg_relation_size(c.oid)::bigint \
         FROM pg_class c \
         JOIN pg_namespace n ON n.oid = c.relnamespace \
         LEFT JOIN pg_tablespace ts ON ts.oid = c.reltablespace \
         WHERE n.nspname = $1 AND c.relname = $2",
    )
    .bind(&schema)
    .bind(&bare)
    .fetch_optional(&pool)
    .await
    .map_err(map_query_error)?
    .ok_or_else(|| Error::Query(format!("table {schema}.{bare} not found")))?;

    let header = Header {
        oid: header_row.try_get(0).unwrap_or_default(),
        schema: header_row.try_get(1).unwrap_or_default(),
        name: header_row.try_get(2).unwrap_or_default(),
        owner: header_row.try_get(3).unwrap_or_default(),
        tablespace: header_row.try_get(4).unwrap_or_default(),
        description: header_row.try_get(5).unwrap_or_default(),
        row_level_security: header_row.try_get(6).unwrap_or_default(),
        partitioned: header_row.try_get(7).unwrap_or_default(),
        partition_key: header_row.try_get(8).unwrap_or_default(),
        extra_options: header_row.try_get(9).unwrap_or_default(),
        row_estimate: header_row.try_get(10).unwrap_or_default(),
        total_size: header_row.try_get::<i64, _>(11).unwrap_or_default().max(0) as u64,
        relation_size: header_row.try_get::<i64, _>(12).unwrap_or_default().max(0) as u64,
    };

    let columns = load_columns(connection, &pool, &schema, &bare).await?;
    let constraints = load_constraints(&pool, header.oid, &header.name).await?;
    let foreign_keys = load_foreign_keys(&pool, header.oid, &header.name).await?;
    let references = load_references(&pool, header.oid).await?;
    let indexes = load_indexes(&pool, &schema, &bare).await?;
    let dependencies = load_dependencies(&pool, &header, &columns, &constraints, &indexes).await?;
    let partitions = load_partitions(&pool, header.oid).await?;
    let triggers = load_triggers(&pool, header.oid).await?;
    let rules = load_rules(&pool, header.oid).await?;
    let policies = load_policies(connection, &pool, header.oid).await?;
    let privileges = load_privileges(&pool, &schema, &bare).await?;

    Ok(TableProperties {
        name: header.name,
        schema: header.schema,
        owner: header.owner,
        tablespace: header.tablespace,
        description: header.description,
        row_level_security: header.row_level_security,
        partitioned: header.partitioned,
        partition_key: header.partition_key,
        object_id: header.oid.to_string(),
        extra_options: header.extra_options,
        privilege_types: TABLE_PRIVILEGE_TYPES
            .iter()
            .map(|name| (*name).to_string())
            .collect(),
        columns,
        constraints,
        foreign_keys,
        indexes,
        dependencies,
        references,
        partitions,
        triggers,
        rules,
        policies,
        statistics: TableStatistics {
            row_estimate: Some(header.row_estimate),
            row_count: None,
            disk_space: Some(header.total_size),
            relative_size: Some(header.relation_size),
        },
        privileges,
    })
}

async fn load_columns(
    connection: &PostgresConnection,
    pool: &sqlx::PgPool,
    schema: &str,
    table: &str,
) -> Result<Vec<PropertyColumn>> {
    let identity = if connection.catalog_features().identity {
        "COALESCE(a.attidentity::text, '')"
    } else {
        "''::text"
    };
    let rows = sqlx::query(AssertSqlSafe(format!(
        "SELECT a.attname, a.attnum::int, format_type(a.atttypid, a.atttypmod), \
                {identity}, NOT a.attnotnull, \
                COALESCE(col.collname, ''), \
                COALESCE(pg_get_expr(d.adbin, d.adrelid), ''), \
                COALESCE(col_description(a.attrelid, a.attnum), '') \
         FROM pg_attribute a \
         JOIN pg_class c ON c.oid = a.attrelid \
         JOIN pg_namespace n ON n.oid = c.relnamespace \
         LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
         LEFT JOIN pg_collation col ON col.oid = a.attcollation AND a.attcollation <> 0 \
         WHERE n.nspname = $1 AND c.relname = $2 \
           AND a.attnum > 0 AND NOT a.attisdropped \
         ORDER BY a.attnum"
    )))
    .bind(schema)
    .bind(table)
    .fetch_all(pool)
    .await
    .map_err(map_query_error)?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let identity: String = row.try_get(3).unwrap_or_default();
            let default: String = row.try_get(6).unwrap_or_default();
            PropertyColumn {
                name: row.try_get(0).unwrap_or_default(),
                ordinal: row.try_get::<i32, _>(1).unwrap_or_default().max(0) as u32,
                data_type: row.try_get(2).unwrap_or_default(),
                identity,
                auto_increment: default
                    .trim_start()
                    .to_ascii_lowercase()
                    .starts_with("nextval("),
                collation: row.try_get(5).unwrap_or_default(),
                nullable: row.try_get(4).unwrap_or_default(),
                default,
                comment: row.try_get(7).unwrap_or_default(),
            }
        })
        .collect())
}

async fn load_constraints(
    pool: &sqlx::PgPool,
    oid: i64,
    owner: &str,
) -> Result<Vec<PropertyConstraint>> {
    let rows = sqlx::query(
        "SELECT con.conname, con.contype::text, pg_get_constraintdef(con.oid, true), \
                COALESCE(obj_description(con.oid, 'pg_constraint'), '') \
         FROM pg_constraint con \
         WHERE con.conrelid = $1 AND con.contype IN ('p', 'u', 'c', 'x') \
         ORDER BY con.contype, con.conname",
    )
    .bind(oid)
    .fetch_all(pool)
    .await
    .map_err(map_query_error)?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let kind = row.try_get::<String, _>(1).unwrap_or_default();
            PropertyConstraint {
                name: row.try_get(0).unwrap_or_default(),
                owner: owner.to_string(),
                kind: match kind.as_str() {
                    "p" => "PRIMARY KEY".to_string(),
                    "u" => "UNIQUE".to_string(),
                    "c" => "CHECK".to_string(),
                    "x" => "EXCLUDE".to_string(),
                    other => other.to_string(),
                },
                expression: if kind == "p" || kind == "u" {
                    String::new()
                } else {
                    row.try_get(2).unwrap_or_default()
                },
                comment: row.try_get(3).unwrap_or_default(),
            }
        })
        .collect())
}

async fn load_foreign_keys(
    pool: &sqlx::PgPool,
    oid: i64,
    owner: &str,
) -> Result<Vec<PropertyForeignKey>> {
    let rows = sqlx::query(
        "SELECT con.conname, \
                COALESCE((SELECT rc.conname FROM pg_constraint rc \
                          WHERE rc.conrelid = con.confrelid AND rc.contype IN ('p', 'u') \
                            AND rc.conkey = con.confkey LIMIT 1), ''), \
                rc.relname, \
                CASE con.confmatchtype WHEN 'f' THEN 'FULL' WHEN 'p' THEN 'PARTIAL' ELSE 'SIMPLE' END, \
                CASE con.confdeltype WHEN 'c' THEN 'CASCADE' WHEN 'n' THEN 'SET NULL' \
                     WHEN 'd' THEN 'SET DEFAULT' WHEN 'r' THEN 'RESTRICT' ELSE 'NO ACTION' END, \
                CASE con.confupdtype WHEN 'c' THEN 'CASCADE' WHEN 'n' THEN 'SET NULL' \
                     WHEN 'd' THEN 'SET DEFAULT' WHEN 'r' THEN 'RESTRICT' ELSE 'NO ACTION' END \
         FROM pg_constraint con \
         JOIN pg_class rc ON rc.oid = con.confrelid \
         WHERE con.conrelid = $1 AND con.contype = 'f' \
         ORDER BY con.conname",
    )
    .bind(oid)
    .fetch_all(pool)
    .await
    .map_err(map_query_error)?;
    Ok(rows
        .into_iter()
        .map(|row| PropertyForeignKey {
            name: row.try_get(0).unwrap_or_default(),
            owner: owner.to_string(),
            kind: "FOREIGN KEY".to_string(),
            referenced_constraint: row.try_get(1).unwrap_or_default(),
            referenced_entity: row.try_get(2).unwrap_or_default(),
            match_type: row.try_get(3).unwrap_or_default(),
            delete_rule: row.try_get(4).unwrap_or_default(),
            update_rule: row.try_get(5).unwrap_or_default(),
        })
        .collect())
}

async fn load_references(pool: &sqlx::PgPool, oid: i64) -> Result<Vec<PropertyForeignKey>> {
    let rows = sqlx::query(
        "SELECT con.conname, owner.relname, \
                COALESCE((SELECT rc.conname FROM pg_constraint rc \
                          WHERE rc.conrelid = con.confrelid AND rc.contype IN ('p', 'u') \
                            AND rc.conkey = con.confkey LIMIT 1), ''), \
                this.relname, \
                CASE con.confmatchtype WHEN 'f' THEN 'FULL' WHEN 'p' THEN 'PARTIAL' ELSE 'SIMPLE' END, \
                CASE con.confdeltype WHEN 'c' THEN 'CASCADE' WHEN 'n' THEN 'SET NULL' \
                     WHEN 'd' THEN 'SET DEFAULT' WHEN 'r' THEN 'RESTRICT' ELSE 'NO ACTION' END, \
                CASE con.confupdtype WHEN 'c' THEN 'CASCADE' WHEN 'n' THEN 'SET NULL' \
                     WHEN 'd' THEN 'SET DEFAULT' WHEN 'r' THEN 'RESTRICT' ELSE 'NO ACTION' END \
         FROM pg_constraint con \
         JOIN pg_class owner ON owner.oid = con.conrelid \
         JOIN pg_class this ON this.oid = con.confrelid \
         WHERE con.confrelid = $1 AND con.contype = 'f' \
         ORDER BY owner.relname, con.conname",
    )
    .bind(oid)
    .fetch_all(pool)
    .await
    .map_err(map_query_error)?;
    Ok(rows
        .into_iter()
        .map(|row| PropertyForeignKey {
            name: row.try_get(0).unwrap_or_default(),
            owner: row.try_get(1).unwrap_or_default(),
            kind: "FOREIGN KEY".to_string(),
            referenced_constraint: row.try_get(2).unwrap_or_default(),
            referenced_entity: row.try_get(3).unwrap_or_default(),
            match_type: row.try_get(4).unwrap_or_default(),
            delete_rule: row.try_get(5).unwrap_or_default(),
            update_rule: row.try_get(6).unwrap_or_default(),
        })
        .collect())
}

async fn load_indexes(
    pool: &sqlx::PgPool,
    schema: &str,
    table: &str,
) -> Result<Vec<PropertyIndex>> {
    let rows = sqlx::query(
        "SELECT i.relname, t.relname, ix.indisunique, COALESCE(am.amname, ''), \
                COALESCE(pg_get_expr(ix.indpred, ix.indrelid), ''), \
                pg_relation_size(ix.indexrelid)::bigint, \
                k.ord, \
                COALESCE(pg_get_indexdef(ix.indexrelid, k.ord, true), ''), \
                (ix.indoption[k.ord - 1] & 1) = 1 AS descending, \
                COALESCE(opc.opcname, ''), \
                CASE WHEN ix.indkey[k.ord - 1] > 0 THEN NOT a.attnotnull ELSE NULL END AS nullable \
         FROM pg_index ix \
         JOIN pg_class i ON i.oid = ix.indexrelid \
         JOIN pg_class t ON t.oid = ix.indrelid \
         JOIN pg_namespace n ON n.oid = t.relnamespace \
         LEFT JOIN pg_am am ON am.oid = i.relam \
         CROSS JOIN generate_series(1, ix.indnatts) AS k(ord) \
         LEFT JOIN pg_opclass opc ON opc.oid = ix.indclass[k.ord - 1] \
         LEFT JOIN pg_attribute a ON a.attrelid = t.oid AND a.attnum = ix.indkey[k.ord - 1] \
         WHERE n.nspname = $1 AND t.relname = $2 \
         ORDER BY i.relname, k.ord",
    )
    .bind(schema)
    .bind(table)
    .fetch_all(pool)
    .await
    .map_err(map_query_error)?;

    let mut indexes: Vec<PropertyIndex> = Vec::new();
    for row in rows {
        let name: String = row.try_get(0).unwrap_or_default();
        let column = PropertyIndexColumn {
            name: row.try_get(7).unwrap_or_default(),
            descending: row.try_get(8).unwrap_or(false),
            operator_class: row.try_get(9).unwrap_or_default(),
        };
        match indexes.iter_mut().find(|index| index.name == name) {
            Some(index) => index.columns.push(column),
            None => indexes.push(PropertyIndex {
                name,
                columns: vec![column],
                table: row.try_get(1).unwrap_or_default(),
                unique: row.try_get(2).unwrap_or(false),
                nullable: row.try_get(10).ok(),
                predicate: row.try_get(4).unwrap_or_default(),
                size_bytes: row.try_get::<i64, _>(5).ok().map(|size| size.max(0) as u64),
                method: row.try_get(3).unwrap_or_default(),
            }),
        }
    }
    Ok(indexes)
}

async fn load_dependencies(
    pool: &sqlx::PgPool,
    header: &Header,
    columns: &[PropertyColumn],
    constraints: &[PropertyConstraint],
    indexes: &[PropertyIndex],
) -> Result<Vec<PropertyDependency>> {
    let mut rows = Vec::new();
    for column in columns {
        rows.push(PropertyDependency {
            name: column.name.clone(),
            kind: "Attribute".to_string(),
            ..Default::default()
        });
    }
    for constraint in constraints {
        rows.push(PropertyDependency {
            name: constraint.name.clone(),
            kind: constraint.kind.clone(),
            table: header.name.clone(),
            schema: header.schema.clone(),
            object: String::new(),
        });
    }
    for index in indexes {
        rows.push(PropertyDependency {
            name: index.name.clone(),
            kind: "Index".to_string(),
            table: header.name.clone(),
            schema: header.schema.clone(),
            object: String::new(),
        });
    }

    // PostgreSQL 18 models `NOT NULL` constraints as `pg_constraint` rows; DBeaver lists them
    // among the table's dependencies (they are not part of its 约束 page).
    let not_null_rows = sqlx::query(
        "SELECT conname FROM pg_constraint WHERE conrelid = $1 AND contype = 'n' \
         ORDER BY conname",
    )
    .bind(header.oid)
    .fetch_all(pool)
    .await
    .map_err(map_query_error)?;
    for row in not_null_rows {
        rows.push(PropertyDependency {
            name: row.try_get(0).unwrap_or_default(),
            kind: "Constraint".to_string(),
            table: header.name.clone(),
            schema: header.schema.clone(),
            object: String::new(),
        });
    }

    // Sequences owned by the table's columns, and the table's TOAST relation.
    let sequence_rows = sqlx::query(
        "SELECT seq.relname \
         FROM pg_depend d \
         JOIN pg_class seq ON seq.oid = d.objid AND seq.relkind = 'S' \
         WHERE d.refobjid = $1 AND d.refclassid = 'pg_class'::regclass \
           AND d.deptype IN ('a', 'i') \
         ORDER BY seq.relname",
    )
    .bind(header.oid)
    .fetch_all(pool)
    .await
    .map_err(map_query_error)?;
    for row in sequence_rows {
        rows.push(PropertyDependency {
            name: row.try_get(0).unwrap_or_default(),
            kind: "Sequence".to_string(),
            table: header.name.clone(),
            schema: header.schema.clone(),
            object: header.name.clone(),
        });
    }

    let toast_rows = sqlx::query(
        "SELECT tn.nspname, tc.relname \
         FROM pg_class c \
         JOIN pg_class tc ON tc.oid = c.reltoastrelid \
         JOIN pg_namespace tn ON tn.oid = tc.relnamespace \
         WHERE c.oid = $1 AND c.reltoastrelid <> 0",
    )
    .bind(header.oid)
    .fetch_all(pool)
    .await
    .map_err(map_query_error)?;
    for row in toast_rows {
        rows.push(PropertyDependency {
            name: row.try_get(1).unwrap_or_default(),
            kind: "TOAST".to_string(),
            table: String::new(),
            schema: row.try_get(0).unwrap_or_default(),
            object: String::new(),
        });
    }
    Ok(rows)
}

async fn load_partitions(pool: &sqlx::PgPool, oid: i64) -> Result<Vec<PropertyPartition>> {
    // Every descendant partition, depth first: a partition immediately followed by its own
    // sub-partitions. A multi-level partitioned table must list them all, not just its direct
    // children (DBeaver's navigator nests them the same way).
    let rows = sqlx::query(
        "WITH RECURSIVE tree AS ( \
             SELECT child.oid, child.relname, pg_get_userbyid(child.relowner) AS owner, \
                    COALESCE(array_to_string(child.reloptions, ', '), '') AS options, \
                    COALESCE(obj_description(child.oid, 'pg_class'), '') AS description, \
                    parent.relname AS parent_name, \
                    ARRAY[child.relname] AS path \
             FROM pg_inherits i \
             JOIN pg_class child ON child.oid = i.inhrelid \
             JOIN pg_class parent ON parent.oid = i.inhparent \
             WHERE i.inhparent = $1 \
           UNION ALL \
             SELECT child.oid, child.relname, pg_get_userbyid(child.relowner), \
                    COALESCE(array_to_string(child.reloptions, ', '), ''), \
                    COALESCE(obj_description(child.oid, 'pg_class'), ''), \
                    parent.relname, \
                    tree.path || child.relname \
             FROM tree \
             JOIN pg_inherits i ON i.inhparent = tree.oid \
             JOIN pg_class child ON child.oid = i.inhrelid \
             JOIN pg_class parent ON parent.oid = i.inhparent \
         ) \
         SELECT relname, oid::text, owner, options, description, parent_name \
         FROM tree ORDER BY path",
    )
    .bind(oid)
    .fetch_all(pool)
    .await
    .map_err(map_query_error)?;
    Ok(rows
        .into_iter()
        .map(|row| PropertyPartition {
            name: row.try_get(0).unwrap_or_default(),
            parent: row.try_get(5).unwrap_or_default(),
            object_id: row.try_get(1).unwrap_or_default(),
            owner: row.try_get(2).unwrap_or_default(),
            extra_options: row.try_get(3).unwrap_or_default(),
            description: row.try_get(4).unwrap_or_default(),
        })
        .collect())
}

async fn load_triggers(pool: &sqlx::PgPool, oid: i64) -> Result<Vec<PropertyTrigger>> {
    let rows = sqlx::query(
        "SELECT t.tgname, t.tgtype::int, COALESCE(t.tgenabled::text, ''), t.oid::text, \
                COALESCE(pg_get_triggerdef(t.oid), ''), p.proname, \
                COALESCE(obj_description(t.oid, 'pg_trigger'), ''), \
                COALESCE(cols.cols, '') \
         FROM pg_trigger t \
         JOIN pg_proc p ON p.oid = t.tgfoid \
         LEFT JOIN LATERAL ( \
             SELECT string_agg(a.attname, ', ' ORDER BY k.ord) AS cols \
             FROM unnest(t.tgattr::smallint[]) WITH ORDINALITY AS k(attnum, ord) \
             JOIN pg_attribute a ON a.attrelid = t.tgrelid AND a.attnum = k.attnum \
         ) cols ON true \
         WHERE t.tgrelid = $1 AND NOT t.tgisinternal \
         ORDER BY t.tgname",
    )
    .bind(oid)
    .fetch_all(pool)
    .await
    .map_err(map_query_error)?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let tgtype: i32 = row.try_get(1).unwrap_or_default();
            let kind = if tgtype & 1 != 0 { "ROW" } else { "STATEMENT" };
            let timing = if tgtype & 64 != 0 {
                "INSTEAD OF"
            } else if tgtype & 2 != 0 {
                "BEFORE"
            } else {
                "AFTER"
            };
            let mut events = Vec::new();
            if tgtype & 4 != 0 {
                events.push("INSERT");
            }
            if tgtype & 8 != 0 {
                events.push("DELETE");
            }
            if tgtype & 16 != 0 {
                events.push("UPDATE");
            }
            if tgtype & 32 != 0 {
                events.push("TRUNCATE");
            }
            PropertyTrigger {
                name: row.try_get(0).unwrap_or_default(),
                timing: timing.to_string(),
                manipulation: events.join(", "),
                kind: kind.to_string(),
                columns: row.try_get(7).unwrap_or_default(),
                enabled: row.try_get(2).unwrap_or_default(),
                object_id: row.try_get(3).unwrap_or_default(),
                when_expression: trigger_when_expression(
                    &row.try_get::<String, _>(4).unwrap_or_default(),
                ),
                function: row.try_get(5).unwrap_or_default(),
                description: row.try_get(6).unwrap_or_default(),
            }
        })
        .collect())
}

/// The `WHEN (...)` part of `pg_get_triggerdef`. `pg_get_expr` cannot deparse a trigger's WHEN
/// expression because it references both `OLD` and `NEW`, so the definition is parsed instead.
fn trigger_when_expression(definition: &str) -> String {
    definition
        .split_once(" WHEN ")
        .and_then(|(_, rest)| rest.rsplit_once(" EXECUTE "))
        .map(|(when, _)| when.trim().to_string())
        .unwrap_or_default()
}

async fn load_rules(pool: &sqlx::PgPool, oid: i64) -> Result<Vec<PropertyRule>> {
    let rows = sqlx::query(
        "SELECT r.rulename, r.oid::text, r.ev_type::text, COALESCE(r.ev_enabled::text, ''), \
                r.is_instead \
         FROM pg_rewrite r \
         WHERE r.ev_class = $1 AND r.rulename <> '_RETURN' \
         ORDER BY r.rulename",
    )
    .bind(oid)
    .fetch_all(pool)
    .await
    .map_err(map_query_error)?;
    Ok(rows
        .into_iter()
        .map(|row| PropertyRule {
            name: row.try_get(0).unwrap_or_default(),
            object_id: row.try_get(1).unwrap_or_default(),
            kind: match row.try_get::<String, _>(2).unwrap_or_default().as_str() {
                "1" => "SELECT",
                "2" => "UPDATE",
                "3" => "INSERT",
                "4" => "DELETE",
                _ => "",
            }
            .to_string(),
            enabled: row.try_get(3).unwrap_or_default(),
            instead: row.try_get(4).unwrap_or(false),
        })
        .collect())
}

async fn load_policies(
    connection: &PostgresConnection,
    pool: &sqlx::PgPool,
    oid: i64,
) -> Result<Vec<PropertyPolicy>> {
    // `pg_policy` exists since 9.5; `polpermissive` since 10. A pre-10 server has no permissive
    // column, so report no policies rather than failing the whole page.
    if !connection.catalog_features().identity {
        return Ok(Vec::new());
    }
    let rows = sqlx::query(
        "SELECT pol.polname, pol.polpermissive, pol.polcmd::text, \
                COALESCE(pg_get_expr(pol.polqual, pol.polrelid), ''), \
                COALESCE(pg_get_expr(pol.polwithcheck, pol.polrelid), ''), \
                COALESCE((SELECT string_agg(CASE WHEN r = 0 THEN 'PUBLIC' ELSE pg_get_userbyid(r) END, \
                                                   ', ' ORDER BY r) \
                          FROM unnest(pol.polroles) AS r), '') \
         FROM pg_policy pol \
         WHERE pol.polrelid = $1 \
         ORDER BY pol.polname",
    )
    .bind(oid)
    .fetch_all(pool)
    .await
    .map_err(map_query_error)?;
    Ok(rows
        .into_iter()
        .map(|row| PropertyPolicy {
            name: row.try_get(0).unwrap_or_default(),
            roles: row.try_get(5).unwrap_or_default(),
            kind: if row.try_get::<bool, _>(1).unwrap_or(false) {
                "PERMISSIVE".to_string()
            } else {
                "RESTRICTIVE".to_string()
            },
            event: match row.try_get::<String, _>(2).unwrap_or_default().as_str() {
                "r" => "SELECT",
                "a" => "INSERT",
                "w" => "UPDATE",
                "d" => "DELETE",
                _ => "ALL",
            }
            .to_string(),
            using: row.try_get(3).unwrap_or_default(),
            with_check: row.try_get(4).unwrap_or_default(),
        })
        .collect())
}

async fn load_privileges(
    pool: &sqlx::PgPool,
    schema: &str,
    table: &str,
) -> Result<Vec<TablePrivilege>> {
    let rows = sqlx::query(
        "SELECT grantee, privilege_type, is_grantable = 'YES' \
         FROM information_schema.table_privileges \
         WHERE table_schema = $1 AND table_name = $2 \
         ORDER BY grantee, privilege_type",
    )
    .bind(schema)
    .bind(table)
    .fetch_all(pool)
    .await
    .map_err(map_query_error)?;
    Ok(rows
        .into_iter()
        .map(|row| TablePrivilege {
            grantee: row.try_get(0).unwrap_or_default(),
            privilege: row.try_get(1).unwrap_or_default(),
            grantable: row.try_get(2).unwrap_or(false),
            hierarchy: false,
        })
        .collect())
}

/// The privilege types PostgreSQL can grant on a table (the `GRANT` set for relations), in the
/// order DBeaver lists them.
pub(crate) const TABLE_PRIVILEGE_TYPES: [&str; 7] = [
    "SELECT",
    "INSERT",
    "UPDATE",
    "DELETE",
    "TRUNCATE",
    "REFERENCES",
    "TRIGGER",
];

/// The statements the header form's save runs, in execution order: comment, owner, tablespace and
/// row-level security first (they address the table's current name), a rename last. An empty
/// description becomes `IS NULL`; an empty tablespace resets to `pg_default`.
fn table_property_statements(
    schema: &str,
    table: &str,
    changes: &TablePropertyChanges,
) -> Vec<String> {
    let qualified = crate::helpers::qualify(schema, table);
    let mut statements = Vec::new();
    if let Some(description) = &changes.description {
        let literal = if description.is_empty() {
            "NULL".to_string()
        } else {
            crate::helpers::quote_literal(description)
        };
        statements.push(format!("COMMENT ON TABLE {qualified} IS {literal}"));
    }
    if let Some(owner) = changes.owner.as_deref().filter(|owner| !owner.is_empty()) {
        statements.push(format!(
            "ALTER TABLE {qualified} OWNER TO {}",
            crate::helpers::quote_identifier(owner)
        ));
    }
    if let Some(tablespace) = &changes.tablespace {
        let target = if tablespace.is_empty() {
            "pg_default"
        } else {
            tablespace.as_str()
        };
        statements.push(format!(
            "ALTER TABLE {qualified} SET TABLESPACE {}",
            crate::helpers::quote_identifier(target)
        ));
    }
    if let Some(row_level_security) = changes.row_level_security {
        statements.push(format!(
            "ALTER TABLE {qualified} {} ROW LEVEL SECURITY",
            if row_level_security {
                "ENABLE"
            } else {
                "DISABLE"
            }
        ));
    }
    if let Some(name) = changes
        .name
        .as_deref()
        .filter(|name| !name.is_empty() && *name != table)
    {
        statements.push(format!(
            "ALTER TABLE {qualified} RENAME TO {}",
            crate::helpers::quote_identifier(name)
        ));
    }
    statements
}

/// The `GRANT`/`REVOKE` statements one 权限-page gesture runs: one batched statement per action
/// kind, like DBeaver's save. Revoking a privilege also drops its `GRANT OPTION`, which is the
/// statement's own semantics.
fn privilege_statements(
    schema: &str,
    table: &str,
    grantee: &str,
    actions: &[(PrivilegeAction, &str)],
) -> Vec<String> {
    if actions.is_empty() {
        return Vec::new();
    }
    let qualified = crate::helpers::qualify(schema, table);
    // `PUBLIC` is PostgreSQL's pseudo-role for every user; quoting it would name a literal role
    // called `PUBLIC` (and normally fail), so it stays unquoted.
    let target = if grantee == "PUBLIC" {
        "PUBLIC".to_string()
    } else {
        crate::helpers::quote_identifier(grantee)
    };
    let mut granted = Vec::new();
    let mut revoked = Vec::new();
    for (action, privilege) in actions {
        match action {
            PrivilegeAction::Grant => granted.push(*privilege),
            PrivilegeAction::Revoke => revoked.push(*privilege),
        }
    }
    let mut statements = Vec::new();
    if !granted.is_empty() {
        statements.push(format!(
            "GRANT {} ON TABLE {qualified} TO {target}",
            granted.join(", ")
        ));
    }
    if !revoked.is_empty() {
        statements.push(format!(
            "REVOKE {} ON TABLE {qualified} FROM {target}",
            revoked.join(", ")
        ));
    }
    statements
}

/// Apply the 属性 header form's edits. Statements run one by one and the first failure surfaces
/// (earlier statements stay applied — the same semantics as DBeaver's save).
pub(crate) async fn save_table_properties(
    connection: &PostgresConnection,
    database: &str,
    schema: &str,
    table: &str,
    changes: &TablePropertyChanges,
) -> Result<()> {
    let statements = table_property_statements(schema, table, changes);
    if statements.is_empty() {
        return Ok(());
    }
    run_statements(connection, database, &statements).await
}

/// Grant/revoke the 权限 page's checked privileges for one role.
pub(crate) async fn apply_table_privileges(
    connection: &PostgresConnection,
    database: &str,
    schema: &str,
    table: &str,
    grantee: &str,
    actions: &[(PrivilegeAction, &str)],
) -> Result<()> {
    let statements = privilege_statements(schema, table, grantee, actions);
    if statements.is_empty() {
        return Ok(());
    }
    run_statements(connection, database, &statements).await
}

/// Run the statements one by one over the database's pool, via the text protocol (DDL and
/// `GRANT` need no server-side preparation).
async fn run_statements(
    connection: &PostgresConnection,
    database: &str,
    statements: &[String],
) -> Result<()> {
    let pool = connection.pool_for(database).await?;
    for statement in statements {
        sqlx::raw_sql(AssertSqlSafe(statement.clone()))
            .execute(&pool)
            .await
            .map_err(map_query_error)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trigger_when_clause_is_read_from_its_definition() {
        let definition = "CREATE TRIGGER trg BEFORE UPDATE ON public.t FOR EACH ROW \
                          WHEN ((old.name IS DISTINCT FROM new.name)) \
                          EXECUTE FUNCTION touch()";
        assert_eq!(
            trigger_when_expression(definition),
            "((old.name IS DISTINCT FROM new.name))"
        );
        // A trigger without WHEN has none.
        assert_eq!(
            trigger_when_expression(
                "CREATE TRIGGER trg AFTER INSERT ON public.t FOR EACH ROW EXECUTE FUNCTION touch()"
            ),
            ""
        );
    }

    #[test]
    fn header_edits_run_before_the_rename_and_quote_their_targets() {
        let changes = TablePropertyChanges {
            name: Some("orders2".into()),
            description: Some("客户订单".into()),
            tablespace: Some(String::new()),
            owner: Some("app_role".into()),
            row_level_security: Some(true),
        };
        assert_eq!(
            table_property_statements("public", "orders", &changes),
            vec![
                "COMMENT ON TABLE \"public\".\"orders\" IS '客户订单'",
                "ALTER TABLE \"public\".\"orders\" OWNER TO \"app_role\"",
                "ALTER TABLE \"public\".\"orders\" SET TABLESPACE \"pg_default\"",
                "ALTER TABLE \"public\".\"orders\" ENABLE ROW LEVEL SECURITY",
                "ALTER TABLE \"public\".\"orders\" RENAME TO \"orders2\"",
            ]
        );
        // An empty description clears the comment; a same-name or empty rename is skipped.
        let changes = TablePropertyChanges {
            description: Some(String::new()),
            name: Some("orders".into()),
            ..Default::default()
        };
        assert_eq!(
            table_property_statements("public", "orders", &changes),
            vec!["COMMENT ON TABLE \"public\".\"orders\" IS NULL"]
        );
        assert!(table_property_statements("public", "orders", &Default::default()).is_empty());
    }

    #[test]
    fn privilege_edits_batch_into_one_statement_per_action() {
        let actions = [
            (PrivilegeAction::Grant, "SELECT"),
            (PrivilegeAction::Grant, "INSERT"),
            (PrivilegeAction::Revoke, "DELETE"),
        ];
        assert_eq!(
            privilege_statements("public", "orders", "app_role", &actions),
            vec![
                "GRANT SELECT, INSERT ON TABLE \"public\".\"orders\" TO \"app_role\"",
                "REVOKE DELETE ON TABLE \"public\".\"orders\" FROM \"app_role\"",
            ]
        );
        assert!(privilege_statements("public", "orders", "app_role", &[]).is_empty());
        assert_eq!(
            privilege_statements(
                "public",
                "orders",
                "PUBLIC",
                &[(PrivilegeAction::Grant, "SELECT")]
            ),
            vec!["GRANT SELECT ON TABLE \"public\".\"orders\" TO PUBLIC"]
        );
    }
}
