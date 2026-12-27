use std::collections::VecDeque;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU32, Ordering};

use serde::{Deserialize, Serialize};

use crate::options::ConnectionOptions;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DriverId(pub String);

impl DriverId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for DriverId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl From<&str> for DriverId {
    fn from(value: &str) -> Self {
        Self(value.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionProfile {
    pub id: String,
    pub name: String,
    pub driver: DriverId,
    pub host: String,
    pub port: u16,
    pub username: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub database: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub options: BTreeMap<String, String>,
    /// Engine-agnostic connection settings (TLS, tunnel, timeouts, ...).
    #[serde(default, skip_serializing_if = "ConnectionOptions::is_default")]
    pub settings: ConnectionOptions,
}

#[derive(Debug, Clone)]
pub struct ConnectionConfig {
    pub driver: DriverId,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: Option<String>,
    pub database: Option<String>,
    pub options: BTreeMap<String, String>,
    pub settings: ConnectionOptions,
}

/// The profile option holding the Oracle wallet password.
pub const SECRET_WALLET_PASSWORD: &str = "oracle.wallet_password";
/// The profile option holding a raw ODBC connection string, which may embed `PWD=`.
pub const SECRET_ODBC_CONNECTION_STRING: &str = "odbc.connection_string";
/// The profile option holding the Redis Sentinel password.
pub const SECRET_REDIS_SENTINEL_PASSWORD: &str = "redis.sentinel_password";

/// Every value in `profile` that must not be written to `connections.json` in plain text: tunnel
/// and proxy passwords, the Oracle wallet password, the Redis Sentinel password, and the ODBC
/// connection string (it may embed `PWD=`). The keys are stable; the at-rest encryption and the
/// export format address fields by them.
pub fn profile_secret_fields(profile: &ConnectionProfile) -> Vec<(String, String)> {
    let mut fields = Vec::new();
    for (index, layer) in profile.settings.tunnel.iter().enumerate() {
        if !layer.password.is_empty() {
            fields.push((format!("tunnel.{index}.password"), layer.password.clone()));
        }
    }
    for key in [
        SECRET_WALLET_PASSWORD,
        SECRET_ODBC_CONNECTION_STRING,
        SECRET_REDIS_SENTINEL_PASSWORD,
    ] {
        if let Some(value) = profile.options.get(key).filter(|value| !value.is_empty()) {
            fields.push((key.to_string(), value.clone()));
        }
    }
    fields
}

/// Write one secret field back into `profile`; `None` or an empty value removes it.
pub fn set_profile_secret_field(profile: &mut ConnectionProfile, key: &str, value: Option<String>) {
    if let Some(index) = key
        .strip_prefix("tunnel.")
        .and_then(|rest| rest.strip_suffix(".password"))
        .and_then(|index| index.parse::<usize>().ok())
    {
        if let Some(layer) = profile.settings.tunnel.get_mut(index) {
            layer.password = value.unwrap_or_default();
        }
        return;
    }
    if key == SECRET_WALLET_PASSWORD
        || key == SECRET_ODBC_CONNECTION_STRING
        || key == SECRET_REDIS_SENTINEL_PASSWORD
    {
        match value {
            Some(value) if !value.is_empty() => {
                profile.options.insert(key.to_string(), value);
            }
            _ => {
                profile.options.remove(key);
            }
        }
    }
}

/// Remove the `PWD`/`Password` attributes from an ODBC connection string, keeping every other
/// attribute. A `{…}` value may contain semicolons, and `}}` inside braces is a literal brace.
pub fn strip_odbc_password(connection_string: &str) -> String {
    let mut attributes: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_braces = false;
    let mut chars = connection_string.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '{' if !in_braces => {
                in_braces = true;
                current.push(character);
            }
            '}' if in_braces => {
                current.push(character);
                if chars.peek() == Some(&'}') {
                    current.push('}');
                    let _ = chars.next();
                } else {
                    in_braces = false;
                }
            }
            ';' if !in_braces => {
                push_odbc_attribute(&mut attributes, &current);
                current.clear();
            }
            _ => current.push(character),
        }
    }
    push_odbc_attribute(&mut attributes, &current);
    attributes.join(";")
}

fn push_odbc_attribute(attributes: &mut Vec<String>, attribute: &str) {
    let attribute = attribute.trim();
    if attribute.is_empty() {
        return;
    }
    let key = attribute
        .split_once('=')
        .map(|(key, _)| key.trim())
        .unwrap_or(attribute);
    if key.eq_ignore_ascii_case("pwd") || key.eq_ignore_ascii_case("password") {
        return;
    }
    attributes.push(attribute.to_string());
}

/// A named SQL query saved by the user. Queries are filed under a connection (by profile id, so
/// they survive reordering/renaming the connection) and a database name, optionally narrowed to a
/// schema (SQL Server/PostgreSQL).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedQuery {
    pub name: String,
    pub sql: String,
    /// The `ConnectionProfile::id` the query belongs to. Empty for a group query.
    pub connection_id: String,
    /// The connection-tree group a group query belongs to (one result page per connection).
    /// `None` for a normal single-connection query.
    #[serde(default)]
    pub group_id: Option<u64>,
    /// The database the query is filed under. Empty when the connection has no database, or for
    /// a group query.
    #[serde(default)]
    pub database: String,
    /// The schema the query is filed under, when it was saved while a schema was selected. `None`
    /// files the query directly under the database (schema-less engines, or a database-level query).
    #[serde(default)]
    pub schema: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DatabaseInfo {
    pub name: String,
}

/// Engine-agnostic editable settings of a database, shown by the New/Edit Database dialog. Fields
/// an engine does not use stay empty and their controls are hidden (see
/// [`crate::driver::DatabaseEditorSpec`]). Every field is a plain string because the dialog edits
/// text and passes it through to the engine unchanged.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DatabaseOptions {
    /// Default character set (MySQL/MariaDB). SQL Server selects it through the collation.
    pub charset: String,
    /// Default collation.
    pub collation: String,
    /// SQL Server owner (a server login).
    pub owner: String,
    /// SQL Server recovery model (`SIMPLE`, `FULL` or `BULK_LOGGED`).
    pub recovery_model: String,
    /// SQL Server compatibility level, e.g. `160`.
    pub compatibility_level: String,
    /// The document store's first collection (MongoDB). A document database exists only once a
    /// collection does, so the New Database dialog asks for both names and the driver creates the
    /// collection with the database. Relational engines leave it empty.
    pub first_collection: String,
}

/// The editable shape of a document-store collection (MongoDB), used by the 新建/设计集合 dialog.
///
/// A collection has no relational columns: the parts an engine exposes here are its name (rename)
/// and its document validator. The validator stays text so the dialog shows exactly what the user
/// typed; `validation_level` (`off`/`strict`/`moderate`) and `validation_action` (`warn`/`error`)
/// are empty when the engine's default should apply.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CollectionDefinition {
    pub name: String,
    pub validator: String,
    pub validation_level: String,
    pub validation_action: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ObjectKind {
    #[default]
    Table,
    View,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TableInfo {
    pub name: String,
    pub kind: ObjectKind,
    /// For a view, whether it is updatable (`IS_UPDATABLE = YES`); always `false` for a table.
    #[serde(default)]
    pub updatable: bool,
    /// For a view, whether it is materialized (PostgreSQL `relkind = 'm'`): the navigator keeps
    /// these in their own 物化视图 folder, like DBeaver's Materialized Views.
    #[serde(default)]
    pub materialized: bool,
    /// Whether the table is itself partitioned (PostgreSQL `relkind = 'p'`), so the navigator
    /// offers its partitions as leaves instead of treating it as a plain table.
    #[serde(default)]
    pub partitioned: bool,
    /// For a partition of a partitioned table, the parent table's schema-qualified name. Such a
    /// partition is shown under its parent in the navigator, never in the flat table list.
    #[serde(default)]
    pub partition_of: Option<String>,
}

/// One namespace (key prefix) of a key-value engine, with the number of keys it holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectNamespace {
    /// The prefix including its separator (`user:`), or `""` for keys without a namespace.
    pub name: String,
    /// How many keys share the prefix (as far as the driver listed them).
    pub objects: u64,
}

/// How a key-value object is created.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectCreate {
    /// The engine's type name (`string`, `hash`, `list`, `set`, `zset`, `stream`).
    pub kind: String,
    /// Expiry in seconds; `None` keeps the key permanent.
    pub ttl: Option<i64>,
    /// The initial fields: `value` for a string, `field`/`member` plus `value`/`score` otherwise.
    pub values: Vec<(String, Option<String>)>,
}

/// The kind of object a metadata search found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetadataHitKind {
    Table,
    View,
    Column,
    Routine,
}

/// Which object types a metadata search considers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MetadataSearch {
    pub tables: bool,
    pub views: bool,
    pub columns: bool,
    pub routines: bool,
}

impl MetadataSearch {
    /// Whether at least one object type is selected.
    pub fn any(self) -> bool {
        self.tables || self.views || self.columns || self.routines
    }
}

/// One object found by a metadata search (the 全局搜索 dialog).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetadataHit {
    /// What matched.
    pub kind: MetadataHitKind,
    /// The database the object lives in (empty when the engine has no databases).
    pub database: String,
    /// The schema holding the object (PostgreSQL); `None` on engines without schemas.
    pub schema: Option<String>,
    /// For a column hit, the table that holds the column; `None` otherwise.
    pub container: Option<String>,
    /// The matched object's own (unqualified) name.
    pub name: String,
    /// The object's comment/remarks, when the engine stores one.
    pub comment: Option<String>,
}

impl MetadataHit {
    /// The fully qualified object name a navigator can open, e.g. `public.users` or
    /// `public.orders.customer_id`.
    pub fn qualified_name(&self) -> String {
        let mut name = String::new();
        if let Some(schema) = &self.schema {
            name.push_str(schema);
            name.push('.');
        }
        if let Some(container) = &self.container {
            name.push_str(container);
            name.push('.');
        }
        name.push_str(&self.name);
        name
    }
}

/// Escape a search substring into a LIKE/ILIKE pattern body: `%`/`_`/`\` lose their wildcard
/// meaning, so callers wrap the result with `%` on both ends and pass `ESCAPE '\'` where the
/// engine has no default escape character.
pub fn like_pattern(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnInfo {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub primary_key: bool,
    /// Whether the engine generates the value itself (identity/auto-increment/rowid alias), so an
    /// insert must leave the column out instead of copying a value into it.
    #[serde(default)]
    pub auto_increment: bool,
    /// Whether the column is computed by the engine (`GENERATED ALWAYS AS ...`, a SQL Server
    /// computed column, an Oracle virtual column). It can never be written.
    #[serde(default)]
    pub generated: bool,
    /// The column's comment, when the engine exposes one (e.g. MySQL's `column_comment`).
    #[serde(default)]
    pub comment: String,
    /// Structured type metadata when the column's values are PostgreSQL-style complex literals
    /// (arrays `{...}` and composite records `(a,b,...)`). The cell keeps its text value; the
    /// grid parses it on demand to render DBeaver's "Visualize complex columns" expansion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub complex: Option<ComplexType>,
}

/// The layout of a complex (structured) column value, mirroring DBeaver's `DBPDataKind`
/// ARRAY/STRUCT metadata. PostgreSQL is the driver that resolves this (from `pg_type`); the
/// value itself stays the database's text literal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ComplexType {
    /// A PostgreSQL array literal (`{1,2,3}`, nested `{{1,2},{3,4}}`). `element` is present when
    /// the element type is itself structured (an array or a composite record).
    Array {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        element: Option<Box<ComplexType>>,
    },
    /// A PostgreSQL composite record (`(field1,field2,...)`) with its ordered attributes.
    Struct { fields: Vec<ComplexField> },
}

impl ComplexType {
    /// Whether the value text is a PostgreSQL array literal (a `DBDCollection` in DBeaver).
    pub fn is_array(&self) -> bool {
        matches!(self, ComplexType::Array { .. })
    }

    /// The number of direct children: array length is read from the value, so only a composite
    /// type has a fixed child count.
    pub fn field_count(&self) -> usize {
        match self {
            ComplexType::Struct { fields } => fields.len(),
            ComplexType::Array { .. } => 0,
        }
    }
}

/// One attribute of a composite type (name plus its `format_type` text and nested complex
/// metadata when the attribute is itself an array or composite).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComplexField {
    pub name: String,
    #[serde(default)]
    pub data_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub complex: Option<Box<ComplexType>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "lowercase")]
pub enum CellValue {
    Null,
    Bool(bool),
    Int(i64),
    Uint(u64),
    Float(f64),
    Text(String),
    Bytes(Vec<u8>),
}

impl CellValue {
    pub fn as_display(&self) -> String {
        use std::fmt::Write;

        match self {
            CellValue::Null => "NULL".to_string(),
            CellValue::Bool(value) => value.to_string(),
            CellValue::Int(value) => value.to_string(),
            CellValue::Uint(value) => value.to_string(),
            CellValue::Float(value) => value.to_string(),
            CellValue::Text(value) => value.clone(),
            CellValue::Bytes(bytes) => {
                let mut rendered = String::with_capacity(bytes.len() * 2);
                for byte in bytes {
                    let _ = write!(rendered, "{byte:02x}");
                }
                rendered
            }
        }
    }

    pub fn as_edit_string(&self) -> String {
        match self {
            CellValue::Null => String::new(),
            _ => self.as_display(),
        }
    }

    /// The value as an edit parameter: `None` for SQL `NULL`, otherwise the display string. Used
    /// for key columns so a `NULL` key becomes `IS NULL` instead of binding an empty string (which
    /// MySQL rejects for numeric columns).
    pub fn as_edit_value(&self) -> Option<String> {
        match self {
            CellValue::Null => None,
            _ => Some(self.as_display()),
        }
    }
}

/// One column of an `ORDER BY` clause. `descending` selects `DESC` vs `ASC`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SortColumn {
    pub column: String,
    pub descending: bool,
}

/// A comparison operator available in the filter builder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FilterOperator {
    Equal,
    NotEqual,
    LessThan,
    LessOrEqual,
    GreaterThan,
    GreaterOrEqual,
    Contains,
    NotContains,
    StartsWith,
    NotStartsWith,
    EndsWith,
    NotEndsWith,
    IsNull,
    IsNotNull,
    IsEmpty,
    IsNotEmpty,
    Between,
    NotBetween,
    InList,
    NotInList,
}

impl FilterOperator {
    /// Every operator, in the order the UI presents them.
    pub const ALL: [FilterOperator; 20] = [
        FilterOperator::Equal,
        FilterOperator::NotEqual,
        FilterOperator::LessThan,
        FilterOperator::LessOrEqual,
        FilterOperator::GreaterThan,
        FilterOperator::GreaterOrEqual,
        FilterOperator::Contains,
        FilterOperator::NotContains,
        FilterOperator::StartsWith,
        FilterOperator::NotStartsWith,
        FilterOperator::EndsWith,
        FilterOperator::NotEndsWith,
        FilterOperator::IsNull,
        FilterOperator::IsNotNull,
        FilterOperator::IsEmpty,
        FilterOperator::IsNotEmpty,
        FilterOperator::Between,
        FilterOperator::NotBetween,
        FilterOperator::InList,
        FilterOperator::NotInList,
    ];

    /// The i18n key for the operator's label.
    pub fn label_key(self) -> &'static str {
        match self {
            FilterOperator::Equal => "filter.op.equal",
            FilterOperator::NotEqual => "filter.op.not_equal",
            FilterOperator::LessThan => "filter.op.less",
            FilterOperator::LessOrEqual => "filter.op.less_equal",
            FilterOperator::GreaterThan => "filter.op.greater",
            FilterOperator::GreaterOrEqual => "filter.op.greater_equal",
            FilterOperator::Contains => "filter.op.contains",
            FilterOperator::NotContains => "filter.op.not_contains",
            FilterOperator::StartsWith => "filter.op.starts_with",
            FilterOperator::NotStartsWith => "filter.op.not_starts_with",
            FilterOperator::EndsWith => "filter.op.ends_with",
            FilterOperator::NotEndsWith => "filter.op.not_ends_with",
            FilterOperator::IsNull => "filter.op.is_null",
            FilterOperator::IsNotNull => "filter.op.is_not_null",
            FilterOperator::IsEmpty => "filter.op.is_empty",
            FilterOperator::IsNotEmpty => "filter.op.is_not_empty",
            FilterOperator::Between => "filter.op.between",
            FilterOperator::NotBetween => "filter.op.not_between",
            FilterOperator::InList => "filter.op.in_list",
            FilterOperator::NotInList => "filter.op.not_in_list",
        }
    }

    /// Whether the operator consumes a value.
    pub fn needs_value(self) -> bool {
        !matches!(
            self,
            FilterOperator::IsNull
                | FilterOperator::IsNotNull
                | FilterOperator::IsEmpty
                | FilterOperator::IsNotEmpty
        )
    }

    /// Whether the operator consumes a second value (`value2`).
    pub fn needs_second_value(self) -> bool {
        matches!(self, FilterOperator::Between | FilterOperator::NotBetween)
    }
}

/// How a filter condition joins to the condition before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FilterConjunction {
    #[default]
    And,
    Or,
}

impl FilterConjunction {
    pub fn toggled(self) -> Self {
        match self {
            FilterConjunction::And => FilterConjunction::Or,
            FilterConjunction::Or => FilterConjunction::And,
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            FilterConjunction::And => "filter.conjunction.and",
            FilterConjunction::Or => "filter.conjunction.or",
        }
    }
}

/// One row of the filter builder: a column, a comparison and up to two values. Engine-agnostic;
/// each driver translates it into its own `WHERE` syntax.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilterCondition {
    pub column: String,
    pub operator: FilterOperator,
    pub value: String,
    pub value2: String,
    /// The `IN` / `NOT IN` list entries as structured values. Older conditions (and the filter
    /// builder's comma-separated text) keep them in `value`; when this list is non-empty it takes
    /// precedence, preserving entries that contain commas, are empty strings, or spell `NULL`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<String>,
    pub conjunction: FilterConjunction,
    pub enabled: bool,
}

impl FilterCondition {
    pub fn new(column: impl Into<String>) -> Self {
        Self {
            column: column.into(),
            operator: FilterOperator::Equal,
            value: String::new(),
            value2: String::new(),
            values: Vec::new(),
            conjunction: FilterConjunction::And,
            enabled: true,
        }
    }

    /// The `IN` / `NOT IN` list: the structured [`Self::values`] when present, otherwise the
    /// legacy comma-separated `value` split on commas and trimmed (blanks dropped).
    pub fn list_values(&self) -> Vec<String> {
        if !self.values.is_empty() {
            return self.values.clone();
        }
        self.value
            .split(',')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .map(str::to_string)
            .collect()
    }

    /// Whether the condition carries the value(s) its operator needs. An `IN` / `NOT IN`
    /// condition may supply its entries through [`Self::values`] without filling `value`.
    pub fn has_values(&self) -> bool {
        match self.operator {
            FilterOperator::IsNull
            | FilterOperator::IsNotNull
            | FilterOperator::IsEmpty
            | FilterOperator::IsNotEmpty => true,
            FilterOperator::InList | FilterOperator::NotInList => !self.list_values().is_empty(),
            operator if operator.needs_second_value() => {
                !self.value.is_empty() && !self.value2.is_empty()
            }
            _ => !self.value.is_empty(),
        }
    }
}

impl Default for FilterCondition {
    fn default() -> Self {
        Self::new("")
    }
}

/// A raw SQL `WHERE` expression typed into the result filter bar (DBeaver's "Enter a SQL
/// expression to filter results"). Unlike [`FilterCondition`] it is engine-specific text: each
/// driver embeds the expression verbatim, parenthesized, with no bound parameters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilterExpression {
    pub expression: String,
    pub conjunction: FilterConjunction,
    pub enabled: bool,
}

impl FilterExpression {
    pub fn new(expression: impl Into<String>) -> Self {
        Self {
            expression: expression.into(),
            conjunction: FilterConjunction::And,
            enabled: true,
        }
    }

    /// The parenthesized SQL fragment this expression contributes, or `None` when disabled or
    /// blank. Drivers embed it verbatim (no bound parameters).
    pub fn sql_fragment(&self) -> Option<String> {
        (self.enabled && !self.expression.trim().is_empty())
            .then(|| format!("({})", self.expression.trim()))
    }
}

/// A node of the filter tree: a single comparison, a parenthesized sub-group, or a raw SQL
/// expression typed into the result filter bar. Siblings are combined by each node's own
/// conjunction (so a group may mix `AND` and `OR`), and a group renders as `( ... )` in the
/// `WHERE` clause.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FilterNode {
    Condition(FilterCondition),
    Group(FilterGroup),
    Expression(FilterExpression),
}

impl FilterNode {
    /// How this node joins the sibling before it.
    pub fn conjunction(&self) -> FilterConjunction {
        match self {
            FilterNode::Condition(condition) => condition.conjunction,
            FilterNode::Group(group) => group.conjunction,
            FilterNode::Expression(expression) => expression.conjunction,
        }
    }

    pub fn set_conjunction(&mut self, conjunction: FilterConjunction) {
        match self {
            FilterNode::Condition(condition) => condition.conjunction = conjunction,
            FilterNode::Group(group) => group.conjunction = conjunction,
            FilterNode::Expression(expression) => expression.conjunction = conjunction,
        }
    }

    /// Whether this node (and, for a group, its whole subtree) participates in the filter.
    pub fn enabled(&self) -> bool {
        match self {
            FilterNode::Condition(condition) => condition.enabled,
            FilterNode::Group(group) => group.enabled,
            FilterNode::Expression(expression) => expression.enabled,
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        match self {
            FilterNode::Condition(condition) => condition.enabled = enabled,
            FilterNode::Group(group) => group.enabled = enabled,
            FilterNode::Expression(expression) => expression.enabled = enabled,
        }
    }

    /// Whether this node actually produces a `WHERE` condition: enabled, with a column and
    /// whatever value(s) its operator needs — the same pruning the drivers apply before
    /// rendering a clause.
    pub fn effective(&self) -> bool {
        match self {
            FilterNode::Condition(condition) => {
                condition.enabled && !condition.column.is_empty() && condition.has_values()
            }
            FilterNode::Group(group) => {
                group.enabled && group.children.iter().any(FilterNode::effective)
            }
            FilterNode::Expression(expression) => {
                expression.enabled && !expression.expression.trim().is_empty()
            }
        }
    }
}

/// Whether a filter tree keeps at least one condition the drivers render into a `WHERE`
/// clause. Disabled nodes, empty groups and incomplete conditions (no column, or a missing
/// value the operator needs) are pruned by every driver, so a tree holding only those
/// behaves like no filter at all.
pub fn filter_is_effective(filter: &[FilterNode]) -> bool {
    filter.iter().any(FilterNode::effective)
}

/// A parenthesized set of filter nodes. `conjunction` joins the group to its previous sibling;
/// the children are joined with each child's own conjunction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilterGroup {
    pub conjunction: FilterConjunction,
    pub enabled: bool,
    pub children: Vec<FilterNode>,
}

impl FilterGroup {
    pub fn new(conjunction: FilterConjunction) -> Self {
        Self {
            conjunction,
            enabled: true,
            children: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct PageRequest {
    pub page: u64,
    pub page_size: u64,
    /// Explicit zero-based row offset overriding `page * page_size`. Segment continuation
    /// (DBeaver's next-segment read) fetches from the current loaded count even when the fetch
    /// size changed between segments, so the driver takes this offset when present.
    pub row_offset: Option<u64>,
    /// Applied `ORDER BY`, in priority order. Empty means the engine's natural order.
    pub order_by: Vec<SortColumn>,
    /// Applied `WHERE`, as a tree of conditions and groups. Empty means no filtering.
    pub filter: Vec<FilterNode>,
    /// A streaming walk that only needs the rows can skip the engine's `COUNT(*)`. The default
    /// keeps the total available for the grid's status bar.
    pub skip_total: bool,
    /// Keyset-paging seek key: the previous page's last row's `ORDER BY`-relevant values, as
    /// `(column, value)` pairs in the same order the driver builds its keyset predicate from
    /// (the sort columns followed by the primary-key tie-breakers). A non-empty seek turns the
    /// page into `WHERE <key tuple> > <seek values>` (`LIMIT` without an `OFFSET`), so a deep
    /// page no longer scans every row before it. Empty (or absent on engines whose dialect does
    /// not build a keyset predicate) keeps the offset page.
    pub seek: Vec<(String, Option<String>)>,
}

impl PageRequest {
    pub fn new(page: u64, page_size: u64) -> Self {
        Self {
            page,
            page_size: page_size.max(1),
            row_offset: None,
            order_by: Vec::new(),
            filter: Vec::new(),
            skip_total: false,
            seek: Vec::new(),
        }
    }

    pub fn with_order_by(mut self, order_by: Vec<SortColumn>) -> Self {
        self.order_by = order_by;
        self
    }

    /// Turn the page into a keyset read starting just after the previous page's last row
    /// (the grid passes the sort columns plus the primary-key tie-breakers, values taken from
    /// that row).
    pub fn with_seek(mut self, seek: Vec<(String, Option<String>)>) -> Self {
        self.seek = seek;
        self
    }

    /// The keyset tie-breaker columns: the seek columns that are not already sort columns (the
    /// primary key), in seek order. A keyset page's tuple comparison needs a total order, so a
    /// driver appends these, ascending, to the `ORDER BY`.
    pub fn tie_breaker_columns(&self) -> Vec<&str> {
        if self.seek.is_empty() {
            return Vec::new();
        }
        self.seek
            .iter()
            .map(|(column, _)| column.as_str())
            .filter(|column| !self.order_by.iter().any(|sort| &sort.column == column))
            .collect()
    }

    /// Skip the `COUNT(*)` a normal page uses for its status line.
    pub fn with_skip_total(mut self, skip_total: bool) -> Self {
        self.skip_total = skip_total;
        self
    }

    pub fn with_filter(mut self, filter: Vec<FilterNode>) -> Self {
        self.filter = filter;
        self
    }

    /// Fetch from an explicit row offset instead of `page * page_size` (used by the grid's
    /// next-segment reads when the fetch size changes mid-scroll).
    pub fn with_offset(mut self, offset: u64) -> Self {
        self.row_offset = Some(offset);
        self
    }

    pub fn offset(&self) -> u64 {
        self.row_offset
            .unwrap_or_else(|| self.page.saturating_mul(self.page_size))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TablePage {
    pub columns: Vec<ColumnInfo>,
    pub rows: Vec<Vec<CellValue>>,
    pub page: u64,
    pub page_size: u64,
    pub total_rows: Option<u64>,
    /// Driver-supplied row identities, parallel to `rows`. Used as the UPDATE/DELETE key columns
    /// when the table declares no primary key (e.g. Oracle `ROWID`), so an edit matches exactly
    /// one row without comparing every column. Empty when the driver has none.
    #[serde(default)]
    /// Driver-supplied row identities parallel to `rows` (e.g. Oracle `ROWID`). The column name
    /// is shared as an `Arc<str>` so engines supplying a constant pseudo-column do not allocate a
    /// fresh name string for every row.
    pub row_keys: Vec<Vec<(std::sync::Arc<str>, Option<String>)>>,
}

/// A single-row update: `SET` assignments plus the key columns used in the `WHERE` clause.
/// A `None` key value means SQL `NULL` (rendered as `IS NULL`).
#[derive(Debug, Clone)]
pub struct RowUpdate {
    pub set: Vec<(String, Option<String>)>,
    pub keys: Vec<(String, Option<String>)>,
}

/// A single-row insert: `(column, value)` assignments. A `None` value is an explicit SQL `NULL`;
/// columns not listed take their default (or stay unset, e.g. for `AUTO_INCREMENT`).
#[derive(Debug, Clone)]
pub struct RowInsert {
    pub values: Vec<(String, Option<String>)>,
}

/// One grid save's writes: the rows staged for deletion, the new rows and the edits to existing
/// rows. Statement order follows DBeaver's `DBDResultSetDataUpdater#prepareStatements` — deletes,
/// then inserts, then updates — so a primary key can move between rows within one save.
#[derive(Debug, Clone, Default)]
pub struct RowChanges {
    pub deletes: Vec<Vec<(String, Option<String>)>>,
    pub inserts: Vec<RowInsert>,
    pub updates: Vec<RowUpdate>,
}

/// One column of a table as shown by the table designer. Engine-agnostic: the driver translates
/// this to (and from) its own catalog and DDL syntax.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ColumnDef {
    pub name: String,
    /// The base type, e.g. `bigint`, `varchar`, `datetime`.
    pub data_type: String,
    /// Display length. Empty or `"0"` means the length is not part of the definition.
    pub length: String,
    /// Decimal places. Empty or `"0"` means the length is not part of the definition.
    pub decimals: String,
    pub nullable: bool,
    /// Default value expression, exactly as it should appear after `DEFAULT`.
    pub default: String,
    pub primary_key: bool,
    pub auto_increment: bool,
    /// How an identity column is generated: `ALWAYS` or `BY DEFAULT` (PostgreSQL). Empty for
    /// engines without the choice, or for a serial/auto-increment column that has no identity.
    pub identity: String,
    /// The identity sequence's start value, as text.
    pub identity_start: String,
    /// The identity sequence's increment, as text.
    pub identity_increment: String,
    pub unsigned: bool,
    pub zerofill: bool,
    /// Whether the column is `SPARSE` (SQL Server; ignored elsewhere).
    pub sparse: bool,
    pub comment: String,
    pub charset: String,
    pub collation: String,
    /// Server-side extra clause, e.g. `on update CURRENT_TIMESTAMP`.
    pub extra: String,
    /// Generation expression for a generated column; empty for a normal column.
    pub generated: String,
    /// `true` for a `STORED` generated column, `false` for `VIRTUAL` (or a normal column).
    pub stored: bool,
}

/// One column of an index.
///
/// B-tree engines let each column of an index sort its own way (`DESC`), and MySQL/MariaDB can
/// index only a prefix of a long column (Navicat's 子部分).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IndexColumnDef {
    pub name: String,
    /// `true` for a descending sort (`DESC`); the default `ASC` is `false`.
    pub descending: bool,
    /// MySQL/MariaDB's prefix length, empty when the whole column is indexed.
    pub prefix_length: String,
}

impl IndexColumnDef {
    /// The column with the engine's default options: ascending, whole column.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Self::default()
        }
    }

    /// The column as the designer and the DDL show it: `CODE(10) DESC`.
    pub fn display(&self) -> String {
        let mut text = self.name.clone();
        let prefix = self.prefix_length.trim();
        if !prefix.is_empty() {
            text.push('(');
            text.push_str(prefix);
            text.push(')');
        }
        if self.descending {
            text.push_str(" DESC");
        }
        text
    }
}

/// One index of a table.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IndexDef {
    pub name: String,
    pub columns: Vec<IndexColumnDef>,
    pub unique: bool,
    pub primary: bool,
    /// `BTREE`, `HASH`, `FULLTEXT` or `SPATIAL`.
    pub index_type: String,
    pub comment: String,
}

/// One unique constraint of a table.
///
/// Engines differ in how they model uniqueness: MySQL reports a unique index (see [`IndexDef`]),
/// while SQL Server keeps `UNIQUE` constraints apart from indexes, which is what this carries.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UniqueKeyDef {
    pub name: String,
    pub columns: Vec<String>,
}

/// One check constraint of a table.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CheckDef {
    pub name: String,
    /// The constraint's expression, exactly as it should appear inside `CHECK (...)`.
    pub expression: String,
}

/// One foreign key constraint of a table.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ForeignKeyDef {
    pub name: String,
    pub columns: Vec<String>,
    /// The schema the referenced table lives in, when the engine has schemas. Empty means the
    /// engine has no schema layer (MySQL/SQLite) or the table is in the current schema.
    ///
    /// The designer used to show the *current database* in the reference-schema column for every
    /// engine, which made a cross-schema SQL Server/PostgreSQL/Oracle foreign key impossible to
    /// describe. It is now the referenced table's own schema, and each driver qualifies the
    /// reference with it in DDL.
    pub referenced_schema: String,
    pub referenced_table: String,
    pub referenced_columns: Vec<String>,
    /// `CASCADE`, `SET NULL`, `RESTRICT`, `NO ACTION`, ... Empty means unspecified.
    pub on_delete: String,
    /// Same vocabulary as `on_delete`.
    pub on_update: String,
}

/// One PostgreSQL exclusion constraint.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExcludeDef {
    pub name: String,
    /// The constraint body returned by `pg_get_constraintdef`, e.g.
    /// `EXCLUDE USING gist (room WITH =, during WITH &&)`.
    pub definition: String,
    pub comment: String,
}

/// One PostgreSQL rewrite rule.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RuleDef {
    pub name: String,
    /// The complete `CREATE RULE` statement returned by `pg_get_ruledef`.
    pub definition: String,
}

/// One trigger of a table.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TriggerDef {
    pub name: String,
    /// `BEFORE` or `AFTER`.
    pub timing: String,
    /// `INSERT`, `UPDATE` or `DELETE`.
    pub event: String,
    pub statement: String,
}

/// Table-level storage options shown by the designer's *Options* tab.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TableOptions {
    pub engine: String,
    pub charset: String,
    pub collation: String,
    pub comment: String,
    /// The next auto-increment value, as text.
    pub auto_increment: String,
}

/// A complete table definition: columns plus indexes, foreign keys, triggers and options.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TableSchema {
    pub columns: Vec<ColumnDef>,
    pub indexes: Vec<IndexDef>,
    pub unique_keys: Vec<UniqueKeyDef>,
    pub checks: Vec<CheckDef>,
    pub excludes: Vec<ExcludeDef>,
    pub rules: Vec<RuleDef>,
    pub foreign_keys: Vec<ForeignKeyDef>,
    pub triggers: Vec<TriggerDef>,
    /// MySQL/MariaDB's complete `PARTITION BY …` clause, empty when the table is not partitioned.
    /// Kept as one string so the designer can preserve methods and options it does not model.
    pub partitioning: String,
    pub options: TableOptions,
}

/// A `SHOW TABLE STATUS`-style summary of one table, shown by the object-info pane. Every field
/// is optional because engines and even table types (views, partitioned tables) report different
/// subsets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TableStatus {
    pub engine: Option<String>,
    pub rows: Option<u64>,
    pub auto_increment: Option<u64>,
    pub row_format: Option<String>,
    pub created: Option<String>,
    pub updated: Option<String>,
    pub checked: Option<String>,
    pub index_length: Option<u64>,
    pub data_length: Option<u64>,
    pub max_data_length: Option<u64>,
    pub data_free: Option<u64>,
    pub collation: Option<String>,
    pub create_options: Option<String>,
    pub comment: Option<String>,
    /// The object's total on-disk size in the engine's own terms (PostgreSQL's
    /// `pg_total_relation_size`, MySQL's data+index, SQLite's `dbstat` pages) — the number the
    /// navigator shows beside a table row. The older `data_length` fields keep each engine's
    /// catalog semantics and differ in what they include, so the tree reads this one. `None`
    /// where the engine reports no per-object size.
    pub total_size: Option<u64>,
    /// A key-value object's remaining lifetime in seconds (`-1` = it never expires). `None` for
    /// engines and objects without a TTL concept.
    pub ttl: Option<i64>,
    /// A short preview of the object's content, for key-value engines whose "tables" are keys
    /// (Redis): a string key's leading characters. `None` for table-shaped engines and for
    /// objects whose content the engine does not report cheaply.
    pub preview: Option<String>,
}

/// The kind of database object a backup can contain. Mirrors Navicat's object-selection
/// categories (tables, views, functions, events). Stored procedures are grouped with
/// functions, exactly as Navicat's backup profile does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackupObjectKind {
    Table,
    View,
    Function,
    Event,
}

impl BackupObjectKind {
    /// Every kind, in the order the backup object tree presents them.
    pub const ALL: [BackupObjectKind; 4] = [
        BackupObjectKind::Table,
        BackupObjectKind::View,
        BackupObjectKind::Function,
        BackupObjectKind::Event,
    ];

    /// The i18n key for the kind's plural label.
    pub fn label_key(self) -> &'static str {
        match self {
            BackupObjectKind::Table => "backup.kind.tables",
            BackupObjectKind::View => "backup.kind.views",
            BackupObjectKind::Function => "backup.kind.functions",
            BackupObjectKind::Event => "backup.kind.events",
        }
    }
}

/// One object dumped for a backup: its `CREATE` statement plus (for tables) the column names
/// and one pre-rendered SQL value tuple per row. The tuple rendering lives in the driver so the
/// container stays engine-agnostic and the values stay valid literals for that engine.
#[derive(Debug, Clone)]
pub struct ObjectDump {
    pub name: String,
    pub kind: BackupObjectKind,
    /// The object's `CREATE` statement, without a trailing semicolon (as engines report it).
    pub ddl: String,
    /// The statement that drops a same-named object ahead of the `CREATE` (Navicat-style
    /// `DROP … IF EXISTS`), without a trailing semicolon. Empty when the engine has no safe form;
    /// the SQL-dump writer emits it before `ddl`.
    pub drop_ddl: String,
    /// The tables this object's foreign keys reference, as the driver reports them. Used to order
    /// a restore/dump so referenced tables are written before the tables that point at them.
    /// Empty for non-tables (and for drivers that do not expose foreign keys).
    pub references: Vec<String>,
    /// Column names, used to build the `INSERT` column list. Empty for non-tables.
    pub fields: Vec<String>,
    /// `CREATE TRIGGER` statements belonging to the object. Empty for non-tables.
    pub trigger_ddl: Vec<String>,
    /// One SQL value tuple per row, e.g. `(1, 'a', NULL)`. Empty for non-tables.
    pub rows: Vec<String>,
}

/// One category's selection in a saved backup configuration. `select_all` means "every object of
/// this kind at backup time" (Navicat's *Run-time selected*); otherwise `selected` names the
/// objects to include.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedBackupSelection {
    #[serde(default)]
    pub select_all: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selected: Vec<String>,
}

impl SavedBackupSelection {
    pub fn all() -> Self {
        Self {
            select_all: true,
            selected: Vec::new(),
        }
    }

    /// Whether `name` is included.
    pub fn contains(&self, name: &str) -> bool {
        self.select_all || self.selected.iter().any(|item| item == name)
    }
}

/// A named backup configuration saved from the "New Backup" dialog so the same object selection
/// can be reused. Filed under a connection (by profile id) and a database name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedBackup {
    pub name: String,
    /// The `ConnectionProfile::id` the configuration belongs to.
    pub connection_id: String,
    pub database: String,
    /// The schema the configuration is scoped to on schema-qualified engines. Empty backs up the
    /// whole database.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub comment: String,
    #[serde(default)]
    pub tables: SavedBackupSelection,
    #[serde(default)]
    pub views: SavedBackupSelection,
    #[serde(default)]
    pub functions: SavedBackupSelection,
    #[serde(default)]
    pub events: SavedBackupSelection,
}

impl SavedBackup {
    pub fn selection(&self, kind: BackupObjectKind) -> &SavedBackupSelection {
        match kind {
            BackupObjectKind::Table => &self.tables,
            BackupObjectKind::View => &self.views,
            BackupObjectKind::Function => &self.functions,
            BackupObjectKind::Event => &self.events,
        }
    }

    pub fn selection_mut(&mut self, kind: BackupObjectKind) -> &mut SavedBackupSelection {
        match kind {
            BackupObjectKind::Table => &mut self.tables,
            BackupObjectKind::View => &mut self.views,
            BackupObjectKind::Function => &mut self.functions,
            BackupObjectKind::Event => &mut self.events,
        }
    }
}

/// The most rows one result set keeps in memory (0: no limit). Every row a query editor shows is
/// a handful of heap allocations, and a runaway `SELECT * FROM big_table` would otherwise pull
/// the whole table into the process — the dominant cause of high memory while browsing. Drivers
/// read this while collecting rows (see `set_query_row_limit`); the app sets it from
/// `AppSettings::query_max_rows` at startup and whenever 选项 applies a new value.
static QUERY_ROW_LIMIT: AtomicU32 = AtomicU32::new(10_000);

/// The current query-editor row limit (0: no limit). See [`set_query_row_limit`] for who sets
/// it and why.
pub fn query_row_limit() -> u32 {
    QUERY_ROW_LIMIT.load(Ordering::Relaxed)
}

/// Update the query-editor row limit. The app calls this from `AppView::new` and whenever the
/// 选项 window applies a changed value; because it is relaxed-order, a racing in-flight run may
/// use the previous limit, which is harmless.
pub fn set_query_row_limit(limit: u32) {
    QUERY_ROW_LIMIT.store(limit, Ordering::Relaxed);
}

/// The outcome of running an arbitrary SQL statement from the query editor.
#[derive(Debug, Clone)]
pub struct QueryResult {
    /// The statement that produced this result. For a multi-statement script each result carries
    /// its own statement, so a result grid can reload (and infer an editable table) on its own.
    pub statement: String,
    /// Columns of the first result set. Empty when the statement produced no rows.
    pub columns: Vec<ColumnInfo>,
    /// Rows of the first result set, in column order. Empty when there was no result set.
    pub rows: Vec<Vec<CellValue>>,
    /// Rows changed by a DML statement; `0` for statements that return a result set.
    pub rows_affected: u64,
    /// Whether the statement produced a result set (a `SELECT`-like statement).
    pub has_result_set: bool,
    /// Auto-increment value generated by the last `INSERT`, when applicable.
    pub last_insert_id: Option<u64>,
    /// Whether row collection stopped at [`query_row_limit`] with more rows behind it. The grid
    /// says so in its status line instead of presenting the cap as the full result.
    pub truncated: bool,
}

/// Which read-only catalog listing the connection tree's catalog nodes show. Engines with the
/// matching server catalogs implement these (PostgreSQL and Oracle today); the page layer supplies
/// the localized column headers per kind, so the driver only returns rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CatalogKind {
    /// `pg_event_trigger`: name, event, enabled.
    EventTriggers,
    /// `pg_extension`: name, version, schema, description.
    Extensions,
    /// `pg_tablespace`: name, owner, size.
    Tablespaces,
    /// `pg_am`: name, type.
    AccessMethods,
    /// The server's encodings (derived from `pg_conversion`).
    Encodings,
    /// `pg_collation`: name, provider.
    Collations,
    /// `pg_language`: name, trusted.
    Languages,
    /// `pg_available_extensions`: name, default version, installed version.
    AvailableExtensions,
    /// Key/value facts about one database (version, encoding, size, …). Keys are stable
    /// English strings the page layer translates.
    DatabaseInfo,
    /// One of Oracle's data-dictionary object listings (schema-scoped or connection-scoped).
    Oracle(OracleCatalog),
}

/// Oracle's DBeaver-style connection-tree catalog folders. The schema-scoped kinds read the
/// schema's own dictionary (owner = schema); the rest live at the connection level (Global
/// metadata / Storage / Security).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OracleCatalog {
    /// `ALL_MVIEWS`: name, refresh mode, refresh method.
    MaterializedViews,
    /// `ALL_INDEXES`: name, table, uniqueness, index type.
    Indexes,
    /// `ALL_SEQUENCES`: name, min, max, increment.
    Sequences,
    /// `ALL_QUEUES`: name, queue table, queue type.
    Queues,
    /// `ALL_TYPES`: name, typecode.
    Types,
    /// `ALL_OBJECTS` (PACKAGE): name, status.
    Packages,
    /// `ALL_OBJECTS` (PROCEDURE): name, status.
    Procedures,
    /// `ALL_OBJECTS` (FUNCTION): name, status.
    Functions,
    /// `ALL_SYNONYMS`: name, table owner, table name.
    Synonyms,
    /// `ALL_TRIGGERS` (schema/database level): name, type, status.
    SchemaTriggers,
    /// `ALL_TRIGGERS` (table level): name, table, status.
    TableTriggers,
    /// `ALL_DB_LINKS`: name, user, host.
    DatabaseLinks,
    /// `ALL_JAVA_CLASSES`/`ALL_OBJECTS`: name, kind, status.
    JavaClasses,
    /// `ALL_JOBS`: job, schema user, status.
    Jobs,
    /// `ALL_SCHEDULER_JOBS`: name, type, enabled, state.
    SchedulerJobs,
    /// `ALL_SCHEDULER_PROGRAMS`: name, type, enabled.
    SchedulerPrograms,
    /// `DBA_RECYCLEBIN`/`USER_RECYCLEBIN`: name, original name, type, dropped.
    RecycleBin,
    /// Oracle's local/built-in data types (`ALL_TYPES WHERE OWNER IS NULL`).
    GlobalTypes,
    /// `ALL_SYNONYMS WHERE OWNER = 'PUBLIC'`: name, owner, table.
    PublicSynonyms,
    /// `ALL_DB_LINKS WHERE OWNER = 'PUBLIC'`: name, user, host.
    PublicDatabaseLinks,
    /// `USER_RECYCLEBIN`: name, original name, type, dropped.
    UserRecycleBin,
    /// `USER_TABLESPACES`: name, status, contents.
    Tablespaces,
    /// `DBA_USERS`/`ALL_USERS`: name, status, tablespace, profile.
    Users,
    /// `DBA_ROLES`/`ALL_ROLES`: name.
    Roles,
    /// `DBA_PROFILES`: name.
    Profiles,
}

/// One read-only catalog listing: plain-text rows, no column names (the page layer localizes
/// the headers per [`CatalogKind`]). Boolean-ish cells arrive pre-rendered as `✓` / `—`.
#[derive(Debug, Clone)]
pub struct CatalogList {
    pub rows: Vec<Vec<String>>,
}

/// One other backend session on the server, for the 会话管理器 page.
#[derive(Debug, Clone)]
pub struct SessionInfo {
    pub pid: u64,
    pub user: String,
    pub application: String,
    pub client: String,
    pub state: String,
    pub wait_event: String,
    /// Backend start time, already rendered by the driver (server-localized text is fine).
    pub started: String,
    pub query: String,
}

/// One row of the lock manager: a lock held or waited for by a backend on the current database.
#[derive(Debug, Clone)]
pub struct LockInfo {
    pub pid: u64,
    pub lock_type: String,
    /// The locked target (`relation::regclass`) or an empty string when not a relation lock.
    pub target: String,
    pub mode: String,
    pub granted: bool,
    pub user: String,
    pub query: String,
}

/// One key column of an index in an [`OptimizationSnapshot`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OptimizationIndexColumn {
    pub name: String,
    pub descending: bool,
    /// Operator class name (`pg_opclass.opcname`), empty when unknown.
    pub operator_class: String,
}

/// One user table's maintenance and scan statistics in an [`OptimizationSnapshot`].
#[derive(Debug, Clone, Default)]
pub struct OptimizationTableStats {
    pub schema: String,
    pub table: String,
    /// Planner row estimate (`pg_class.reltuples`).
    pub row_estimate: u64,
    pub live_tuples: u64,
    pub dead_tuples: u64,
    pub mod_since_analyze: u64,
    pub seq_scan: u64,
    pub idx_scan: u64,
    pub total_bytes: u64,
    pub table_bytes: u64,
    pub index_bytes: u64,
    pub last_vacuum: Option<String>,
    pub last_autovacuum: Option<String>,
    pub last_analyze: Option<String>,
    pub last_autoanalyze: Option<String>,
}

/// One index's usage and health statistics in an [`OptimizationSnapshot`].
#[derive(Debug, Clone, Default)]
pub struct OptimizationIndexStats {
    pub schema: String,
    pub table: String,
    pub index: String,
    pub index_bytes: u64,
    pub idx_scan: u64,
    pub is_unique: bool,
    pub is_primary: bool,
    pub is_valid: bool,
    pub is_ready: bool,
    /// Whether any key/include position is an expression rather than a plain column.
    pub has_expression: bool,
    pub access_method: String,
    pub key_columns: Vec<OptimizationIndexColumn>,
    pub include_columns: Vec<String>,
    pub predicate: String,
    /// The owning primary/unique/exclusion constraint name, empty when the index is standalone.
    pub constraint_name: String,
}

/// One foreign key's referencing columns in an [`OptimizationSnapshot`].
#[derive(Debug, Clone, Default)]
pub struct OptimizationForeignKeyStats {
    pub schema: String,
    pub table: String,
    pub constraint_name: String,
    pub columns: Vec<String>,
}

/// A read-only health snapshot of one database for the database optimization tool. The driver
/// returns raw metrics; threshold analysis happens in the app.
#[derive(Debug, Clone, Default)]
pub struct OptimizationSnapshot {
    pub tables: Vec<OptimizationTableStats>,
    pub indexes: Vec<OptimizationIndexStats>,
    pub foreign_keys: Vec<OptimizationForeignKeyStats>,
    /// Database statistics reset time, already rendered by the driver, when known.
    pub stats_reset: Option<String>,
}

/// Strip the quoting around one dotted identifier segment and lower-case it, so `"public"."users"`,
/// `[dbo].[users]` and `` `users` `` compare equal to their bare forms.
fn normalize_object_name(name: &str) -> String {
    name.split('.')
        .map(|part| {
            part.trim()
                .trim_matches('"')
                .trim_matches('`')
                .trim_matches('[')
                .trim_matches(']')
                .to_ascii_lowercase()
        })
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(".")
}

/// Order tables so every referenced table comes before the tables whose foreign keys point at it.
///
/// `tables` pairs each table's name with the names its foreign keys reference, as the driver
/// reports them (quoted or bare, schema-qualified or not). References to tables outside the list
/// are ignored. A dependency cycle (including a self-reference) is broken by keeping the original
/// order, so the result is always a permutation of `0..tables.len()`.
pub fn reference_order(tables: &[(String, Vec<String>)]) -> Vec<usize> {
    let count = tables.len();
    let mut full: HashMap<String, usize> = HashMap::new();
    let mut bare: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, (name, _)) in tables.iter().enumerate() {
        let normalized = normalize_object_name(name);
        full.entry(normalized.clone()).or_insert(index);
        if let Some(last) = normalized.rsplit('.').next() {
            bare.entry(last.to_string()).or_default().push(index);
        }
    }
    let resolve = |reference: &str| -> Option<usize> {
        let normalized = normalize_object_name(reference);
        if let Some(&index) = full.get(&normalized) {
            return Some(index);
        }
        let last = normalized.rsplit('.').next()?;
        match bare.get(last) {
            Some(candidates) if candidates.len() == 1 => Some(candidates[0]),
            _ => None,
        }
    };

    // `depends_on[i]` lists the tables `i` must follow.
    let mut depends_on: Vec<Vec<usize>> = vec![Vec::new(); count];
    let mut depended_by: Vec<Vec<usize>> = vec![Vec::new(); count];
    let mut waiting = vec![0usize; count];
    for (index, (_, references)) in tables.iter().enumerate() {
        for reference in references {
            let Some(target) = resolve(reference) else {
                continue;
            };
            if target != index && !depends_on[index].contains(&target) {
                depends_on[index].push(target);
                depended_by[target].push(index);
                waiting[index] += 1;
            }
        }
    }

    let mut ready: VecDeque<usize> = (0..count).filter(|&index| waiting[index] == 0).collect();
    let mut order = Vec::with_capacity(count);
    let mut placed = vec![false; count];
    while let Some(index) = ready.pop_front() {
        order.push(index);
        placed[index] = true;
        for &dependent in &depended_by[index] {
            waiting[dependent] -= 1;
            if waiting[dependent] == 0 {
                ready.push_back(dependent);
            }
        }
    }
    // A cycle leaves some tables unqueued; keep their original order at the end.
    for (index, &is_placed) in placed.iter().enumerate() {
        if !is_placed {
            order.push(index);
        }
    }
    order
}

#[cfg(test)]
mod filter_effective_tests {
    use super::*;

    fn condition(column: &str, operator: FilterOperator, value: &str) -> FilterNode {
        FilterNode::Condition(FilterCondition {
            column: column.to_string(),
            operator,
            value: value.to_string(),
            value2: String::new(),
            values: Vec::new(),
            conjunction: FilterConjunction::And,
            enabled: true,
        })
    }

    #[test]
    fn structured_in_values_preserve_commas_empty_strings_and_null_text() {
        let mut condition = FilterCondition::new("name");
        condition.operator = FilterOperator::InList;
        condition.values = vec![
            String::new(),
            "a,b".to_string(),
            "NULL".to_string(),
            " trailing ".to_string(),
        ];
        assert_eq!(
            condition.list_values(),
            vec![
                String::new(),
                "a,b".to_string(),
                "NULL".to_string(),
                " trailing ".to_string()
            ]
        );
        assert!(condition.has_values());
        assert!(FilterNode::Condition(condition.clone()).effective());

        // A condition without a structured list still splits its legacy comma-joined text.
        let mut legacy = FilterCondition::new("name");
        legacy.operator = FilterOperator::InList;
        legacy.value = "1, 2, ".to_string();
        assert_eq!(legacy.list_values(), vec!["1".to_string(), "2".to_string()]);
        assert!(legacy.has_values());

        let mut empty = FilterCondition::new("name");
        empty.operator = FilterOperator::InList;
        assert!(!empty.has_values());
        assert!(!FilterNode::Condition(empty).effective());
        // The literal text `NULL` is a structured entry, not a missing value.
        let mut literal_null = FilterCondition::new("name");
        literal_null.operator = FilterOperator::InList;
        literal_null.values = vec!["NULL".to_string()];
        assert!(FilterNode::Condition(literal_null).effective());
    }

    #[test]
    fn only_conditions_the_drivers_would_render_count_as_filtered() {
        assert!(!filter_is_effective(&[]));
        // Disabled, column-less and incomplete conditions are pruned by every driver.
        let mut disabled = condition("id", FilterOperator::Equal, "1");
        disabled.set_enabled(false);
        assert!(!filter_is_effective(&[disabled]));
        assert!(!filter_is_effective(&[condition(
            "",
            FilterOperator::Equal,
            "1"
        )]));
        assert!(!filter_is_effective(&[condition(
            "id",
            FilterOperator::Equal,
            ""
        )]));
        assert!(!filter_is_effective(&[condition(
            "id",
            FilterOperator::Between,
            "1"
        )]));
        assert!(!filter_is_effective(&[condition(
            "id",
            FilterOperator::InList,
            " , "
        )]));
        // Complete conditions and enabled groups holding one are effective.
        assert!(filter_is_effective(&[condition(
            "id",
            FilterOperator::Equal,
            "1"
        )]));
        assert!(filter_is_effective(&[condition(
            "id",
            FilterOperator::IsNull,
            ""
        )]));
        assert!(filter_is_effective(&[condition(
            "id",
            FilterOperator::InList,
            "1,2"
        )]));
        let mut group = FilterGroup::new(FilterConjunction::And);
        group
            .children
            .push(condition("id", FilterOperator::Equal, "1"));
        assert!(filter_is_effective(&[FilterNode::Group(group.clone())]));
        // A disabled group and a group with only incomplete children are not.
        group.enabled = false;
        assert!(!filter_is_effective(&[FilterNode::Group(group)]));
        let mut empty_group = FilterGroup::new(FilterConjunction::And);
        empty_group
            .children
            .push(condition("id", FilterOperator::Equal, ""));
        assert!(!filter_is_effective(&[FilterNode::Group(empty_group)]));
    }

    #[test]
    fn a_raw_sql_expression_filters_and_renders_parenthesized() {
        let mut raw = FilterExpression::new("  id > 10  ");
        let expression = FilterNode::Expression(raw.clone());
        assert!(expression.effective());
        assert_eq!(raw.sql_fragment().as_deref(), Some("(id > 10)"));
        assert!(filter_is_effective(&[expression.clone()]));
        raw.enabled = false;
        assert_eq!(raw.sql_fragment(), None);
        let disabled = FilterNode::Expression(raw);
        assert!(!disabled.effective());
        assert!(!filter_is_effective(&[disabled]));
        assert!(!FilterNode::Expression(FilterExpression::new("   ")).effective());
    }
}

#[cfg(test)]
mod reference_order_tests {
    use super::reference_order;

    #[test]
    fn referenced_tables_come_first() {
        let tables = vec![
            (
                "public.child".to_string(),
                vec!["public.parent".to_string()],
            ),
            ("public.grandchild".to_string(), vec!["child".to_string()]),
            ("public.parent".to_string(), Vec::new()),
        ];
        assert_eq!(reference_order(&tables), vec![2, 0, 1]);
    }

    #[test]
    fn cycles_keep_the_original_order() {
        let tables = vec![
            ("a".to_string(), vec!["b".to_string()]),
            ("b".to_string(), vec!["a".to_string()]),
        ];
        assert_eq!(reference_order(&tables), vec![0, 1]);
    }

    #[test]
    fn quoted_names_match_their_bare_forms() {
        let tables = vec![
            ("[dbo].[child]".to_string(), vec!["users".to_string()]),
            ("[dbo].[users]".to_string(), Vec::new()),
        ];
        assert_eq!(reference_order(&tables), vec![1, 0]);
    }
}

#[cfg(test)]
mod secret_field_tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::options::{ConnectionOptions, TunnelAuth, TunnelKind, TunnelLayer};

    fn profile() -> ConnectionProfile {
        ConnectionProfile {
            id: "conn-1".to_string(),
            name: "test".to_string(),
            driver: DriverId::new("postgresql"),
            host: String::new(),
            port: 5432,
            username: String::new(),
            database: None,
            options: BTreeMap::new(),
            settings: ConnectionOptions::default(),
        }
    }

    #[test]
    fn collects_and_restores_every_secret_field() {
        let mut profile = profile();
        profile.settings.tunnel = vec![TunnelLayer {
            kind: TunnelKind::Ssh,
            host: "jump.example.com".to_string(),
            port: 22,
            username: "u".to_string(),
            password: "ssh-secret".to_string(),
            key_path: String::new(),
            auth: TunnelAuth::Password,
        }];
        profile
            .options
            .insert(SECRET_WALLET_PASSWORD.to_string(), "wallet".to_string());
        profile.options.insert(
            SECRET_ODBC_CONNECTION_STRING.to_string(),
            "DSN=erp;PWD=x".to_string(),
        );
        profile.options.insert(
            SECRET_REDIS_SENTINEL_PASSWORD.to_string(),
            "sentinel-secret".to_string(),
        );

        let fields = profile_secret_fields(&profile);
        assert_eq!(fields.len(), 4);
        assert!(fields.iter().any(
            |(key, value)| key == SECRET_REDIS_SENTINEL_PASSWORD && value == "sentinel-secret"
        ));
        assert!(
            fields
                .iter()
                .any(|(key, value)| key == "tunnel.0.password" && value == "ssh-secret")
        );

        for (key, value) in &fields {
            set_profile_secret_field(&mut profile, key, Some(value.clone()));
        }
        assert_eq!(profile.settings.tunnel[0].password, "ssh-secret");
        assert_eq!(
            profile
                .options
                .get(SECRET_WALLET_PASSWORD)
                .map(String::as_str),
            Some("wallet")
        );

        for (key, _) in &fields {
            set_profile_secret_field(&mut profile, key, None);
        }
        assert!(profile_secret_fields(&profile).is_empty());
    }

    #[test]
    fn odbc_strings_lose_only_the_password_attribute() {
        assert_eq!(
            strip_odbc_password("DSN=erp;UID=root;PWD=secret;Encrypt=yes"),
            "DSN=erp;UID=root;Encrypt=yes"
        );
        assert_eq!(
            strip_odbc_password("Driver={ODBC Driver 18};PWD={p;a}ss;Server=db"),
            "Driver={ODBC Driver 18};Server=db"
        );
        assert_eq!(strip_odbc_password("password=x;DSN=erp"), "DSN=erp");
        assert_eq!(strip_odbc_password("DSN=erp"), "DSN=erp");
    }

    #[test]
    fn an_explicit_row_offset_overrides_the_page_product() {
        assert_eq!(PageRequest::new(2, 100).offset(), 200);
        assert_eq!(PageRequest::new(2, 100).with_offset(450).offset(), 450);
        assert_eq!(PageRequest::new(0, 0).page_size, 1);
    }
}
