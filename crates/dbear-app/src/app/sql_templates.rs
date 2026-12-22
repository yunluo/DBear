//! DBeaver SQL templates (Preferences → Editors → SQL Editor → Templates).
//!
//! Mirrors DBeaver 26.0.2's `SQLTemplateStore` / `SQLTemplatesRegistry` / `SQLTemplateStore`
//! defaults (`templates/default-templates.xml`, `oracle-templates.xml`) and the Eclipse JFace
//! template variable resolvers (`SQLEntityResolver`, `SQLContainerResolver`,
//! `SQLAttributeResolver`, `SQLDataTypeResolver`). Built-in templates live here; the user's
//! additions, overrides and deleted built-ins are persisted in `settings.json`
//! (`SqlTemplateSettings`). The editor inserts expanded templates through the content-assist
//! popup ("Complete template name", Ctrl+Alt+Space), matching `SQLCompletionProcessor
//! .makeTemplateProposals`.

use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};

use dbear_config::{SqlTemplate, SqlTemplateSettings};

use super::sql_completion::{CompletionCatalog, CompletionScope};

/// One built-in template (DBeaver's `default-templates.xml` / `oracle-templates.xml`).
struct BuiltinTemplate {
    id: &'static str,
    name: &'static str,
    context: &'static str,
    description_key: &'static str,
    pattern: &'static str,
    auto_insert: bool,
}

const BUILTINS: &[BuiltinTemplate] = &[
    BuiltinTemplate {
        id: "org.jkiss.dbeaver.templates.scount",
        name: "scount",
        context: "sql",
        description_key: "sql_template.builtin.scount",
        pattern: "select count(*) from ${table};",
        auto_insert: true,
    },
    BuiltinTemplate {
        id: "org.jkiss.dbeaver.templates.swhere",
        name: "swhere",
        context: "sql",
        description_key: "sql_template.builtin.swhere",
        pattern: "select * from ${table} where ${column}='${value}';",
        auto_insert: true,
    },
    BuiltinTemplate {
        id: "org.jkiss.dbeaver.templates.scgb",
        name: "scgb",
        context: "sql",
        description_key: "sql_template.builtin.scgb",
        pattern: "select ${col:column(table)},count(*)\n    from ${table} t group by ${col};",
        auto_insert: true,
    },
    BuiltinTemplate {
        id: "org.jkiss.dbeaver.templates.scob",
        name: "sob",
        context: "sql",
        description_key: "sql_template.builtin.sob",
        pattern: "select * from ${table} t order by ${column};",
        auto_insert: true,
    },
    BuiltinTemplate {
        id: "org.jkiss.dbeaver.templates.sf",
        name: "sf",
        context: "sql",
        description_key: "sql_template.builtin.sf",
        pattern: "select * from ${table};",
        auto_insert: true,
    },
    BuiltinTemplate {
        id: "org.jkiss.dbeaver.templates.curtime",
        name: "curtime",
        context: "sql_oracle",
        description_key: "sql_template.builtin.curtime",
        pattern: "select current_timestamp from dual;",
        auto_insert: true,
    },
];

/// The context type ids the template editor offers, in DBeaver's order: the generic SQL context
/// and the engines DBear ships (DBeaver's `SQLContextTypeProvider.getTypeId`).
pub(super) const TEMPLATE_CONTEXT_OPTIONS: &[(&str, &str)] = &[
    ("sql", "SQL"),
    ("sql_postgresql", "PostgreSQL"),
    ("sql_mysql", "MySQL"),
    ("sql_sqlserver", "SQL Server"),
    ("sql_sqlite", "SQLite"),
    ("sql_oracle", "Oracle"),
];

fn provider_for_dialect(dialect: dbear_core::DriverDialect) -> &'static str {
    use dbear_core::DriverDialect;
    match dialect {
        DriverDialect::Postgres => "postgresql",
        DriverDialect::Mysql => "mysql",
        DriverDialect::SqlServer => "sqlserver",
        DriverDialect::Sqlite => "sqlite",
        DriverDialect::Oracle => "oracle",
        DriverDialect::Generic => "",
    }
}

/// Whether a template's context fits an editor on `dialect`: `sql` fits every SQL editor and
/// `sql_<provider>` (or a driver-level `sql_<provider>_<driver>`) fits that engine
/// (DBeaver `SQLEditorUtils.isTemplateContextFitsEditorContext`).
pub(super) fn template_matches_dialect(context: &str, dialect: dbear_core::DriverDialect) -> bool {
    let context = context.trim();
    if context.is_empty() || context.eq_ignore_ascii_case("sql") {
        return true;
    }
    let provider = provider_for_dialect(dialect);
    if provider.is_empty() {
        return false;
    }
    let expected = format!("sql_{provider}");
    let lower = context.to_ascii_lowercase();
    lower == expected || lower.starts_with(&format!("{expected}_"))
}

fn builtin_templates() -> Vec<SqlTemplate> {
    BUILTINS
        .iter()
        .map(|builtin| SqlTemplate {
            id: builtin.id.to_string(),
            name: builtin.name.to_string(),
            context: builtin.context.to_string(),
            description: t!(builtin.description_key).to_string(),
            pattern: builtin.pattern.to_string(),
            auto_insert: builtin.auto_insert,
        })
        .collect()
}

/// Whether `id` is one of the built-in templates.
pub(super) fn is_builtin_id(id: &str) -> bool {
    BUILTINS.iter().any(|builtin| builtin.id == id)
}

/// The templates currently active: built-ins (minus removed ones, with user overrides applied)
/// followed by custom templates, in the order DBeaver's template store lists them.
pub(super) fn effective_templates(settings: &SqlTemplateSettings) -> Vec<SqlTemplate> {
    let mut result = Vec::new();
    let custom_by_id = |id: &str| settings.custom.iter().find(|template| template.id == id);
    for builtin in builtin_templates() {
        if let Some(overridden) = custom_by_id(&builtin.id) {
            result.push(overridden.clone());
        } else if !settings
            .removed
            .iter()
            .any(|removed| removed == &builtin.id)
        {
            result.push(builtin);
        }
    }
    for custom in &settings.custom {
        if !is_builtin_id(&custom.id) {
            result.push(custom.clone());
        }
    }
    result
}

/// Validate the staged templates (non-empty unique names, non-empty patterns). Returns a
/// user-facing message (locale already applied) when invalid.
pub(super) fn validate_templates(settings: &SqlTemplateSettings) -> Option<String> {
    let templates = effective_templates(settings);
    let mut seen: Vec<(String, String)> = Vec::with_capacity(templates.len());
    for template in &templates {
        let name = template.name.trim();
        if name.is_empty() {
            return Some(t!("sql_template.error_empty_name").to_string());
        }
        if template.pattern.trim().is_empty() {
            return Some(t!("sql_template.error_empty_pattern", name = name).to_string());
        }
        let lower = name.to_lowercase();
        if let Some((_, existing)) = seen.iter().find(|(key, _)| key == &lower) {
            return Some(
                t!(
                    "sql_template.error_duplicate_name",
                    name = existing,
                    other = name
                )
                .to_string(),
            );
        }
        seen.push((lower, name.to_string()));
    }
    None
}

/// Store an edited/new template in the staged settings. Editing a built-in template writes an
/// override with the built-in's id; a custom template updates its own entry.
pub(super) fn store_template(settings: &mut SqlTemplateSettings, template: SqlTemplate) {
    if let Some(existing) = settings
        .custom
        .iter_mut()
        .find(|existing| existing.id == template.id)
    {
        *existing = template;
    } else {
        settings.custom.push(template);
    }
}

/// Delete a template from the staged settings: built-ins become tombstones (restorable by 恢复默认),
/// custom templates are removed.
pub(super) fn delete_template(settings: &mut SqlTemplateSettings, id: &str) {
    settings.custom.retain(|template| template.id != id);
    if is_builtin_id(id) && !settings.removed.iter().any(|removed| removed == id) {
        settings.removed.push(id.to_string());
    }
}

/// Create a blank custom template with a fresh id and unique default name.
pub(super) fn new_custom_template(settings: &SqlTemplateSettings) -> SqlTemplate {
    let mut serial = settings.custom.len() + 1;
    let id = loop {
        let candidate = format!("dbear.templates.custom.{serial}");
        if settings
            .custom
            .iter()
            .all(|template| template.id != candidate)
        {
            break candidate;
        }
        serial += 1;
    };
    let effective = effective_templates(settings);
    let mut number = 1;
    let name = loop {
        let candidate = format!("template{number}");
        if effective
            .iter()
            .all(|template| !template.name.eq_ignore_ascii_case(&candidate))
        {
            break candidate;
        }
        number += 1;
    };
    SqlTemplate {
        id,
        name,
        context: "sql".to_string(),
        description: String::new(),
        pattern: String::new(),
        auto_insert: true,
    }
}

/// The shared template snapshot and the one-shot "assist templates" request flag. The completion
/// provider reads the snapshot; the editor's template command sets the flag before asking the
/// inner editor to show its completion menu.
pub(crate) struct SqlTemplateSource {
    templates: RwLock<Vec<SqlTemplate>>,
    assist_only: AtomicBool,
}

impl SqlTemplateSource {
    pub(crate) fn new(settings: &SqlTemplateSettings) -> Self {
        Self {
            templates: RwLock::new(effective_templates(settings)),
            assist_only: AtomicBool::new(false),
        }
    }

    pub(crate) fn replace(&self, settings: &SqlTemplateSettings) {
        if let Ok(mut templates) = self.templates.write() {
            *templates = effective_templates(settings);
        }
    }

    pub(crate) fn request_assist(&self) {
        self.assist_only.store(true, Ordering::SeqCst);
    }

    pub(crate) fn take_assist(&self) -> bool {
        self.assist_only.swap(false, Ordering::SeqCst)
    }

    /// Drop a request that never reached the provider (e.g. the completion popup was already
    /// open), so a later Ctrl+Space is not mistaken for a template-assist command.
    pub(crate) fn cancel_assist(&self) {
        self.assist_only.store(false, Ordering::SeqCst);
    }

    pub(super) fn snapshot(&self) -> Vec<SqlTemplate> {
        self.templates
            .read()
            .map(|templates| templates.clone())
            .unwrap_or_default()
    }
}

/// A parsed template variable: `${name}` or `${name:type(args)}` (Eclipse JFace template syntax;
/// DBeaver's default templates use `${table}`, `${column}`, `${value}` and
/// `${col:column(table)}`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct VariableSpec {
    name: String,
    kind: String,
    args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    Literal(String),
    Variable(VariableSpec),
}

fn parse_template(pattern: &str) -> Vec<Segment> {
    let mut segments = Vec::new();
    let mut literal = String::new();
    let mut rest = pattern;
    while let Some(start) = rest.find("${") {
        literal.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else {
            literal.push_str(&rest[start..]);
            rest = "";
            break;
        };
        let inner = &after[..end];
        if let Some(spec) = parse_variable(inner) {
            if !literal.is_empty() {
                segments.push(Segment::Literal(std::mem::take(&mut literal)));
            }
            segments.push(Segment::Variable(spec));
        } else {
            literal.push_str(&rest[start..start + 2 + end + 1]);
        }
        rest = &after[end + 1..];
    }
    literal.push_str(rest);
    if !literal.is_empty() {
        segments.push(Segment::Literal(literal));
    }
    segments
}

fn parse_variable(inner: &str) -> Option<VariableSpec> {
    let (name, type_spec) = match inner.split_once(':') {
        Some((name, type_spec)) => (name.trim(), Some(type_spec.trim())),
        None => (inner.trim(), None),
    };
    if name.is_empty()
        || !name
            .chars()
            .all(|character| character.is_alphanumeric() || character == '_')
    {
        return None;
    }
    let (kind, args) = match type_spec {
        Some(spec) if !spec.is_empty() => {
            if let Some(open) = spec.find('(') {
                let kind = spec[..open].trim().to_string();
                let args_text = spec[open + 1..]
                    .trim_end()
                    .strip_suffix(')')
                    .unwrap_or(&spec[open + 1..]);
                let args = args_text
                    .split(',')
                    .map(|arg| arg.trim().to_string())
                    .filter(|arg| !arg.is_empty())
                    .collect();
                (kind, args)
            } else {
                (spec.to_string(), Vec::new())
            }
        }
        _ => (name.to_string(), Vec::new()),
    };
    if kind.is_empty() {
        return None;
    }
    Some(VariableSpec {
        name: name.to_string(),
        kind,
        args,
    })
}

/// A table entry from the completion catalog.
struct CatalogTable<'a> {
    database: &'a str,
    key: &'a str,
}

fn catalog_tables_for_scope<'a>(
    catalog: &'a CompletionCatalog,
    scope: &CompletionScope,
) -> Vec<CatalogTable<'a>> {
    let Some(connection) = scope.connection_index else {
        return Vec::new();
    };
    let mut tables = Vec::new();
    for ((conn, database), names) in &catalog.tables {
        if *conn != connection {
            continue;
        }
        if let Some(scope_database) = &scope.database
            && !database.eq_ignore_ascii_case(scope_database)
        {
            continue;
        }
        for name in names {
            if scope.supports_schemas
                && let Some(schema) = &scope.schema
                && !name_in_schema(name, schema)
            {
                continue;
            }
            tables.push(CatalogTable {
                database: database.as_str(),
                key: name.as_str(),
            });
        }
    }
    tables.sort_by(|left, right| left.key.to_lowercase().cmp(&right.key.to_lowercase()));
    tables
}

fn name_in_schema(name: &str, schema: &str) -> bool {
    name.split_once('.').is_some_and(|(prefix, object)| {
        !prefix.is_empty() && !object.is_empty() && prefix.eq_ignore_ascii_case(schema)
    })
}

/// The table name offered to the template: the bare name when the catalog key carries the
/// selected schema prefix, otherwise the catalog key (DBeaver's resolver returns
/// `DBSEntity.getName()` from the selected container).
fn template_table_name(key: &str, scope: &CompletionScope) -> String {
    if scope.supports_schemas
        && let Some(schema) = &scope.schema
        && let Some((prefix, object)) = key.split_once('.')
        && prefix.eq_ignore_ascii_case(schema)
    {
        return object.to_string();
    }
    key.to_string()
}

/// Schema candidates from the catalog's `schema.table` keys (or the selected schema).
fn schema_candidates(tables: &[CatalogTable<'_>], scope: &CompletionScope) -> Vec<String> {
    let mut schemas: Vec<String> = tables
        .iter()
        .filter_map(|table| {
            table.key.split_once('.').and_then(|(prefix, object)| {
                (!prefix.is_empty() && !object.is_empty()).then(|| prefix.to_string())
            })
        })
        .collect();
    if let Some(schema) = &scope.schema {
        schemas.push(schema.clone());
    }
    schemas.sort_by(|left, right| left.to_lowercase().cmp(&right.to_lowercase()));
    schemas.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
    schemas
}

fn catalog_candidates(tables: &[CatalogTable<'_>], scope: &CompletionScope) -> Vec<String> {
    let mut databases: Vec<String> = tables
        .iter()
        .map(|table| table.database.to_string())
        .collect();
    if let Some(database) = &scope.database {
        databases.push(database.clone());
    }
    databases.sort_by(|left, right| left.to_lowercase().cmp(&right.to_lowercase()));
    databases.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
    databases
}

fn type_candidates(dialect: dbear_core::DriverDialect) -> Vec<String> {
    use dbear_core::DriverDialect;
    let types: &[&str] = match dialect {
        DriverDialect::Mysql => &[
            "int", "bigint", "smallint", "decimal", "double", "varchar", "text", "datetime",
            "date", "time", "boolean",
        ],
        DriverDialect::SqlServer => &[
            "int", "bigint", "smallint", "decimal", "float", "nvarchar", "varchar", "datetime",
            "date", "time", "bit",
        ],
        DriverDialect::Sqlite => &["integer", "real", "text", "blob", "numeric"],
        DriverDialect::Oracle => &[
            "number",
            "varchar2",
            "nvarchar2",
            "char",
            "clob",
            "date",
            "timestamp",
            "binary_float",
        ],
        DriverDialect::Postgres => &[
            "integer",
            "bigint",
            "smallint",
            "numeric",
            "double precision",
            "varchar",
            "text",
            "boolean",
            "date",
            "time",
            "timestamp",
        ],
        DriverDialect::Generic => &[
            "integer",
            "bigint",
            "numeric",
            "varchar",
            "text",
            "date",
            "timestamp",
            "boolean",
        ],
    };
    types.iter().map(|name| name.to_string()).collect()
}

fn find_table<'a>(
    tables: &'a [CatalogTable<'a>],
    scope: &CompletionScope,
    chosen: &str,
) -> Option<&'a CatalogTable<'a>> {
    tables.iter().find(|table| {
        table.key.eq_ignore_ascii_case(chosen)
            || template_table_name(table.key, scope).eq_ignore_ascii_case(chosen)
    })
}

fn column_candidates(
    catalog: &CompletionCatalog,
    scope: &CompletionScope,
    tables: &[CatalogTable<'_>],
    table_name: &str,
) -> Vec<String> {
    let Some(connection) = scope.connection_index else {
        return Vec::new();
    };
    let Some(table) = find_table(tables, scope, table_name) else {
        return Vec::new();
    };
    catalog
        .columns
        .get(&(
            connection,
            table.database.to_string(),
            table.key.to_string(),
        ))
        .map(|columns| columns.iter().map(|(name, _, _)| name.clone()).collect())
        .unwrap_or_default()
}

/// Expand a template pattern like DBeaver's `SQLContext.evaluate`: resolve the known SQL
/// variables from the completion catalog/scope (tables, schemas, catalog, columns, data types)
/// and the Eclipse global variables (`${cursor}`, `${selection}`, `${date}`, ...), with the
/// first candidate as the value. Unknown variables keep their name as the value (DBeaver's
/// unresolved template variable).
pub(super) fn expand_template(
    pattern: &str,
    catalog: &CompletionCatalog,
    scope: &CompletionScope,
    selection: &str,
) -> TemplateExpansion {
    let now = chrono::Local::now().naive_local();
    let user = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "user".to_string());
    expand_template_at(pattern, catalog, scope, selection, now, &user)
}

pub(super) fn expand_template_at(
    pattern: &str,
    catalog: &CompletionCatalog,
    scope: &CompletionScope,
    selection: &str,
    now: chrono::NaiveDateTime,
    user: &str,
) -> TemplateExpansion {
    let segments = parse_template(pattern);
    let tables = catalog_tables_for_scope(catalog, scope);
    let schemas = schema_candidates(&tables, scope);
    let catalogs = catalog_candidates(&tables, scope);
    let types = type_candidates(scope.dialect);

    let mut resolved: Vec<(String, String)> = Vec::new();
    let resolve_scalar = |spec: &VariableSpec,
                          resolved: &[(String, String)],
                          tables: &[CatalogTable<'_>]|
     -> String {
        let value = match spec.kind.as_str() {
            "table" => tables
                .first()
                .map(|table| template_table_name(table.key, scope))
                .unwrap_or_else(|| "table".to_string()),
            "schema" => schemas
                .first()
                .cloned()
                .unwrap_or_else(|| "schema".to_string()),
            "catalog" => catalogs
                .first()
                .cloned()
                .unwrap_or_else(|| "catalog".to_string()),
            "type" => types.first().cloned().unwrap_or_else(|| "type".to_string()),
            "cursor" => String::new(),
            "selection" | "word_selection" | "line_selection" => selection.to_string(),
            "dollar" => "$".to_string(),
            "date" => now.format("%Y-%m-%d").to_string(),
            "year" => now.format("%Y").to_string(),
            "time" => now.format("%H:%M:%S").to_string(),
            "user" => user.to_string(),
            _ => spec.name.clone(),
        };
        let _ = resolved;
        value
    };

    // Resolve the table/schema/catalog variables first so column resolvers can see the table
    // value whether `${table}` appeared before or after `${column}` (DBeaver's scgb template
    // puts `${col:column(table)}` before `${table}`).
    let mut first_pass: Vec<(String, String)> = Vec::new();
    for segment in &segments {
        let Segment::Variable(spec) = segment else {
            continue;
        };
        if first_pass.iter().any(|(name, _)| name == &spec.name) {
            continue;
        }
        let value = resolve_scalar(spec, &first_pass, &tables);
        first_pass.push((spec.name.clone(), value));
    }
    for segment in &segments {
        let Segment::Variable(spec) = segment else {
            continue;
        };
        if resolved.iter().any(|(name, _)| name == &spec.name) {
            continue;
        }
        let value = match spec.kind.as_str() {
            "column" => {
                let table_name = spec
                    .args
                    .first()
                    .and_then(|arg| {
                        first_pass
                            .iter()
                            .find(|(name, _)| name == arg)
                            .map(|(_, value)| value.clone())
                    })
                    .or_else(|| {
                        first_pass
                            .iter()
                            .find(|(name, _)| name == "table")
                            .map(|(_, value)| value.clone())
                    });
                let columns = table_name
                    .as_deref()
                    .map(|name| column_candidates(catalog, scope, &tables, name))
                    .unwrap_or_default();
                columns
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "column".to_string())
            }
            _ => first_pass
                .iter()
                .find(|(name, _)| name == &spec.name)
                .map(|(_, value)| value.clone())
                .unwrap_or_else(|| resolve_scalar(spec, &resolved, &tables)),
        };
        resolved.push((spec.name.clone(), value));
    }

    let mut text = String::new();
    let mut cursor = None;
    for segment in &segments {
        match segment {
            Segment::Literal(literal) => text.push_str(literal),
            Segment::Variable(spec) => {
                if spec.kind == "cursor" {
                    cursor = Some(text.len());
                    continue;
                }
                if let Some((_, value)) = resolved.iter().find(|(name, _)| name == &spec.name) {
                    text.push_str(value);
                }
            }
        }
    }
    TemplateExpansion {
        cursor: cursor.unwrap_or(text.len()),
        text,
    }
}

/// The outcome of expanding a template: the SQL text and the `${cursor}` byte offset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TemplateExpansion {
    pub text: String,
    pub cursor: usize,
}

/// Sort key matching DBeaver's `templateProposals.sort(Comparator.comparing(TemplateProposal
/// ::getDisplayString))`: the display string starts with the template name.
pub(super) fn template_sort_key(template: &SqlTemplate) -> String {
    template.name.to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dbear_core::DriverDialect;

    fn scope() -> CompletionScope {
        CompletionScope {
            connection_index: Some(0),
            database: Some("app".to_string()),
            schema: None,
            supports_schemas: false,
            dialect: DriverDialect::Postgres,
            key_value: false,
        }
    }

    fn catalog() -> CompletionCatalog {
        let mut catalog = CompletionCatalog::default();
        catalog
            .tables
            .insert((0, "app".to_string()), vec!["orders".to_string()]);
        catalog.columns.insert(
            (0, "app".to_string(), "orders".to_string()),
            vec![
                ("id".to_string(), "integer".to_string(), String::new()),
                ("name".to_string(), "text".to_string(), String::new()),
            ],
        );
        catalog
    }

    #[test]
    fn builtin_templates_match_dbeaver_defaults() {
        let templates = builtin_templates();
        let names: Vec<&str> = templates.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["scount", "swhere", "scgb", "sob", "sf", "curtime"]
        );
        let scgb = templates.iter().find(|t| t.name == "scgb").unwrap();
        assert_eq!(
            scgb.pattern,
            "select ${col:column(table)},count(*)\n    from ${table} t group by ${col};"
        );
        let curtime = templates.iter().find(|t| t.name == "curtime").unwrap();
        assert_eq!(curtime.context, "sql_oracle");
    }

    #[test]
    fn template_effective_store_overrides_and_deletes() {
        let mut settings = SqlTemplateSettings::default();
        let mut templates = effective_templates(&settings);
        assert_eq!(templates.len(), 6);
        assert_eq!(templates[0].name, "scount");

        delete_template(&mut settings, "org.jkiss.dbeaver.templates.sf");
        assert!(
            effective_templates(&settings)
                .iter()
                .all(|template| template.name != "sf")
        );

        let mut edited = templates.remove(0);
        edited.pattern = "select count(1) from ${table};".to_string();
        store_template(&mut settings, edited);
        let templates = effective_templates(&settings);
        assert_eq!(templates[0].pattern, "select count(1) from ${table};");

        let fresh = new_custom_template(&settings);
        assert_eq!(fresh.name, "template1");
        store_template(&mut settings, fresh);
        assert!(
            effective_templates(&settings)
                .iter()
                .any(|template| template.name == "template1")
        );
    }

    #[test]
    fn template_contexts_fit_the_editor_dialect() {
        assert!(template_matches_dialect("sql", DriverDialect::Postgres));
        assert!(template_matches_dialect(
            "sql_oracle",
            DriverDialect::Oracle
        ));
        assert!(!template_matches_dialect(
            "sql_oracle",
            DriverDialect::Postgres
        ));
        assert!(template_matches_dialect(
            "sql_postgresql",
            DriverDialect::Postgres
        ));
        assert!(template_matches_dialect(
            "sql_postgresql_pg",
            DriverDialect::Postgres
        ));
        assert!(template_matches_dialect("sql", DriverDialect::Generic));
    }

    #[test]
    fn template_expansion_resolves_tables_columns_and_variables() {
        let scope = scope();
        let catalog = catalog();
        let now = chrono::NaiveDate::from_ymd_opt(2026, 12, 22)
            .unwrap()
            .and_hms_opt(3, 4, 5)
            .unwrap();
        let swhere = expand_template_at(
            "select * from ${table} where ${column}='${value}';",
            &catalog,
            &scope,
            "",
            now,
            "tester",
        );
        assert_eq!(swhere.text, "select * from orders where id='value';");
        assert_eq!(swhere.cursor, swhere.text.len());

        let scgb = expand_template_at(
            "select ${col:column(table)},count(*)\n    from ${table} t group by ${col};",
            &catalog,
            &scope,
            "",
            now,
            "tester",
        );
        assert_eq!(
            scgb.text,
            "select id,count(*)\n    from orders t group by id;"
        );

        let globals = expand_template_at(
            "${cursor}select '${dollar}', ${date}, ${year}, ${time}, ${user}, ${selection}",
            &catalog,
            &scope,
            "sel",
            now,
            "tester",
        );
        assert_eq!(
            globals.text,
            "select '$', 2026-12-22, 2026, 03:04:05, tester, sel"
        );
        assert_eq!(globals.cursor, 0);

        let fallback = expand_template_at(
            "select ${table}, ${column}, ${unknown}",
            &CompletionCatalog::default(),
            &scope,
            "",
            now,
            "tester",
        );
        assert_eq!(fallback.text, "select table, column, unknown");
    }

    #[test]
    fn template_expansion_filters_by_schema_and_database() {
        let mut catalog = CompletionCatalog::default();
        catalog.tables.insert(
            (0, "app".to_string()),
            vec!["dbo.users".to_string(), "sales.orders".to_string()],
        );
        let mut scope = scope();
        scope.supports_schemas = true;
        scope.schema = Some("dbo".to_string());
        let expansion = expand_template("select * from ${table};", &catalog, &scope, "");
        assert_eq!(expansion.text, "select * from users;");
    }

    #[test]
    fn validate_templates_rejects_empty_and_duplicate_names() {
        let mut settings = SqlTemplateSettings::default();
        assert!(validate_templates(&settings).is_none());
        settings.custom.push(SqlTemplate {
            id: "x".to_string(),
            name: "sf".to_string(),
            context: "sql".to_string(),
            description: String::new(),
            pattern: "select 1;".to_string(),
            auto_insert: true,
        });
        assert!(validate_templates(&settings).is_some());
        settings.custom[0].name = "custom".to_string();
        settings.custom[0].pattern.clear();
        assert!(validate_templates(&settings).is_some());
    }
}
