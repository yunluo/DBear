//! PostgreSQL complex-type metadata resolution ("Visualize complex columns").
//!
//! DBeaver expands arrays and composite records in the result grid by binding each attribute's
//! `DBPDataKind` (ARRAY / STRUCT) and its nested attributes. PostgreSQL stores that shape in
//! `pg_type` / `pg_attribute`, so the driver resolves it once per column set and attaches it to
//! [`dbear_core::ColumnInfo::complex`]; the cell values themselves stay the server's text output.

use std::collections::{HashMap, HashSet};

use dbear_core::{ColumnInfo, ComplexField, ComplexType};
use sqlx::{AssertSqlSafe, Row};

/// Maximum nesting depth followed while resolving a type graph (composite self-references through
/// arrays are legal in PostgreSQL and would otherwise loop forever).
const MAX_DEPTH: usize = 4;

#[derive(Clone, Debug)]
struct TypeRow {
    name: String,
    display: String,
    typtype: String,
    typcategory: String,
    typelem: i64,
    typrelid: i64,
    typbasetype: i64,
}

#[derive(Clone, Debug)]
struct AttrRow {
    name: String,
    data_type: String,
    type_oid: i64,
}

/// One column type's resolved metadata plus its `format_type` display name (used for unknown
/// custom result columns whose sqlx type name is `"?"`).
#[derive(Clone, Debug)]
pub(crate) struct ResolvedComplex {
    pub display: String,
    pub complex: Option<ComplexType>,
}

/// Resolve complex metadata for `oids` (best effort: catalog errors yield an empty map so grid
/// loading is never broken by missing metadata).
pub(crate) async fn resolve_types(
    connection: &mut sqlx::PgConnection,
    oids: &[i64],
) -> HashMap<i64, ResolvedComplex> {
    match try_resolve_types(connection, oids).await {
        Ok(map) => map,
        Err(_) => HashMap::new(),
    }
}

async fn try_resolve_types(
    connection: &mut sqlx::PgConnection,
    oids: &[i64],
) -> Result<HashMap<i64, ResolvedComplex>, sqlx::Error> {
    let mut rows: HashMap<i64, TypeRow> = HashMap::new();
    let mut attrs: HashMap<i64, Vec<AttrRow>> = HashMap::new();
    let mut queue: Vec<i64> = oids.to_vec();
    let mut visited: HashSet<i64> = HashSet::new();
    let mut iterations = 0usize;
    while !queue.is_empty() && iterations < 16 {
        iterations += 1;
        let batch: Vec<i64> = queue
            .drain(..)
            .filter(|oid| *oid > 0 && visited.insert(*oid))
            .collect();
        if batch.is_empty() {
            break;
        }
        let fetched = sqlx::query(AssertSqlSafe(
            "SELECT t.oid::int8, t.typname::text, format_type(t.oid, NULL), t.typtype::text, \
                    t.typcategory::text, t.typelem::int8, t.typrelid::int8, t.typbasetype::int8 \
             FROM pg_type t WHERE t.oid::int8 = ANY($1)"
                .to_string(),
        ))
        .bind(&batch)
        .fetch_all(&mut *connection)
        .await?;
        let mut new_oids = Vec::new();
        let mut relids = Vec::new();
        for row in fetched {
            let ty = TypeRow {
                name: row.try_get::<String, _>(1).unwrap_or_default(),
                display: row.try_get::<String, _>(2).unwrap_or_default(),
                typtype: row.try_get::<String, _>(3).unwrap_or_default(),
                typcategory: row.try_get::<String, _>(4).unwrap_or_default(),
                typelem: row.try_get::<i64, _>(5).unwrap_or(0),
                typrelid: row.try_get::<i64, _>(6).unwrap_or(0),
                typbasetype: row.try_get::<i64, _>(7).unwrap_or(0),
            };
            let oid = row.try_get::<i64, _>(0).unwrap_or(0);
            if is_array(&ty) {
                if ty.typelem != 0 {
                    new_oids.push(ty.typelem);
                }
            } else if ty.typtype == "c" && ty.typrelid != 0 {
                relids.push(ty.typrelid);
            } else if ty.typtype == "d" && ty.typbasetype != 0 {
                new_oids.push(ty.typbasetype);
            }
            rows.insert(oid, ty);
        }
        if !relids.is_empty() {
            let fetched = sqlx::query(AssertSqlSafe(
                "SELECT a.attrelid::int8, a.attname::text, \
                        format_type(a.atttypid, a.atttypmod), a.atttypid::int8 \
                 FROM pg_attribute a \
                 WHERE a.attrelid::int8 = ANY($1) AND a.attnum > 0 AND NOT a.attisdropped \
                 ORDER BY a.attrelid, a.attnum"
                    .to_string(),
            ))
            .bind(&relids)
            .fetch_all(&mut *connection)
            .await?;
            for row in fetched {
                let relid = row.try_get::<i64, _>(0).unwrap_or(0);
                let name = row.try_get::<String, _>(1).unwrap_or_default();
                let data_type = row.try_get::<String, _>(2).unwrap_or_default();
                let type_oid = row.try_get::<i64, _>(3).unwrap_or(0);
                if type_oid != 0 {
                    new_oids.push(type_oid);
                }
                attrs.entry(relid).or_default().push(AttrRow {
                    name,
                    data_type,
                    type_oid,
                });
            }
        }
        queue.extend(new_oids);
    }

    let mut resolved = HashMap::new();
    for &oid in oids {
        let Some(row) = rows.get(&oid) else {
            continue;
        };
        let mut visiting = HashSet::new();
        let complex = build_complex(oid, &rows, &attrs, 0, &mut visiting);
        resolved.insert(
            oid,
            ResolvedComplex {
                display: row.display.clone(),
                complex,
            },
        );
    }
    Ok(resolved)
}

/// Whether a `pg_type` row describes an array type. `typcategory = 'A'` is PostgreSQL's own
/// array classification (8.4+); the `_name` check catches older catalog shapes.
fn is_array(row: &TypeRow) -> bool {
    row.typcategory == "A" || (row.typelem != 0 && row.name.starts_with('_'))
}

fn build_complex(
    oid: i64,
    rows: &HashMap<i64, TypeRow>,
    attrs: &HashMap<i64, Vec<AttrRow>>,
    depth: usize,
    visiting: &mut HashSet<i64>,
) -> Option<ComplexType> {
    if depth > MAX_DEPTH || !visiting.insert(oid) {
        return None;
    }
    let result = (|| {
        let row = rows.get(&oid)?;
        if row.typtype == "d" {
            // A domain over an array/composite expands like its base type.
            return if row.typbasetype != 0 {
                build_complex(row.typbasetype, rows, attrs, depth + 1, visiting)
            } else {
                None
            };
        }
        if is_array(row) {
            let element = (row.typelem != 0)
                .then(|| build_complex(row.typelem, rows, attrs, depth + 1, visiting))
                .flatten()
                .map(Box::new);
            return Some(ComplexType::Array { element });
        }
        if row.typtype == "c" {
            let fields = attrs.get(&row.typrelid)?;
            return Some(ComplexType::Struct {
                fields: fields
                    .iter()
                    .map(|attr| ComplexField {
                        name: attr.name.clone(),
                        data_type: attr.data_type.clone(),
                        complex: (attr.type_oid != 0)
                            .then(|| build_complex(attr.type_oid, rows, attrs, depth + 1, visiting))
                            .flatten()
                            .map(Box::new),
                    })
                    .collect(),
            });
        }
        None
    })();
    visiting.remove(&oid);
    result
}

/// Attach resolved complex metadata to table columns. `candidates` are `(column index, type
/// oid)` pairs for columns whose `pg_type` row is an array, composite, or domain.
pub(crate) fn apply_resolved(
    columns: &mut [ColumnInfo],
    candidates: &[(usize, i64)],
    resolved: &HashMap<i64, ResolvedComplex>,
) {
    for &(index, oid) in candidates {
        let Some(complex) = resolved.get(&oid).and_then(|entry| entry.complex.clone()) else {
            continue;
        };
        if let Some(column) = columns.get_mut(index) {
            column.complex = Some(complex);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn type_row(
        name: &str,
        typtype: &str,
        typcategory: &str,
        typelem: i64,
        typrelid: i64,
        typbasetype: i64,
    ) -> TypeRow {
        TypeRow {
            name: name.to_string(),
            display: name.to_string(),
            typtype: typtype.to_string(),
            typcategory: typcategory.to_string(),
            typelem,
            typrelid,
            typbasetype,
        }
    }

    #[test]
    fn arrays_and_composites_resolve_recursively() {
        let mut rows = HashMap::new();
        rows.insert(100, type_row("_int4", "b", "A", 23, 0, 0));
        rows.insert(23, type_row("int4", "b", "N", 0, 0, 0));
        rows.insert(101, type_row("my_type", "c", "C", 0, 500, 0));
        rows.insert(102, type_row("_my_type", "b", "A", 101, 0, 0));
        rows.insert(103, type_row("my_domain", "d", "A", 0, 0, 102));
        let mut attrs = HashMap::new();
        attrs.insert(
            500,
            vec![
                AttrRow {
                    name: "id".to_string(),
                    data_type: "integer".to_string(),
                    type_oid: 23,
                },
                AttrRow {
                    name: "tags".to_string(),
                    data_type: "integer[]".to_string(),
                    type_oid: 100,
                },
            ],
        );

        let int_array = build_complex(100, &rows, &attrs, 0, &mut HashSet::new());
        assert_eq!(int_array, Some(ComplexType::Array { element: None }));
        let composite = build_complex(101, &rows, &attrs, 0, &mut HashSet::new()).unwrap();
        match composite {
            ComplexType::Struct { fields } => {
                assert_eq!(fields.len(), 2);
                assert_eq!(fields[0].name, "id");
                assert!(fields[0].complex.is_none());
                assert_eq!(fields[1].name, "tags");
                assert_eq!(
                    fields[1].complex.as_deref(),
                    Some(&ComplexType::Array { element: None })
                );
            }
            other => panic!("expected struct, got {other:?}"),
        }
        let array_of_composite = build_complex(102, &rows, &attrs, 0, &mut HashSet::new()).unwrap();
        match array_of_composite {
            ComplexType::Array {
                element: Some(element),
            } => {
                assert!(matches!(*element, ComplexType::Struct { .. }));
            }
            other => panic!("expected array of struct, got {other:?}"),
        }
        // A domain over an array expands like the base array.
        let domain = build_complex(103, &rows, &attrs, 0, &mut HashSet::new()).unwrap();
        assert!(matches!(domain, ComplexType::Array { .. }));
        // Scalar and unknown rows resolve to nothing.
        assert!(build_complex(23, &rows, &attrs, 0, &mut HashSet::new()).is_none());
        assert!(build_complex(999, &rows, &attrs, 0, &mut HashSet::new()).is_none());
    }

    #[test]
    fn cyclic_composites_stop_at_depth_limit() {
        let mut rows = HashMap::new();
        rows.insert(200, type_row("node", "c", "C", 0, 600, 0));
        rows.insert(201, type_row("_node", "b", "A", 200, 0, 0));
        let mut attrs = HashMap::new();
        attrs.insert(
            600,
            vec![AttrRow {
                name: "children".to_string(),
                data_type: "node[]".to_string(),
                type_oid: 201,
            }],
        );
        let resolved = build_complex(200, &rows, &attrs, 0, &mut HashSet::new()).unwrap();
        match resolved {
            ComplexType::Struct { fields } => {
                assert_eq!(fields.len(), 1);
                assert!(fields[0].complex.is_some());
            }
            other => panic!("expected struct, got {other:?}"),
        }
    }
}
