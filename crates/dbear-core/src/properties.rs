//! The table metadata behind the 属性 editor, mirroring DBeaver's table property pages.
//!
//! DBeaver reads a table's structure, dependencies, permissions and statistics from the server and
//! shows them as separate pages of one editor. [`TableProperties`] is that whole document; the app
//! renders each vector as one page, so a driver fills in only what its engine can report and leaves
//! the rest empty.

use crate::model::{TableSchema, TableStatus};

/// One column row of the 列 page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PropertyColumn {
    pub name: String,
    /// The column's ordinal position (`attnum` / `ORDINAL_POSITION`), starting at 1.
    pub ordinal: u32,
    pub data_type: String,
    /// `ALWAYS`, `BY DEFAULT` or empty. The 标识 column also treats a serial/auto-increment
    /// column as an identity, exactly as DBeaver does.
    pub identity: String,
    pub auto_increment: bool,
    pub collation: String,
    pub nullable: bool,
    pub default: String,
    pub comment: String,
}

/// One row of the 约束 page (primary/unique/check/exclude constraints; foreign keys have their own
/// page).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PropertyConstraint {
    pub name: String,
    pub owner: String,
    /// The constraint's kind as the server spells it: `PRIMARY KEY`, `UNIQUE`, `CHECK`, `EXCLUDE`.
    pub kind: String,
    /// The constraint's definition (columns or expression).
    pub expression: String,
    pub comment: String,
}

/// One row of the 外键 page, and of the 参考 page (the same shape, seen from the other side).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PropertyForeignKey {
    pub name: String,
    /// The owning table. Empty for the 外键 page, where it is the table being shown; the 参考
    /// page fills in the referencing table.
    pub owner: String,
    pub kind: String,
    /// The referenced unique/primary-key constraint (`train_courses_pkey`).
    pub referenced_constraint: String,
    /// The referenced table.
    pub referenced_entity: String,
    /// `SIMPLE`, `FULL`, `PARTIAL`.
    pub match_type: String,
    pub delete_rule: String,
    pub update_rule: String,
}

/// One column of an index, in index order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PropertyIndexColumn {
    pub name: String,
    /// Whether the column is sorted descending.
    pub descending: bool,
    /// The operator class, when the engine reports one.
    pub operator_class: String,
}

/// One row of the 索引 page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PropertyIndex {
    pub name: String,
    pub columns: Vec<PropertyIndexColumn>,
    pub table: String,
    pub unique: bool,
    /// Whether the index allows null values (when the engine reports it).
    pub nullable: Option<bool>,
    /// The index's `WHERE` predicate, empty for a plain index.
    pub predicate: String,
    /// The index's on-disk size, when the engine reports it.
    pub size_bytes: Option<u64>,
    /// `BTREE`, `HASH`, ... Empty when the engine has no access-method concept.
    pub method: String,
}

/// One row of the 依赖关系 page: an object the table depends on or contains.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PropertyDependency {
    pub name: String,
    /// `Attribute`, `Constraint`, `Primary Key`, `Foreign Key`, `Index`, `Sequence`, ...
    pub kind: String,
    /// The table the object belongs to, empty for the table's own attributes.
    pub table: String,
    pub schema: String,
    /// The referenced object, when the server reports one.
    pub object: String,
}

/// One row of the 分区 page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PropertyPartition {
    pub name: String,
    /// The partition or partitioned table this partition belongs to: the edited table for a
    /// top-level partition, a parent partition for a sub-partition. Empty when the server does not
    /// report the hierarchy (the page then leaves the 父表 cell blank).
    pub parent: String,
    pub object_id: String,
    pub owner: String,
    pub extra_options: String,
    pub description: String,
}

/// One row of the 触发器 page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PropertyTrigger {
    pub name: String,
    /// `BEFORE`, `AFTER`, `INSTEAD OF`.
    pub timing: String,
    /// `INSERT`, `UPDATE`, `DELETE`, `TRUNCATE` (the server's own spelling/combination).
    pub manipulation: String,
    /// `ROW` or `STATEMENT`.
    pub kind: String,
    pub columns: String,
    pub enabled: String,
    pub object_id: String,
    pub when_expression: String,
    pub function: String,
    pub description: String,
}

/// One row of the 规则 page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PropertyRule {
    pub name: String,
    pub object_id: String,
    /// `SELECT`, `UPDATE`, `INSERT`, `DELETE`.
    pub kind: String,
    pub enabled: String,
    pub instead: bool,
}

/// One row of the Policies page (row-level security policies).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PropertyPolicy {
    pub name: String,
    pub roles: String,
    /// `PERMISSIVE` or `RESTRICTIVE`.
    pub kind: String,
    /// `ALL`, `SELECT`, `INSERT`, `UPDATE`, `DELETE`.
    pub event: String,
    pub using: String,
    pub with_check: String,
}

/// One row of the Statistics page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TableStatistics {
    /// The planner's row estimate (`pg_class.reltuples`); negative means never analyzed.
    pub row_estimate: Option<i64>,
    /// The exact row count, when the engine reports one cheaply.
    pub row_count: Option<i64>,
    /// The total size in bytes, including indexes/TOAST.
    pub disk_space: Option<u64>,
    /// The main relation's size in bytes.
    pub relative_size: Option<u64>,
}

/// One grant shown by the 权限 page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TablePrivilege {
    /// The role (or user name) the privilege is granted to.
    pub grantee: String,
    pub privilege: String,
    /// `WITH GRANT OPTION`.
    pub grantable: bool,
    /// SQL Server's `WITH HIERARCHY OPTION`.
    pub hierarchy: bool,
}

/// One 权限-page action: grant or revoke one privilege type for one grantee.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrivilegeAction {
    Grant,
    Revoke,
}

/// The 属性 header form's editable fields, staged by the editor and applied with
/// [`Connection::save_table_properties`](crate::Connection::save_table_properties). `None`
/// fields are unchanged; `Some("")` resets description/tablespace to the server's default
/// (no comment / the database's default tablespace).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TablePropertyChanges {
    /// A rename target (the table's bare name, without its schema).
    pub name: Option<String>,
    pub description: Option<String>,
    pub tablespace: Option<String>,
    pub owner: Option<String>,
    pub row_level_security: Option<bool>,
}

/// Every table property page's data, in DBeaver's page order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TableProperties {
    pub name: String,
    pub schema: String,
    pub owner: String,
    pub tablespace: String,
    pub description: String,
    pub row_level_security: bool,
    pub partitioned: bool,
    pub partition_key: String,
    pub object_id: String,
    pub extra_options: String,
    /// The privilege types the engine can grant on this object; the 权限 page lists one
    /// checkbox row per entry. Empty when the engine has no grant model (the page then falls
    /// back to a read-only grant list).
    pub privilege_types: Vec<String>,
    pub columns: Vec<PropertyColumn>,
    pub constraints: Vec<PropertyConstraint>,
    pub foreign_keys: Vec<PropertyForeignKey>,
    pub indexes: Vec<PropertyIndex>,
    pub dependencies: Vec<PropertyDependency>,
    pub references: Vec<PropertyForeignKey>,
    pub partitions: Vec<PropertyPartition>,
    pub triggers: Vec<PropertyTrigger>,
    pub rules: Vec<PropertyRule>,
    pub policies: Vec<PropertyPolicy>,
    pub statistics: TableStatistics,
    pub privileges: Vec<TablePrivilege>,
}

impl TableProperties {
    /// Build the property pages from the generic [`TableSchema`] and [`TableStatus`] a driver
    /// already exposes. Engines with richer catalogs (PostgreSQL) override
    /// [`Connection::table_properties`](crate::Connection::table_properties); this fallback keeps
    /// the same pages populated (and hides nothing) everywhere else.
    pub fn from_schema(table: &str, schema: TableSchema, status: Option<TableStatus>) -> Self {
        let (schema_name, name) = match table.rsplit_once('.') {
            Some((schema, name)) => (schema.to_string(), name.to_string()),
            None => (String::new(), table.to_string()),
        };
        let columns = schema
            .columns
            .iter()
            .enumerate()
            .map(|(position, column)| PropertyColumn {
                name: column.name.clone(),
                ordinal: position as u32 + 1,
                data_type: column.data_type.clone(),
                identity: column.identity.clone(),
                auto_increment: column.auto_increment,
                collation: column.collation.clone(),
                nullable: column.nullable,
                default: column.default.clone(),
                comment: column.comment.clone(),
            })
            .collect::<Vec<_>>();

        let mut constraints = Vec::new();
        for index in schema.indexes.iter().filter(|index| index.primary) {
            constraints.push(PropertyConstraint {
                name: index.name.clone(),
                owner: name.clone(),
                kind: "PRIMARY KEY".to_string(),
                expression: String::new(),
                comment: String::new(),
            });
        }
        for key in &schema.unique_keys {
            constraints.push(PropertyConstraint {
                name: key.name.clone(),
                owner: name.clone(),
                kind: "UNIQUE".to_string(),
                expression: key.columns.join(", "),
                comment: String::new(),
            });
        }
        for check in &schema.checks {
            constraints.push(PropertyConstraint {
                name: check.name.clone(),
                owner: name.clone(),
                kind: "CHECK".to_string(),
                expression: check.expression.clone(),
                comment: String::new(),
            });
        }
        for exclude in &schema.excludes {
            constraints.push(PropertyConstraint {
                name: exclude.name.clone(),
                owner: name.clone(),
                kind: "EXCLUDE".to_string(),
                expression: exclude.definition.clone(),
                comment: exclude.comment.clone(),
            });
        }

        let foreign_keys = schema
            .foreign_keys
            .iter()
            .map(|key| PropertyForeignKey {
                name: key.name.clone(),
                owner: name.clone(),
                kind: "FOREIGN KEY".to_string(),
                referenced_constraint: String::new(),
                referenced_entity: key.referenced_table.clone(),
                match_type: "SIMPLE".to_string(),
                delete_rule: key.on_delete.clone(),
                update_rule: key.on_update.clone(),
            })
            .collect::<Vec<_>>();

        let indexes = schema
            .indexes
            .iter()
            .map(|index| PropertyIndex {
                name: index.name.clone(),
                columns: index
                    .columns
                    .iter()
                    .map(|column| PropertyIndexColumn {
                        name: column.name.clone(),
                        descending: column.descending,
                        operator_class: String::new(),
                    })
                    .collect(),
                table: name.clone(),
                unique: index.unique,
                nullable: None,
                predicate: String::new(),
                size_bytes: None,
                method: index.index_type.clone(),
            })
            .collect::<Vec<_>>();

        let mut dependencies = columns
            .iter()
            .map(|column| PropertyDependency {
                name: column.name.clone(),
                kind: "Attribute".to_string(),
                ..Default::default()
            })
            .collect::<Vec<_>>();
        for constraint in &constraints {
            dependencies.push(PropertyDependency {
                name: constraint.name.clone(),
                kind: constraint.kind.clone(),
                table: name.clone(),
                schema: schema_name.clone(),
                object: String::new(),
            });
        }
        for index in &indexes {
            dependencies.push(PropertyDependency {
                name: index.name.clone(),
                kind: "Index".to_string(),
                table: name.clone(),
                schema: schema_name.clone(),
                object: String::new(),
            });
        }

        let triggers = schema
            .triggers
            .iter()
            .map(|trigger| PropertyTrigger {
                name: trigger.name.clone(),
                timing: trigger.timing.clone(),
                manipulation: trigger.event.clone(),
                kind: String::new(),
                columns: String::new(),
                enabled: String::new(),
                object_id: String::new(),
                when_expression: String::new(),
                function: trigger.statement.clone(),
                description: String::new(),
            })
            .collect::<Vec<_>>();

        let rules = schema
            .rules
            .iter()
            .map(|rule| PropertyRule {
                name: rule.name.clone(),
                object_id: String::new(),
                kind: String::new(),
                enabled: String::new(),
                instead: false,
            })
            .collect::<Vec<_>>();

        let mut extra_options = Vec::new();
        for value in [
            &schema.options.engine,
            &schema.options.charset,
            &schema.options.collation,
        ] {
            if !value.is_empty() {
                extra_options.push(value.clone());
            }
        }
        if !schema.options.auto_increment.is_empty() {
            extra_options.push(format!("AUTO_INCREMENT={}", schema.options.auto_increment));
        }

        let status = status.unwrap_or_default();
        let disk_space = match (status.data_length, status.index_length) {
            (Some(data), Some(index)) => Some(data + index),
            (Some(data), None) => Some(data),
            (None, Some(index)) => Some(index),
            (None, None) => None,
        };

        Self {
            name,
            schema: schema_name,
            owner: String::new(),
            tablespace: String::new(),
            description: schema.options.comment.clone(),
            row_level_security: false,
            partitioned: !schema.partitioning.trim().is_empty(),
            partition_key: schema.partitioning.clone(),
            object_id: String::new(),
            extra_options: extra_options.join(", "),
            privilege_types: Vec::new(),
            columns,
            constraints,
            foreign_keys,
            indexes,
            dependencies,
            references: Vec::new(),
            partitions: Vec::new(),
            triggers,
            rules,
            policies: Vec::new(),
            statistics: TableStatistics {
                row_estimate: status.rows.map(|rows| rows as i64),
                row_count: None,
                disk_space,
                relative_size: status.data_length,
            },
            privileges: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        CheckDef, ColumnDef, ForeignKeyDef, IndexColumnDef, IndexDef, TableOptions, TriggerDef,
        UniqueKeyDef,
    };

    #[test]
    fn generic_properties_mirror_the_table_schema() {
        let schema = TableSchema {
            columns: vec![ColumnDef {
                name: "id".into(),
                data_type: "integer".into(),
                nullable: false,
                default: "1".into(),
                auto_increment: true,
                identity: "ALWAYS".into(),
                collation: "C".into(),
                comment: "key".into(),
                ..Default::default()
            }],
            indexes: vec![IndexDef {
                name: "child_pkey".into(),
                columns: vec![IndexColumnDef {
                    name: "id".into(),
                    ..Default::default()
                }],
                unique: true,
                primary: true,
                index_type: "BTREE".into(),
                ..Default::default()
            }],
            unique_keys: vec![UniqueKeyDef {
                name: "child_name_key".into(),
                columns: vec!["name".into()],
            }],
            checks: vec![CheckDef {
                name: "child_check".into(),
                expression: "id > 0".into(),
            }],
            foreign_keys: vec![ForeignKeyDef {
                name: "child_parent_fkey".into(),
                referenced_table: "parent".into(),
                on_delete: "CASCADE".into(),
                ..Default::default()
            }],
            triggers: vec![TriggerDef {
                name: "child_trg".into(),
                timing: "BEFORE".into(),
                event: "UPDATE".into(),
                statement: "touch()".into(),
            }],
            partitioning: "PARTITION BY RANGE (id)".into(),
            options: TableOptions {
                comment: "demo".into(),
                engine: "InnoDB".into(),
                charset: "utf8mb4".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let status = TableStatus {
            rows: Some(5),
            data_length: Some(1024),
            index_length: Some(512),
            ..Default::default()
        };
        let properties = TableProperties::from_schema("public.child", schema, Some(status));

        assert_eq!(properties.name, "child");
        assert_eq!(properties.schema, "public");
        assert_eq!(properties.description, "demo");
        assert!(properties.partitioned);
        assert_eq!(properties.columns[0].identity, "ALWAYS");
        assert_eq!(properties.columns[0].collation, "C");
        assert_eq!(properties.constraints.len(), 3);
        assert_eq!(properties.foreign_keys[0].referenced_entity, "parent");
        assert_eq!(properties.indexes[0].method, "BTREE");
        assert_eq!(properties.triggers[0].manipulation, "UPDATE");
        assert_eq!(properties.statistics.row_estimate, Some(5));
        assert_eq!(properties.statistics.disk_space, Some(1536));
        assert!(!properties.dependencies.is_empty());
        assert!(properties.extra_options.contains("InnoDB"));
    }
}
