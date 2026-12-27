mod resources;
mod secrets;
pub mod transfer;

pub use resources::{
    ResourceBookmark, ResourceDashboard, ResourceFolder, ResourceNode, ResourcePaneState,
    ResourcesFile, safe_component,
};

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use dbear_core::{ConnectionProfile, FilterNode, SavedBackup, SavedQuery, SortColumn};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};

const CURRENT_VERSION: u32 = 2;
const PROFILES_FILE: &str = "connections.json";
const SETTINGS_VERSION: u32 = 35;
const SETTINGS_FILE: &str = "settings.json";
/// The settings version that introduced 保留对象搜索 as a deliberate choice. Files written before
/// it kept the old `false` default, so loading turns the switch on once; a file that version or
/// newer carries whatever the user chose.
const PRESERVE_OBJECT_SEARCH_SINCE: u32 = 14;
const QUERIES_VERSION: u32 = 1;
const QUERIES_FILE: &str = "queries.json";
const QUERIES_DIR: &str = "queries";
const BACKUPS_VERSION: u32 = 1;
const BACKUPS_FILE: &str = "backups.json";
const BACKUPS_DIR: &str = "backups";
const DATABASES_VERSION: u32 = 1;
const DATABASES_FILE: &str = "databases.json";
const SESSION_FILE: &str = "session.json";
const SESSION_VERSION: u32 = 1;
/// The pointer kept in the OS configuration directory when the user data lives elsewhere. It
/// cannot live in the data directory itself: the app has to find it before it can find anything
/// else.
const DATA_DIR_FILE: &str = "data-dir.json";
const DATA_DIR_VERSION: u32 = 1;

/// Write `contents` to `path` through a sibling `.tmp` file and rename it over the target, so a
/// crash, power loss or full disk mid-write cannot leave a half-written config/secret/key file.
pub(crate) fn write_atomic(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    use std::io::Write;

    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let temporary = parent.join(format!("{name}.tmp"));
    {
        let mut file = fs::File::create(&temporary)?;
        file.write_all(contents)?;
        file.sync_all()?;
    }
    if let Err(error) = fs::rename(&temporary, path) {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    Ok(())
}

/// What the main window had open when it last saved its session, restored on the next start
/// ("return to where I was"). Tables are restored lazily, once their connection is connected.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSession {
    /// Profile ids of the connections that were open.
    #[serde(default)]
    pub connections: Vec<String>,
    /// The query tabs, in tab order.
    #[serde(default)]
    pub queries: Vec<SessionQuery>,
    /// The table / view data tabs, in tab order.
    #[serde(default)]
    pub tables: Vec<SessionTable>,
    /// The tab that was active.
    #[serde(default)]
    pub active: Option<SessionActive>,
    /// The databases that were open in the connection tree, reopened when their connection
    /// connects.
    #[serde(default)]
    pub databases: Vec<SessionDatabase>,
    /// The database whose objects the object list showed (Navicat's current database).
    #[serde(default)]
    pub current_database: Option<SessionDatabase>,
}

/// A database of a [`WorkspaceSession`], by its connection's profile id and its name.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SessionDatabase {
    pub connection_id: String,
    pub database: String,
}

/// One query tab of a [`WorkspaceSession`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionQuery {
    #[serde(default)]
    pub connection_id: Option<String>,
    /// The connection-tree group this tab targets, for a group query (one result page per
    /// connection). `None` for a normal single-connection query.
    #[serde(default)]
    pub group_id: Option<u64>,
    #[serde(default)]
    pub database: Option<String>,
    #[serde(default)]
    pub schema: Option<String>,
    /// The saved query's name and file, when the tab is bound to one.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub saved_path: Option<PathBuf>,
    /// The editor text. `None` for a saved query without unsaved edits, which reloads from its
    /// file; otherwise the text itself ("hot exit": unsaved edits survive a restart).
    #[serde(default)]
    pub sql: Option<String>,
    #[serde(default)]
    pub caret: usize,
}

/// One table / view data tab of a [`WorkspaceSession`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionTable {
    pub connection_id: String,
    pub database: String,
    pub table: String,
    #[serde(default)]
    pub is_view: bool,
    #[serde(default)]
    pub page_index: u64,
}

/// The active tab of a [`WorkspaceSession`]: an index into its `queries` or `tables`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "index", rename_all = "snake_case")]
pub enum SessionActive {
    Query(usize),
    Table(usize),
}

#[derive(Serialize, Deserialize)]
struct SessionFile {
    version: u32,
    #[serde(flatten)]
    session: WorkspaceSession,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("could not determine a configuration directory for this platform")]
    NoConfigDir,

    #[error("could not read or write configuration: {0}")]
    Io(#[from] std::io::Error),

    #[error("could not parse configuration: {0}")]
    Parse(#[from] serde_json::Error),

    #[error("could not encrypt or decrypt stored credentials")]
    Crypto,

    #[error(
        "the credential key could not be unlocked: it was created by a different Windows account \
         or on another machine"
    )]
    KeyLocked,

    #[error("the target directory already contains \"{0}\"")]
    DataDirConflict(String),

    #[error("the new data directory must not be inside the current one, or contain it")]
    DataDirNested,

    #[error("choose a directory outside the DBear configuration directory")]
    DataDirOutsideHome,
}

pub type ConfigResult<T> = std::result::Result<T, ConfigError>;

#[derive(Debug, Clone)]
pub struct ConfigStore {
    /// The OS configuration directory, where the data-directory pointer lives.
    home: PathBuf,
    /// The directory holding the actual user data.
    root: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ProfilesFile {
    version: u32,
    #[serde(default)]
    profiles: Vec<ConnectionProfile>,
}

impl Default for ProfilesFile {
    fn default() -> Self {
        Self {
            version: CURRENT_VERSION,
            profiles: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeSetting {
    Light,
    Dark,
    #[default]
    System,
}

/// What a double click on a result-grid cell does (DBeaver's `DoubleClickBehavior`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GridDoubleClickBehavior {
    None,
    Editor,
    #[default]
    InlineEditor,
    CopyValue,
    CopyPasteValue,
}

fn default_grid_double_click_behavior() -> GridDoubleClickBehavior {
    GridDoubleClickBehavior::InlineEditor
}

/// How a copied cell value is rendered (DBeaver's `ValueFormatSelector`: Display / Editable /
/// Database native).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GridCopyFormat {
    #[default]
    Ui,
    Edit,
    Native,
}

/// The last-used settings of DBeaver's Advanced Copy dialog (网格 → 高级复制...), persisted in
/// settings.json. Defaults mirror `AdvancedCopyConfigDialog` / `CopyConfigDialog`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GridCopySettings {
    pub column_delimiter: String,
    pub row_delimiter: String,
    pub quote_string: String,
    pub copy_header: bool,
    pub copy_row_numbers: bool,
    pub quote_cells: bool,
    pub force_quotes: bool,
    pub copy_html: bool,
    pub format: GridCopyFormat,
}

impl Default for GridCopySettings {
    fn default() -> Self {
        Self {
            column_delimiter: "\t".to_string(),
            row_delimiter: "\n".to_string(),
            quote_string: "\"".to_string(),
            copy_header: true,
            copy_row_numbers: false,
            quote_cells: true,
            force_quotes: false,
            copy_html: false,
            format: GridCopyFormat::Ui,
        }
    }
}

/// The last-used settings of DBeaver's Advanced Paste Options dialog (网格 → 高级粘贴...),
/// persisted in settings.json. Defaults mirror `ResultSetPasteSettings`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GridPasteSettings {
    pub insert_multiple_rows: bool,
    pub insert_new_rows: bool,
    pub ignore_quotes: bool,
    pub insert_nulls: bool,
    pub null_value_mark: String,
}

impl Default for GridPasteSettings {
    fn default() -> Self {
        Self {
            insert_multiple_rows: true,
            insert_new_rows: false,
            ignore_quotes: false,
            insert_nulls: false,
            null_value_mark: String::new(),
        }
    }
}

/// One SQL template (DBeaver's `Template` / `SQLTemplateStore`: Preferences → Editors → SQL
/// Editor → Templates). The built-in templates live in the app; user-created templates and
/// overrides of built-ins are stored here by id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SqlTemplate {
    /// Stable template id; a custom template with a built-in template's id overrides it.
    pub id: String,
    pub name: String,
    /// The context type id: `sql` for every SQL editor, or `sql_<provider>` (e.g. `sql_oracle`)
    /// for one engine (DBeaver `SQLContextTypeBase` / `SQLContextTypeProvider`).
    pub context: String,
    pub description: String,
    /// The template body with Eclipse-style `${variable}` placeholders.
    pub pattern: String,
    pub auto_insert: bool,
}

impl Default for SqlTemplate {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            context: "sql".to_string(),
            description: String::new(),
            pattern: String::new(),
            auto_insert: true,
        }
    }
}

/// The user's SQL template customizations: added/overridden templates and the built-in template
/// ids that were removed (DBeaver's `TemplatePersistenceData` custom data + deleted entries).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SqlTemplateSettings {
    pub custom: Vec<SqlTemplate>,
    pub removed: Vec<String>,
}

/// How boolean values are rendered when shown as checkboxes (DBeaver `BooleanMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BooleanStyleMode {
    /// DBeaver's check/uncheck icons.
    #[default]
    Icon,
    /// Custom text, alignment, font and colour per state.
    Text,
}

/// The alignment of a boolean text style (DBeaver `UIElementAlignment`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BooleanStyleAlign {
    Left,
    #[default]
    Center,
    Right,
}

/// The font style of a boolean text style (DBeaver `UIElementFontStyle`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BooleanStyleFont {
    #[default]
    Normal,
    Bold,
    Italic,
}

/// One state's boolean text style (DBeaver `BooleanStyle.usingText`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BooleanValueStyle {
    pub text: String,
    pub align: BooleanStyleAlign,
    pub font: BooleanStyleFont,
    /// `None` uses the theme's default text colour; `Some("#rrggbb")` overrides it.
    pub color: Option<String>,
}

impl Default for BooleanValueStyle {
    fn default() -> Self {
        Self {
            text: String::new(),
            align: BooleanStyleAlign::Center,
            font: BooleanStyleFont::Normal,
            color: None,
        }
    }
}

/// DBeaver's `BooleanStyleSet`: the icon/text mode plus checked/unchecked/null styles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BooleanStyleSettings {
    pub mode: BooleanStyleMode,
    pub checked: BooleanValueStyle,
    pub unchecked: BooleanValueStyle,
    pub null: BooleanValueStyle,
}

impl Default for BooleanStyleSettings {
    fn default() -> Self {
        Self {
            mode: BooleanStyleMode::Icon,
            // DBeaver's BooleanState.getDefaultText(): "[v]" / "[ ]" / "[NULL]".
            checked: BooleanValueStyle {
                text: "[v]".to_string(),
                ..BooleanValueStyle::default()
            },
            unchecked: BooleanValueStyle {
                text: "[ ]".to_string(),
                ..BooleanValueStyle::default()
            },
            null: BooleanValueStyle {
                text: "[NULL]".to_string(),
                ..BooleanValueStyle::default()
            },
        }
    }
}

fn default_row_batch_size() -> u32 {
    1
}

fn default_max_column_def_width() -> u32 {
    30
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub enum LanguageSetting {
    #[serde(rename = "en")]
    En,
    /// The fork's default UI language (DBeaver users here are Chinese-first).
    #[default]
    #[serde(rename = "zh-CN")]
    ZhCn,
}

impl LanguageSetting {
    pub fn locale(self) -> &'static str {
        match self {
            LanguageSetting::En => "en",
            LanguageSetting::ZhCn => "zh-CN",
        }
    }
}

// The UI ships two languages; an older settings.json that still names one of the removed
// ones (zh-TW/ja/ko/ru) must not fail the whole settings load, so unknown names fall back
// to English.
impl<'de> Deserialize<'de> for LanguageSetting {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Ok(match value.as_str() {
            "zh-CN" => LanguageSetting::ZhCn,
            _ => LanguageSetting::En,
        })
    }
}

/// A table grid's remembered field layout (the 字段筛选 popup): the order its fields are shown in and
/// which of them are hidden. Persisted per connection/database/table, so a table opens with the
/// field set the user last chose.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldLayout {
    /// Every field name in display order. A field the saved layout does not know (a column added to
    /// the table afterwards) is appended in the table's own order.
    #[serde(default)]
    pub order: Vec<String>,
    /// The fields currently hidden from the grid.
    #[serde(default)]
    pub hidden: Vec<String>,
}

/// The comparison operator of one grid data-coloring rule (DBeaver's Color Settings).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GridColorOperator {
    #[default]
    Equals,
    NotEquals,
    Greater,
    GreaterEquals,
    Less,
    LessEquals,
    Like,
    NotLike,
    ILike,
    Regex,
}

impl GridColorOperator {
    pub const ALL: [GridColorOperator; 10] = [
        GridColorOperator::Equals,
        GridColorOperator::NotEquals,
        GridColorOperator::Greater,
        GridColorOperator::GreaterEquals,
        GridColorOperator::Less,
        GridColorOperator::LessEquals,
        GridColorOperator::Like,
        GridColorOperator::NotLike,
        GridColorOperator::ILike,
        GridColorOperator::Regex,
    ];

    /// The operator's SQL-ish symbol, shown in the dialog and the rule summary.
    pub fn symbol(self) -> &'static str {
        match self {
            GridColorOperator::Equals => "=",
            GridColorOperator::NotEquals => "<>",
            GridColorOperator::Greater => ">",
            GridColorOperator::GreaterEquals => ">=",
            GridColorOperator::Less => "<",
            GridColorOperator::LessEquals => "<=",
            GridColorOperator::Like => "LIKE",
            GridColorOperator::NotLike => "NOT LIKE",
            GridColorOperator::ILike => "ILIKE",
            GridColorOperator::Regex => "REGEX",
        }
    }

    /// The stable id stored in settings (matches `#[serde(rename_all = "snake_case")]`).
    pub fn id(self) -> &'static str {
        match self {
            GridColorOperator::Equals => "equals",
            GridColorOperator::NotEquals => "not_equals",
            GridColorOperator::Greater => "greater",
            GridColorOperator::GreaterEquals => "greater_equals",
            GridColorOperator::Less => "less",
            GridColorOperator::LessEquals => "less_equals",
            GridColorOperator::Like => "like",
            GridColorOperator::NotLike => "not_like",
            GridColorOperator::ILike => "ilike",
            GridColorOperator::Regex => "regex",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|operator| operator.id() == id)
    }
}

/// One data-coloring rule for a table grid (DBeaver's "Customize colors").
///
/// The rule tests one column: ordinary rules compare the column's value against `value` with
/// `operator`; range rules (`range = true`) map a numeric value inside `[value, value2]` onto a
/// gradient between the start and end colors (the operator is not used then). By default a match
/// colors the whole row; `single_column = true` colors only the matched column's cell. Colors are
/// `#RRGGBB` strings, empty meaning "no override".
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GridColorRule {
    /// The column the rule applies to (by name, so a field layout change cannot break it).
    pub column: String,
    #[serde(default)]
    pub operator: GridColorOperator,
    /// The comparison value (or the range start when `range` is true).
    #[serde(default)]
    pub value: String,
    /// The range end when `range` is true.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub value2: String,
    /// Use the numeric range/gradient behaviour instead of the operator comparison.
    #[serde(default)]
    pub range: bool,
    /// Color only this column's cell instead of the whole row.
    #[serde(default)]
    pub single_column: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub foreground: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub background: String,
    /// The gradient's foreground end color (range rules only).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub foreground2: String,
    /// The gradient's background end color (range rules only).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub background2: String,
}

/// One client-side virtual unique key for a table (DBeaver's Virtual Unique Key). A table without a
/// database primary key uses the first usable virtual key's columns to identify a row for
/// `UPDATE`/`DELETE` and generated SQL, instead of falling back to every column.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VirtualUniqueKey {
    #[serde(default)]
    pub name: String,
    /// The key's column names in key order.
    #[serde(default)]
    pub columns: Vec<String>,
}

/// One client-side virtual foreign key for a table (DBeaver's Virtual Foreign Key): lets reference
/// navigation jump from this table's columns to another table even when no physical FK exists.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VirtualForeignKey {
    #[serde(default)]
    pub name: String,
    /// Columns on this table (parallel to `referenced_columns`).
    #[serde(default)]
    pub columns: Vec<String>,
    /// Target table in DBear's table-name shape (`schema.table` or a bare table).
    #[serde(default)]
    pub referenced_table: String,
    /// Target columns on `referenced_table`, parallel to `columns`.
    #[serde(default)]
    pub referenced_columns: Vec<String>,
}

/// One client-side virtual column for a table (DBeaver's Virtual Column): a name plus an
/// expression over the row's real columns, evaluated for display only and never written back to
/// the database.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VirtualColumn {
    #[serde(default)]
    pub name: String,
    /// The expression over the row's columns (bare identifiers reference column values).
    #[serde(default)]
    pub expression: String,
}

/// The client-side virtual structures (虚拟结构) remembered for one table: virtual columns,
/// virtual unique keys and virtual foreign keys. Stored per connection/database/table in
/// settings, never in the database.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GridVirtualStructure {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<VirtualColumn>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unique_keys: Vec<VirtualUniqueKey>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub foreign_keys: Vec<VirtualForeignKey>,
}

impl GridVirtualStructure {
    pub fn is_empty(&self) -> bool {
        self.columns.is_empty() && self.unique_keys.is_empty() && self.foreign_keys.is_empty()
    }
}

/// The filter/order settings saved as one table's default (DBeaver's Save as default filter): the
/// structured `WHERE` tree, the raw filter-bar expression and the `ORDER BY` columns, reapplied
/// every time the table is opened. Stored per connection/database/table in settings, like the
/// field layout; a default that holds nothing at all is dropped instead of kept.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GridSavedFilter {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub filters: Vec<FilterNode>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub filter_expression: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sort_columns: Vec<SortColumn>,
}

impl GridSavedFilter {
    /// Whether the default would change nothing when the table opens.
    pub fn is_empty(&self) -> bool {
        self.filters.is_empty()
            && self.filter_expression.trim().is_empty()
            && self.sort_columns.is_empty()
    }
}

/// One group in the connection tree. Groups nest: a group's `children` may hold both nested groups
/// and connections (referenced by their `ConnectionProfile::id`). Group names are not required to be
/// unique, so the numeric `id` is what identifies a group.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ConnectionGroup {
    pub id: u64,
    pub name: String,
    #[serde(default)]
    pub expanded: bool,
    #[serde(default)]
    pub children: Vec<GroupEntry>,
}

/// One ordered entry of the connection tree: either a nested group or a connection (by profile id).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum GroupEntry {
    Group(ConnectionGroup),
    /// A connection, identified by its `ConnectionProfile::id`.
    Connection(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SettingsFile {
    version: u32,
    #[serde(default)]
    theme: ThemeSetting,
    /// The colour scheme used while the effective appearance is light, named by its id.
    #[serde(default)]
    theme_light: Option<String>,
    /// The colour scheme used while the effective appearance is dark, named by its id.
    #[serde(default)]
    theme_dark: Option<String>,
    #[serde(default)]
    language: LanguageSetting,
    /// Whether the right-hand object-info pane is shown. Remembered across launches; it is
    /// `false` until the user chooses to reveal it.
    #[serde(default)]
    show_info_pane: bool,
    /// Whether the SQL safety rules are enabled globally (Options → 安全); on by default.
    #[serde(default = "default_true", skip_serializing_if = "default_true_bool")]
    sql_safety_enabled: bool,
    /// Per-rule SQL safety level overrides keyed by rule id; rules not listed keep their default.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    sql_safety_rules: BTreeMap<String, SqlSafetyLevel>,
    /// The remembered list layout per page, keyed by a stable page id (e.g. `"queries"`).
    #[serde(default)]
    view_modes: BTreeMap<String, String>,
    /// The SQL editor font family; empty means the built-in default.
    #[serde(default)]
    editor_font_family: String,
    /// The SQL editor font size in px.
    #[serde(default = "default_editor_font_size")]
    editor_font_size: u32,
    /// The navigation panel's (connection tree) font family; empty means the system default.
    #[serde(default)]
    nav_font_family: String,
    /// The navigation panel's font size in px.
    #[serde(default = "default_nav_font_size", alias = "tree_font_size")]
    nav_font_size: f32,
    /// The main panel's (content pane) font family; empty means the system default.
    #[serde(default)]
    main_font_family: String,
    /// The main panel's font size in px.
    #[serde(default = "default_nav_font_size")]
    main_font_size: f32,
    /// The table grid's font family; empty means the system default.
    #[serde(default)]
    grid_font_family: String,
    /// The table grid's font size in px.
    #[serde(default = "default_grid_font_size")]
    grid_font_size: f32,
    /// Ctrl/⌘ + mouse wheel over the navigation panel, main panel or table grid resizes its font.
    #[serde(default = "default_true")]
    ui_ctrl_wheel_zoom: bool,
    /// Compact layout: squeeze the main toolbar, status bar and tab bar heights.
    #[serde(default)]
    compact_layout: bool,
    #[serde(default = "default_true")]
    editor_line_numbers: bool,
    #[serde(default = "default_true")]
    editor_word_wrap: bool,
    /// Ctrl + mouse wheel resizes the SQL editor's font (on by default).
    #[serde(default = "default_true")]
    editor_ctrl_wheel_zoom: bool,
    /// Connection-profile ids whose tree node is expanded.
    #[serde(default)]
    expanded_connections: Vec<String>,
    /// Expanded database names per connection-profile id, for restoring the tree.
    #[serde(default)]
    expanded_databases: BTreeMap<String, Vec<String>>,
    /// The connection tree's folder rows (数据库/模式/管理/系统信息) the user expanded, by folder
    /// id. Folders start collapsed; this remembers the opened ones for the next launch.
    #[serde(default)]
    tree_folders_open: Vec<String>,
    /// The connection tree's layout: nested groups (and the connections they hold), in display
    /// order. Connections are stored by profile id so the layout survives reordering the profiles.
    #[serde(default)]
    groups: Vec<GroupEntry>,
    /// The per-connection environment colour (Navicat-style), keyed by profile id so it survives
    /// reordering/renaming. The value is a colour id (`"red"`, `"green"` or `"blue"`).
    #[serde(default)]
    connection_colors: BTreeMap<String, String>,
    /// Per-database user remarks shown beside the database name in the connection tree, keyed by
    /// connection-profile id and then database name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    database_remarks: BTreeMap<String, BTreeMap<String, String>>,
    /// Per-connection user remarks shown beside the connection name in the connection tree,
    /// keyed by connection-profile id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    connection_remarks: BTreeMap<String, String>,
    /// Per-table user remarks shown beside the table name in the connection tree, keyed by
    /// connection-profile id, then database name, then schema-qualified table name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    table_remarks: BTreeMap<String, BTreeMap<String, BTreeMap<String, String>>>,
    /// The remembered field layout (字段筛选) per table grid, keyed by a
    /// `"<connection id>\u{1f}<database>\u{1f}<table>"` string.
    #[serde(default)]
    grid_field_layouts: BTreeMap<String, FieldLayout>,
    /// The data-coloring rules (数据着色) per grid, keyed by connection/database/table (or by
    /// connection + SQL for ad-hoc query results), persisted in settings.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    grid_color_rules: BTreeMap<String, Vec<GridColorRule>>,
    /// The client-side virtual structures (虚拟唯一键/虚拟外键) per table, keyed by
    /// connection/database/table.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    grid_virtual_structures: BTreeMap<String, GridVirtualStructure>,
    /// The saved default filter/order settings (保存过滤设置) per table, keyed by
    /// connection/database/table.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    grid_saved_filters: BTreeMap<String, GridSavedFilter>,
    /// Whether the grid header shows each column's comment under its name.
    #[serde(default)]
    grid_show_comments: bool,
    /// Whether grid cells show whitespace as visible symbols (空格→·, 换行→¶, Tab→»).
    #[serde(default)]
    grid_show_whitespace: bool,
    /// Whether selecting a single cell highlights every other cell holding the same value.
    #[serde(default)]
    grid_mark_value_occurrences: bool,
    /// Whether grid cell text is coloured by the column's data type (数值/日期/字符串/布尔/二进制).
    #[serde(default)]
    grid_colorize_types: bool,
    /// Whether column headers show the column's ordinal position after its name.
    #[serde(default)]
    grid_show_column_position: bool,
    /// Whether sortable column headers always show their sort indicator.
    #[serde(default)]
    grid_show_attribute_ordering: bool,
    /// Whether complex columns (arrays, composites) are visualized with expand/collapse icons and
    /// nested child rows (DBeaver `RESULT_TRANSFORM_COMPLEX_TYPES`, on by default).
    #[serde(default = "default_true")]
    grid_visualize_complex_columns: bool,
    /// Whether odd row batches get the alternate row background (DBeaver `RESULT_SET_SHOW_ODD_ROWS`, on by default).
    #[serde(default = "default_true")]
    grid_show_odd_rows: bool,
    /// How many rows share one odd/even batch in the row alternation (DBeaver `RESULT_SET_ROW_BATCH_SIZE`).
    #[serde(default = "default_row_batch_size")]
    grid_row_batch_size: u32,
    /// Whether rows owning selected cells get the selection tint (DBeaver `RESULT_SET_HIGHLIGHT_SELECTED_ROWS`).
    #[serde(default = "default_true")]
    grid_highlight_selected_rows: bool,
    /// Whether boolean values render as checkboxes (DBeaver `RESULT_SET_SHOW_BOOLEAN_AS_CHECKBOX`).
    #[serde(default = "default_true")]
    grid_show_boolean_as_checkbox: bool,
    /// Whether clicking a boolean checkbox toggles its value (DBeaver `RESULT_SET_CLICK_TOGGLE_BOOLEAN`).
    #[serde(default = "default_true")]
    grid_click_toggle_boolean: bool,
    /// Whether numeric values are right-aligned (DBeaver `RESULT_SET_RIGHT_JUSTIFY_NUMBERS`).
    #[serde(default = "default_true")]
    grid_right_justify_numbers: bool,
    /// Whether datetime values are right-aligned (DBeaver `RESULT_SET_RIGHT_JUSTIFY_DATETIME`).
    #[serde(default = "default_true")]
    grid_right_justify_datetime: bool,
    /// What a double click on a cell does (DBeaver `RESULT_SET_DOUBLE_CLICK`).
    #[serde(default = "default_grid_double_click_behavior")]
    grid_double_click_behavior: GridDoubleClickBehavior,
    /// Whether Enter in an inline editor moves down (Shift+Enter right) and keeps editing
    /// (DBeaver `RESULT_SET_INLINE_ENTER`).
    #[serde(default)]
    grid_inline_enter: bool,
    /// Whether automatic column widths ignore the column name and fit the values only
    /// (DBeaver `RESULT_SET_CALC_COLUMN_WIDTH_BY_VALUES`).
    #[serde(default)]
    grid_calc_column_width_by_values: bool,
    /// Maximum share (%) an auto-sized column may take of the grid width (DBeaver
    /// `RESULT_SET_MAX_COLUMN_DEF_WIDTH`).
    #[serde(default = "default_max_column_def_width")]
    grid_max_column_def_width: u32,
    /// Whether the result grid's Find All ("Show matching only") quick filter re-applies while
    /// typing (DBeaver's interactive filter setting, on by default).
    #[serde(default = "default_true")]
    grid_find_all_interactive: bool,
    /// The last settings used by the grid's Advanced Copy dialog.
    #[serde(default)]
    grid_copy_settings: GridCopySettings,
    /// The last settings used by the grid's Advanced Paste dialog.
    #[serde(default)]
    grid_paste_settings: GridPasteSettings,
    /// DBeaver's `BooleanStyleSet`: how boolean values render when shown as checkboxes.
    #[serde(default)]
    boolean_style: BooleanStyleSettings,
    /// SQL templates: user-created/overridden templates and removed built-ins.
    #[serde(default)]
    sql_templates: SqlTemplateSettings,
    /// Hidden columns of the 属性 pane's editable grids, keyed by page (`columns`, `indexes`,
    /// `foreign_keys`, `constraints`, `triggers`, `partitions`), from DBeaver's "Configure
    /// columns" dialog.
    #[serde(default)]
    props_hidden_columns: BTreeMap<String, Vec<String>>,
    /// The user's keymap overrides: command id -> keystrokes (gpui keystroke strings). Only
    /// commands the user changed are stored; an empty list unbinds the command.
    #[serde(default)]
    shortcuts: BTreeMap<String, Vec<String>>,
    /// Keep each list's own search text (表 / 视图 / 函数 / 查询) when switching tabs or
    /// databases (off: switching clears them). On by default; a file written before version 14
    /// turned it on as well, since its old default (`false`) was never chosen deliberately.
    #[serde(default = "default_true")]
    preserve_object_search: bool,
    /// Restore the previous session (query tabs, connections, open databases and table tabs) on
    /// the next start.
    #[serde(default = "default_true")]
    restore_session: bool,
    /// Open tree/list objects with a single click (off: double-click, the default).
    #[serde(default)]
    single_click_open: bool,
    /// The most statements one query run may execute (0: no limit).
    #[serde(default = "default_max_statements")]
    max_statements_per_run: u32,
    /// The most rows one query-editor result set keeps in memory (0: no limit). A runaway
    /// `SELECT * FROM big_table` otherwise pulls the whole answer into the process.
    #[serde(default = "default_query_max_rows")]
    query_max_rows: u32,
    /// Stop a script at its first failing statement (off: run the rest and report each).
    #[serde(default)]
    stop_on_error: bool,
    /// Open the query editor's 输出 panel when the server sends new output (DBeaver's
    /// `OUTPUT_PANEL_AUTO_SHOW`, on by default).
    #[serde(default = "default_true")]
    sql_output_auto_show: bool,
    /// Clear the 输出 panel before each query/script run (DBeaver's
    /// `CLEAR_OUTPUT_BEFORE_EXECUTE`, off by default).
    #[serde(default)]
    sql_output_clear_before_execute: bool,
    /// Apply each edit made in the grid's 值查看器 to the cell at once (DBeaver's
    /// `resultset.edit.value.autoupdate`, on by default); off, the 保存 button writes it.
    #[serde(default = "default_true")]
    grid_value_auto_apply: bool,
    /// The value viewer's 自动换行 editor setting (DBeaver's `content.text.editor.word-wrap`).
    #[serde(default)]
    grid_value_word_wrap: bool,
    /// The value viewer's 自动格式化 editor setting (DBeaver's `content.text.editor.auto-format`):
    /// a JSON value is pretty-printed when it is loaded into the viewer.
    #[serde(default)]
    grid_value_auto_format: bool,
    /// The value viewer's 保存紧凑值 setting (DBeaver's `content.text.editor.minify`): a JSON
    /// value is written back without whitespace.
    #[serde(default)]
    grid_value_minify: bool,
    /// The value viewer panel's height in px (the panel's top edge drags).
    #[serde(default = "default_value_panel_height")]
    grid_value_height: f32,
    /// The representation ("显示为") picked per column in the value viewer, keyed by connection,
    /// table and column, from DBeaver's per-attribute stream manager choice.
    #[serde(default)]
    grid_value_views: BTreeMap<String, String>,
    /// The most text (in KB) the value viewer loads into its editor (DBeaver's
    /// `resultset.edit.maxtextsize`, 100 there; DBear's cells are whole values, so the bar sits
    /// higher). A longer value shows truncated and read-only, with the limit stated.
    #[serde(default = "default_value_max_text_kb")]
    grid_value_max_text_kb: u32,
    /// AI assistant provider API mode: `"auto"`, `"chat"` or `"responses"`.
    #[serde(default = "default_ai_api_style")]
    ai_api_style: String,
    /// OpenAI-compatible base URL for the AI assistant.
    #[serde(default = "default_ai_base_url")]
    ai_base_url: String,
    /// Provider model name for the AI assistant.
    #[serde(default = "default_ai_model")]
    ai_model: String,
    /// Whether the selected connection's schema is attached to AI prompts (on by default).
    #[serde(default = "default_true")]
    ai_schema_context: bool,
    /// Whether the local MCP server is enabled (off by default).
    #[serde(default)]
    mcp_enabled: bool,
    /// Local MCP server port on 127.0.0.1.
    #[serde(default = "default_mcp_port")]
    mcp_port: u16,
    /// GitHub repository page queried by the online update check (official or a mirror; 选项 → 更新).
    #[serde(default = "default_update_repo_url")]
    update_repo_url: String,
    /// Check GitHub for a newer release automatically at startup (DBeaver's
    /// `ui.auto.update.check`, on by default).
    #[serde(default = "default_true")]
    update_auto_check: bool,
    /// The release tag the user asked the automatic check not to report again ("忽略此版本").
    #[serde(default)]
    update_ignored_version: String,
    /// The connection tree's persisted filter text (DBeaver's `filterText`).
    #[serde(default)]
    navigator_filter_text: String,
    /// The connection tree's filter scope: `"connection"`, `"container"` or `"object"`.
    #[serde(default)]
    navigator_filter_type: String,
    /// Whether the connection tree lists connected connections only.
    #[serde(default)]
    navigator_filter_connected: bool,
    /// Whether executed statements are appended to the daily audit log file
    /// (DBeaver's `qm.storeLogs`, off by default).
    #[serde(default)]
    audit_log_enabled: bool,
    /// How many days of audit log files to keep (DBeaver's `qm.historyDays`).
    #[serde(default = "default_audit_log_days")]
    audit_log_days: u32,
    /// Version 11's 运行 keystroke. Read so an upgrade keeps it (folded into `shortcuts`), never
    /// written.
    #[serde(default, skip_serializing)]
    run_shortcut: Option<String>,
    /// Version 11's 运行已选 keystroke; see `run_shortcut`.
    #[serde(default, skip_serializing)]
    run_selected_shortcut: Option<String>,
}

/// The default SQL editor font size, in px (VS Code's default `editor.fontSize`).
pub const DEFAULT_EDITOR_FONT_SIZE: u32 = 14;

/// The default font size of the navigation and main panels, in px (the app's own UI text size).
pub const DEFAULT_NAV_FONT_SIZE: f32 = 12.5;

/// The default font size of the table grid, in px.
pub const DEFAULT_GRID_FONT_SIZE: f32 = 12.5;

fn default_nav_font_size() -> f32 {
    DEFAULT_NAV_FONT_SIZE
}

fn default_grid_font_size() -> f32 {
    DEFAULT_GRID_FONT_SIZE
}

/// The keymap command ids the version-11 `run_shortcut` / `run_selected_shortcut` settings map
/// onto, and their built-in keystrokes then (Navicat's Ctrl+R / Ctrl+Shift+R).
const LEGACY_RUN_COMMAND: &str = "query.run";
const LEGACY_RUN_DEFAULT: &str = "secondary-r";
const LEGACY_RUN_SELECTED_COMMAND: &str = "query.run_selected";
const LEGACY_RUN_SELECTED_DEFAULT: &str = "secondary-shift-r";
/// Version 11 also bound Ctrl/⌘+Enter to 运行已选, unconditionally. It is now one of that
/// command's keystrokes, so a migrated custom keystroke keeps it alongside.
const LEGACY_RUN_SELECTED_ENTER: &str = "secondary-enter";

fn default_editor_font_size() -> u32 {
    DEFAULT_EDITOR_FONT_SIZE
}

fn default_true() -> bool {
    true
}

/// Audit log files older than this many days are deleted at startup
/// (DBeaver's `qm.historyDays` default).
pub const DEFAULT_AUDIT_LOG_DAYS: u32 = 90;

fn default_audit_log_days() -> u32 {
    DEFAULT_AUDIT_LOG_DAYS
}

/// The value viewer panel's default height, in px.
pub const DEFAULT_VALUE_PANEL_HEIGHT: f32 = 180.0;
/// The range the panel's top edge drags its height through.
pub const VALUE_PANEL_HEIGHT_RANGE: (f32, f32) = (80.0, 720.0);

fn default_value_panel_height() -> f32 {
    DEFAULT_VALUE_PANEL_HEIGHT
}

/// A stored panel height kept inside the draggable range (a hand-edited or NaN value falls back
/// to the default).
fn sanitize_value_panel_height(height: f32) -> f32 {
    let (min, max) = VALUE_PANEL_HEIGHT_RANGE;
    if height.is_finite() {
        height.clamp(min, max)
    } else {
        DEFAULT_VALUE_PANEL_HEIGHT
    }
}

/// The value viewer's default text limit, in KB (DBeaver's `resultset.edit.maxtextsize` is 100).
pub const DEFAULT_VALUE_MAX_TEXT_KB: u32 = 1024;
/// The range the value viewer's text limit may be set through (Options → 表格).
pub const VALUE_MAX_TEXT_KB_RANGE: (u32, u32) = (10, 102_400);

fn default_value_max_text_kb() -> u32 {
    DEFAULT_VALUE_MAX_TEXT_KB
}

/// A stored text limit kept inside its range (zero falls back to the default).
fn sanitize_value_max_text_kb(kb: u32) -> u32 {
    let (min, max) = VALUE_MAX_TEXT_KB_RANGE;
    if kb == 0 {
        DEFAULT_VALUE_MAX_TEXT_KB
    } else {
        kb.clamp(min, max)
    }
}

/// `skip_serializing_if` helper mirroring [`default_true`].
fn default_true_bool(value: &bool) -> bool {
    *value
}

/// How a SQL safety rule reacts when it matches (Options → 安全).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SqlSafetyLevel {
    /// The rule is disabled.
    Off,
    /// Show a confirmation dialog; the user may continue.
    Confirm,
    /// Refuse to send the statement to the server.
    Block,
}

/// Fold version 11's two run keystrokes into the keymap overrides. A keystroke still at its old
/// default is not an override, and an existing override for the command wins.
fn fold_legacy_shortcuts(
    mut shortcuts: BTreeMap<String, Vec<String>>,
    run: Option<String>,
    run_selected: Option<String>,
) -> BTreeMap<String, Vec<String>> {
    for (command, value, default, also) in [
        (LEGACY_RUN_COMMAND, run, LEGACY_RUN_DEFAULT, None),
        (
            LEGACY_RUN_SELECTED_COMMAND,
            run_selected,
            LEGACY_RUN_SELECTED_DEFAULT,
            Some(LEGACY_RUN_SELECTED_ENTER),
        ),
    ] {
        if let Some(value) = value.filter(|value| value != default) {
            shortcuts.entry(command.to_string()).or_insert_with(|| {
                let also = also.filter(|also| *also != value).map(str::to_string);
                let mut keys = vec![value];
                keys.extend(also);
                keys
            });
        }
    }
    shortcuts
}

/// The default cap on statements per query run: a whole dump pasted into the editor by mistake
/// stops before it runs (Navicat caps it too). Options → General changes it; 0 removes it.
pub const DEFAULT_MAX_STATEMENTS: u32 = 20;

fn default_max_statements() -> u32 {
    DEFAULT_MAX_STATEMENTS
}

/// The default cap on rows one query-editor result set keeps (DBeaver's fetch limit serves the
/// same purpose). Options → General changes it; 0 removes it.
pub const DEFAULT_QUERY_MAX_ROWS: u32 = 10_000;

fn default_query_max_rows() -> u32 {
    DEFAULT_QUERY_MAX_ROWS
}

/// Default OpenAI-compatible provider endpoint for the AI assistant.
pub const DEFAULT_AI_BASE_URL: &str = "https://api.openai.com/v1";
/// Default model name offered by the AI assistant until the user changes it.
pub const DEFAULT_AI_MODEL: &str = "gpt-4o-mini";
/// Default port of the local MCP server (bound to 127.0.0.1 only).
pub const DEFAULT_MCP_PORT: u16 = 47821;

/// Default GitHub repository page for the online update check (选项 → 更新).
pub const DEFAULT_UPDATE_REPO_URL: &str = "https://github.com/yunluo/DBear";

fn default_update_repo_url() -> String {
    DEFAULT_UPDATE_REPO_URL.to_string()
}

/// Keep the configured update repository on the plain `scheme://host/owner/repo` form: a blank,
/// malformed or deeper URL falls back to the official repository, and a trailing slash, query or
/// `.git` suffix is dropped. The value also derives the mirror API host and the release links.
pub fn normalize_update_repo_url(raw: &str) -> String {
    let trimmed = raw.trim();
    let trimmed = trimmed
        .split(['?', '#'])
        .next()
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    let (scheme, rest) = if let Some(rest) = trimmed.strip_prefix("https://") {
        ("https", rest)
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        ("http", rest)
    } else {
        return DEFAULT_UPDATE_REPO_URL.to_string();
    };
    let mut segments = rest.split('/').filter(|segment| !segment.is_empty());
    let (Some(host), Some(owner), Some(repo), None) = (
        segments.next(),
        segments.next(),
        segments.next(),
        segments.next(),
    ) else {
        return DEFAULT_UPDATE_REPO_URL.to_string();
    };
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    if host.is_empty()
        || owner.is_empty()
        || repo.is_empty()
        || [host, owner, repo]
            .into_iter()
            .any(|part| part.chars().any(char::is_whitespace))
    {
        return DEFAULT_UPDATE_REPO_URL.to_string();
    }
    format!("{scheme}://{host}/{owner}/{repo}")
}

fn default_ai_api_style() -> String {
    "auto".to_string()
}

fn default_ai_base_url() -> String {
    DEFAULT_AI_BASE_URL.to_string()
}

fn default_ai_model() -> String {
    DEFAULT_AI_MODEL.to_string()
}

fn default_mcp_port() -> u16 {
    DEFAULT_MCP_PORT
}

#[derive(Debug, Clone)]
pub struct AppSettings {
    pub theme: ThemeSetting,
    /// The colour scheme used while the effective appearance is light, named by its id
    /// (e.g. `"dbeaver-light"`). `None` means the built-in default for that appearance.
    pub theme_light: Option<String>,
    /// The colour scheme used while the effective appearance is dark, named by its id.
    pub theme_dark: Option<String>,
    pub language: LanguageSetting,
    pub show_info_pane: bool,
    /// Whether the SQL safety rules are enabled globally (Options → 安全); on by default.
    pub sql_safety_enabled: bool,
    /// Per-rule SQL safety level overrides keyed by rule id; rules not listed keep their default.
    pub sql_safety_rules: BTreeMap<String, SqlSafetyLevel>,
    pub view_modes: BTreeMap<String, String>,
    /// The SQL editor font family; empty means the built-in default.
    pub editor_font_family: String,
    /// The SQL editor font size in px.
    pub editor_font_size: u32,
    /// The navigation panel's font family; empty means the system default.
    pub nav_font_family: String,
    /// The navigation panel's font size in px.
    pub nav_font_size: f32,
    /// The main panel's font family; empty means the system default.
    pub main_font_family: String,
    /// The main panel's font size in px.
    pub main_font_size: f32,
    /// The table grid's font family; empty means the system default.
    pub grid_font_family: String,
    /// The table grid's font size in px.
    pub grid_font_size: f32,
    /// Ctrl/⌘ + mouse wheel over a panel resizes its font.
    pub ui_ctrl_wheel_zoom: bool,
    /// Compact layout: squeeze the main toolbar, status bar and tab bar heights.
    pub compact_layout: bool,
    pub editor_line_numbers: bool,
    pub editor_word_wrap: bool,
    /// Whether Ctrl + mouse wheel resizes the SQL editor's font in place.
    pub editor_ctrl_wheel_zoom: bool,
    /// Connection-profile ids whose tree node is expanded.
    pub expanded_connections: Vec<String>,
    /// Expanded database names per connection-profile id.
    pub expanded_databases: BTreeMap<String, Vec<String>>,
    /// The tree's folder rows the user expanded (数据库/模式/管理/系统信息), by folder id.
    pub tree_folders_open: Vec<String>,
    /// The connection tree's layout (nested groups and their connections).
    pub groups: Vec<GroupEntry>,
    /// The per-connection environment colour, keyed by connection-profile id. The value is a
    /// colour id (`"red"`, `"green"` or `"blue"`); a missing entry means no colour.
    pub connection_colors: BTreeMap<String, String>,
    /// Per-database user remarks shown beside the database name in the connection tree, keyed by
    /// connection-profile id -> (database name -> remark).
    pub database_remarks: BTreeMap<String, BTreeMap<String, String>>,
    /// Per-connection user remarks shown beside the connection name in the connection tree,
    /// keyed by connection-profile id.
    pub connection_remarks: BTreeMap<String, String>,
    /// Per-table user remarks shown beside the table name in the connection tree, keyed by
    /// connection-profile id -> (database name -> (schema-qualified table name -> remark)).
    pub table_remarks: BTreeMap<String, BTreeMap<String, BTreeMap<String, String>>>,
    /// The remembered field layout (字段筛选) per table grid, keyed by connection/database/table.
    pub grid_field_layouts: BTreeMap<String, FieldLayout>,
    /// The data-coloring rules (数据着色) per grid, keyed by connection/database/table (or by
    /// connection + SQL for ad-hoc query results).
    pub grid_color_rules: BTreeMap<String, Vec<GridColorRule>>,
    /// The client-side virtual structures (虚拟唯一键/虚拟外键) per table, keyed by
    /// connection/database/table.
    pub grid_virtual_structures: BTreeMap<String, GridVirtualStructure>,
    /// The saved default filter/order settings (保存过滤设置) per table, keyed by
    /// connection/database/table.
    pub grid_saved_filters: BTreeMap<String, GridSavedFilter>,
    /// Whether the grid header shows each column's comment under its name.
    pub grid_show_comments: bool,
    /// Whether grid cells show whitespace as visible symbols (空格→·, 换行→¶, Tab→»).
    pub grid_show_whitespace: bool,
    /// Whether selecting a single cell highlights every other cell holding the same value.
    pub grid_mark_value_occurrences: bool,
    /// Whether grid cell text is coloured by the column's data type.
    pub grid_colorize_types: bool,
    /// Whether column headers show the column's ordinal position after its name.
    pub grid_show_column_position: bool,
    /// Whether sortable column headers always show their sort indicator.
    pub grid_show_attribute_ordering: bool,
    /// Whether complex columns (arrays, composites) are visualized with expand/collapse icons and
    /// nested child rows (DBeaver `RESULT_TRANSFORM_COMPLEX_TYPES`).
    pub grid_visualize_complex_columns: bool,
    /// Whether odd row batches get the alternate row background.
    pub grid_show_odd_rows: bool,
    /// How many rows share one odd/even batch in the row alternation.
    pub grid_row_batch_size: u32,
    /// Whether rows owning selected cells get the selection tint.
    pub grid_highlight_selected_rows: bool,
    /// Whether boolean values render as checkboxes.
    pub grid_show_boolean_as_checkbox: bool,
    /// Whether clicking a boolean checkbox toggles its value.
    pub grid_click_toggle_boolean: bool,
    /// Whether numeric values are right-aligned.
    pub grid_right_justify_numbers: bool,
    /// Whether datetime values are right-aligned.
    pub grid_right_justify_datetime: bool,
    /// What a double click on a cell does.
    pub grid_double_click_behavior: GridDoubleClickBehavior,
    /// Whether Enter in an inline editor moves to the next cell and keeps editing.
    pub grid_inline_enter: bool,
    /// Whether automatic column widths fit the values only (ignoring the column name).
    pub grid_calc_column_width_by_values: bool,
    /// Maximum share (%) an auto-sized column may take of the grid width.
    pub grid_max_column_def_width: u32,
    /// Whether the result grid's Find All ("Show matching only") quick filter re-applies while
    /// typing.
    pub grid_find_all_interactive: bool,
    /// The last settings used by the grid's Advanced Copy dialog.
    pub grid_copy_settings: GridCopySettings,
    /// The last settings used by the grid's Advanced Paste dialog.
    pub grid_paste_settings: GridPasteSettings,
    /// DBeaver's `BooleanStyleSet`: how boolean values render when shown as checkboxes.
    pub boolean_style: BooleanStyleSettings,
    /// SQL templates: user-created/overridden templates and removed built-ins.
    pub sql_templates: SqlTemplateSettings,
    /// Hidden columns of the 属性 pane's editable grids, keyed by page (`columns`, `indexes`,
    /// `foreign_keys`, `constraints`, `triggers`, `partitions`).
    pub props_hidden_columns: BTreeMap<String, Vec<String>>,
    /// The keymap overrides edited on the Options window's 快捷键 page: command id -> gpui
    /// keystroke strings (`"secondary-r"`). Commands not listed keep their built-in keystrokes;
    /// an empty list unbinds the command.
    pub shortcuts: BTreeMap<String, Vec<String>>,
    /// Keep each list's own search text (表 / 视图 / 函数 / 查询) when switching tabs or databases
    /// (off: switching clears them, so coming back shows every object).
    pub preserve_object_search: bool,
    /// Restore the previous session (open connections, query tabs, open databases and table tabs)
    /// on the next start.
    pub restore_session: bool,
    /// Open connections, databases, tables and the other tree/list objects with a single click
    /// (off: double-click, the default).
    pub single_click_open: bool,
    /// The most statements one query run may execute, against accidents (0: no limit).
    pub max_statements_per_run: u32,
    /// The most rows one query-editor result set keeps in memory (0: no limit). Drivers drop
    /// further rows as they stream the answer, so memory stays bounded; the grid notes the cut.
    pub query_max_rows: u32,
    /// Stop a script at its first failing statement (off: run the rest and report each).
    pub stop_on_error: bool,
    /// Open the query editor's 输出 panel when the server sends new output.
    pub sql_output_auto_show: bool,
    /// Clear the 输出 panel before each query/script run.
    pub sql_output_clear_before_execute: bool,
    /// Apply each value-viewer edit to the cell at once (the viewer's 自动应用值).
    pub grid_value_auto_apply: bool,
    /// The value viewer's 自动换行 setting.
    pub grid_value_word_wrap: bool,
    /// The value viewer's 自动格式化 setting (pretty-print JSON on load).
    pub grid_value_auto_format: bool,
    /// The value viewer's 保存紧凑值 setting (write JSON back without whitespace).
    pub grid_value_minify: bool,
    /// The value viewer panel's height in px.
    pub grid_value_height: f32,
    /// The value viewer's per-column representation, keyed by connection, table and column.
    pub grid_value_views: BTreeMap<String, String>,
    /// The most text (in KB) the value viewer loads into its editor.
    pub grid_value_max_text_kb: u32,
    /// AI assistant provider API mode: `"auto"`, `"chat"` (Chat Completions) or `"responses"`.
    pub ai_api_style: String,
    /// OpenAI-compatible base URL (the part before `/chat/completions` or `/responses`).
    pub ai_base_url: String,
    /// Provider model name.
    pub ai_model: String,
    /// Whether the selected connection's schema is attached to AI prompts.
    pub ai_schema_context: bool,
    /// Whether the local MCP server is enabled. Off by default; loopback only.
    pub mcp_enabled: bool,
    /// Local MCP server port (127.0.0.1).
    pub mcp_port: u16,
    /// GitHub repository page queried by the online update check (official or mirror).
    pub update_repo_url: String,
    /// Check for a newer release automatically at startup (DBeaver's `ui.auto.update.check`).
    pub update_auto_check: bool,
    /// Release tag the automatic update check stays quiet about ("忽略此版本").
    pub update_ignored_version: String,
    /// The connection tree's persisted filter text (DBeaver `NavigatorStatePersister`'s
    /// `filterText`, restored across restarts).
    pub navigator_filter_text: String,
    /// The connection tree's filter scope: `"connection"`, `"container"` or `"object"` (DBeaver's
    /// `filterType`; the object scope matches tables, procedures and the like).
    pub navigator_filter_type: String,
    /// Whether the connection tree lists connected connections only
    /// (DBeaver's "Show connected only" filter toggle).
    pub navigator_filter_connected: bool,
    /// Whether executed statements are appended to a daily audit log file under the data
    /// directory's `logs/` folder (DBeaver's Query Manager "Save log to file(s)",
    /// `qm.storeLogs`; off by default).
    pub audit_log_enabled: bool,
    /// How many days of audit log files to keep (DBeaver's `qm.historyDays`); older daily
    /// files are deleted at startup.
    pub audit_log_days: u32,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme: ThemeSetting::default(),
            theme_light: None,
            theme_dark: None,
            language: LanguageSetting::default(),
            show_info_pane: false,
            sql_safety_enabled: true,
            sql_safety_rules: BTreeMap::new(),
            view_modes: BTreeMap::new(),
            editor_font_family: String::new(),
            editor_font_size: DEFAULT_EDITOR_FONT_SIZE,
            nav_font_family: String::new(),
            nav_font_size: DEFAULT_NAV_FONT_SIZE,
            main_font_family: String::new(),
            main_font_size: DEFAULT_NAV_FONT_SIZE,
            grid_font_family: String::new(),
            grid_font_size: DEFAULT_GRID_FONT_SIZE,
            ui_ctrl_wheel_zoom: true,
            compact_layout: false,
            editor_line_numbers: true,
            editor_word_wrap: true,
            editor_ctrl_wheel_zoom: true,
            expanded_connections: Vec::new(),
            expanded_databases: BTreeMap::new(),
            tree_folders_open: Vec::new(),
            groups: Vec::new(),
            connection_colors: BTreeMap::new(),
            database_remarks: BTreeMap::new(),
            connection_remarks: BTreeMap::new(),
            table_remarks: BTreeMap::new(),
            grid_field_layouts: BTreeMap::new(),
            grid_color_rules: BTreeMap::new(),
            grid_virtual_structures: BTreeMap::new(),
            grid_saved_filters: BTreeMap::new(),
            grid_show_comments: false,
            grid_show_whitespace: false,
            grid_mark_value_occurrences: false,
            grid_colorize_types: false,
            grid_show_column_position: false,
            grid_show_attribute_ordering: false,
            grid_visualize_complex_columns: true,
            grid_show_odd_rows: true,
            grid_row_batch_size: 1,
            grid_highlight_selected_rows: true,
            grid_show_boolean_as_checkbox: true,
            grid_click_toggle_boolean: true,
            grid_right_justify_numbers: true,
            grid_right_justify_datetime: true,
            grid_double_click_behavior: GridDoubleClickBehavior::InlineEditor,
            grid_inline_enter: false,
            grid_calc_column_width_by_values: false,
            grid_max_column_def_width: 30,
            grid_find_all_interactive: true,
            grid_copy_settings: GridCopySettings::default(),
            grid_paste_settings: GridPasteSettings::default(),
            boolean_style: BooleanStyleSettings::default(),
            sql_templates: SqlTemplateSettings::default(),
            props_hidden_columns: BTreeMap::new(),
            shortcuts: BTreeMap::new(),
            preserve_object_search: true,
            restore_session: true,
            single_click_open: false,
            max_statements_per_run: DEFAULT_MAX_STATEMENTS,
            query_max_rows: DEFAULT_QUERY_MAX_ROWS,
            stop_on_error: false,
            sql_output_auto_show: true,
            sql_output_clear_before_execute: false,
            grid_value_auto_apply: true,
            grid_value_word_wrap: false,
            grid_value_auto_format: false,
            grid_value_minify: false,
            grid_value_height: default_value_panel_height(),
            grid_value_views: BTreeMap::new(),
            grid_value_max_text_kb: default_value_max_text_kb(),
            ai_api_style: default_ai_api_style(),
            ai_base_url: default_ai_base_url(),
            ai_model: default_ai_model(),
            ai_schema_context: true,
            mcp_enabled: false,
            mcp_port: DEFAULT_MCP_PORT,
            update_repo_url: default_update_repo_url(),
            update_auto_check: true,
            update_ignored_version: String::new(),
            navigator_filter_text: String::new(),
            navigator_filter_type: String::new(),
            navigator_filter_connected: false,
            audit_log_enabled: false,
            audit_log_days: default_audit_log_days(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct QueriesFile {
    version: u32,
    #[serde(default)]
    queries: Vec<SavedQuery>,
}

impl Default for QueriesFile {
    fn default() -> Self {
        Self {
            version: QUERIES_VERSION,
            queries: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BackupsFile {
    version: u32,
    #[serde(default)]
    backups: Vec<SavedBackup>,
}

/// The last database list seen for each connection (keyed by `ConnectionProfile::id`), so the save
/// dialog can offer databases without opening the connection.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct DatabasesFile {
    version: u32,
    #[serde(default)]
    databases: BTreeMap<String, Vec<String>>,
}

/// The pointer kept in the home directory when the data lives elsewhere.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct DataDirFile {
    version: u32,
    path: PathBuf,
}

impl Default for BackupsFile {
    fn default() -> Self {
        Self {
            version: BACKUPS_VERSION,
            backups: Vec::new(),
        }
    }
}

/// A data-directory move whose entries have been copied but whose pointer has not been written
/// yet. The caller can copy on a blocking pool and then [`PendingDataDir::finish`] on the UI
/// thread, where the final reconcile sees a stable file set.
#[derive(Debug)]
pub struct PendingDataDir {
    home: PathBuf,
    source: PathBuf,
    target: PathBuf,
    source_canonical: PathBuf,
    home_canonical: PathBuf,
    /// The source and target resolve to the same directory; only the pointer needs recording.
    same: bool,
    entries: Vec<std::ffi::OsString>,
    /// Each copied file's size and modification time at manifest time. Files whose source stamp
    /// did not change since then are already up to date in the target.
    manifest: BTreeMap<PathBuf, (u64, Option<std::time::SystemTime>)>,
}

impl ConfigStore {
    /// The normal per-user configuration directory.
    ///
    /// `DBEAR_CONFIG_DIR` overrides it. The app itself does not need the override; it exists so
    /// tests (and a portable install) can point the whole store — connections, secrets and
    /// session — at a temporary directory instead of the user's real one.
    pub fn new() -> ConfigResult<Self> {
        let home = match std::env::var_os("DBEAR_CONFIG_DIR") {
            Some(root) if !root.is_empty() => PathBuf::from(root),
            _ => {
                let dirs = ProjectDirs::from("", "", "dbear").ok_or(ConfigError::NoConfigDir)?;
                dirs.config_dir().to_path_buf()
            }
        };
        let root = load_data_dir(&home).unwrap_or_else(|| home.clone());
        Ok(Self { home, root })
    }

    /// A store rooted at `root`, for tests and tools that already know the directory.
    pub fn with_root(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self {
            home: root.clone(),
            root,
        }
    }

    /// The OS configuration directory: where the `data-dir.json` pointer is kept. It stays put
    /// when the data directory moves.
    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 用户主题文件所在的目录：配置目录下的 `themes`。目录不存在时读不到主题。
    pub fn themes_dir(&self) -> PathBuf {
        self.root.join("themes")
    }

    /// The pointer file recording a custom data directory, if one was chosen.
    pub fn data_dir_pointer_path(&self) -> PathBuf {
        self.home.join(DATA_DIR_FILE)
    }

    /// Copy every user-data entry to `root` and return a move that can be finished later.
    ///
    /// The data directory is not switched yet: the pointer is written by
    /// [`PendingDataDir::finish`], after the app has reconciled any edits made while the copy ran.
    /// A failed copy removes its own partial target entries and leaves the source untouched.
    pub fn copy_data_dir(&self, root: impl Into<PathBuf>) -> ConfigResult<PendingDataDir> {
        let target = root.into();
        let target = if target.is_absolute() {
            target
        } else {
            std::path::absolute(&target)?
        };
        fs::create_dir_all(&target)?;
        let target_canonical = fs::canonicalize(&target)?;
        let source = fs::canonicalize(&self.root).unwrap_or_else(|_| self.root.clone());
        let home = fs::canonicalize(&self.home).unwrap_or_else(|_| self.home.clone());

        if source == target_canonical {
            return Ok(PendingDataDir {
                home: self.home.clone(),
                source: self.root.clone(),
                target,
                source_canonical: source,
                home_canonical: home,
                same: true,
                entries: Vec::new(),
                manifest: BTreeMap::new(),
            });
        }
        if target_canonical.starts_with(&source) || source.starts_with(&target_canonical) {
            return Err(ConfigError::DataDirNested);
        }
        // Keep the data directory and the pointer directory separate: a data directory that
        // contains (or sits inside) the pointer directory would drag the pointer into a later
        // move. Selecting the pointer directory itself is how 恢复默认 works.
        if target_canonical != home
            && (target_canonical.starts_with(&home) || home.starts_with(&target_canonical))
        {
            return Err(ConfigError::DataDirOutsideHome);
        }

        // Preflight every entry so a name collision fails before anything is copied.
        let mut entries: Vec<std::ffi::OsString> = Vec::new();
        if self.root.exists() {
            for entry in fs::read_dir(&self.root)? {
                let entry = entry?;
                let name = entry.file_name();
                let name_text = name.to_string_lossy();
                if name_text == DATA_DIR_FILE || name_text == format!("{DATA_DIR_FILE}.tmp") {
                    continue;
                }
                if target.join(&name).exists() {
                    return Err(ConfigError::DataDirConflict(
                        target.join(&name).display().to_string(),
                    ));
                }
                entries.push(name);
            }
        }

        // Record the source stamps before copying: a file edited while the copy runs then looks
        // changed to `finish` and is copied again.
        let mut manifest = BTreeMap::new();
        for name in &entries {
            collect_manifest(&self.root, Path::new(name), &mut manifest)?;
        }

        // Copy first. A failure removes whatever this call copied and leaves the original intact.
        for name in &entries {
            let source_entry = self.root.join(name);
            let destination = target.join(name);
            if let Err(error) = copy_entry(&source_entry, &destination) {
                for name in &entries {
                    let _ = remove_entry(&target.join(name));
                }
                return Err(ConfigError::Io(error));
            }
        }

        Ok(PendingDataDir {
            home: self.home.clone(),
            source: self.root.clone(),
            target,
            source_canonical: source,
            home_canonical: home,
            same: false,
            entries,
            manifest,
        })
    }

    /// Move every user-data entry synchronously to `root` and return a store rooted there.
    pub fn relocate_to(&self, root: impl Into<PathBuf>) -> ConfigResult<Self> {
        self.copy_data_dir(root)?.finish()
    }

    /// Write (or clear) the custom data-directory pointer in the home directory.
    fn record_data_dir(&self, root: &Path) -> ConfigResult<()> {
        fs::create_dir_all(&self.home)?;
        let pointer = self.data_dir_pointer_path();
        let home = fs::canonicalize(&self.home).unwrap_or_else(|_| self.home.clone());
        let root_canonical = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        if root_canonical == home {
            if pointer.exists() {
                fs::remove_file(pointer)?;
            }
            return Ok(());
        }
        let file = DataDirFile {
            version: DATA_DIR_VERSION,
            path: root.to_path_buf(),
        };
        let contents = serde_json::to_string_pretty(&file)?;
        write_atomic(&pointer, contents.as_bytes())?;
        Ok(())
    }

    pub fn profiles_path(&self) -> PathBuf {
        self.root.join(PROFILES_FILE)
    }

    pub fn settings_path(&self) -> PathBuf {
        self.root.join(SETTINGS_FILE)
    }

    pub fn session_path(&self) -> PathBuf {
        self.root.join(SESSION_FILE)
    }

    /// The last saved workspace session; empty when there is none or it cannot be read (a damaged
    /// session must never stop the app from starting).
    pub fn load_session(&self) -> WorkspaceSession {
        fs::read_to_string(self.session_path())
            .ok()
            .and_then(|contents| serde_json::from_str::<SessionFile>(&contents).ok())
            .map(|file| file.session)
            .unwrap_or_default()
    }

    /// Save the workspace session atomically (write a temporary file, then rename it over the old
    /// one), so a crash mid-write never leaves a half-written session.
    pub fn save_session(&self, session: &WorkspaceSession) -> ConfigResult<()> {
        fs::create_dir_all(&self.root)?;
        let file = SessionFile {
            version: SESSION_VERSION,
            session: session.clone(),
        };
        let contents = serde_json::to_string_pretty(&file)?;
        write_atomic(&self.session_path(), contents.as_bytes())?;
        Ok(())
    }

    pub fn queries_path(&self) -> PathBuf {
        self.root.join(QUERIES_FILE)
    }

    /// The root directory of saved queries. Each query is a `.sql` file under
    /// `<root>/queries/<connection_id>/<database>/<name>.sql`, or under an extra
    /// `<schema>/` segment when the query was saved while a schema was selected. A group query is
    /// filed under `<root>/queries/_groups/<group_id>/<name>.sql`.
    pub fn queries_dir(&self) -> PathBuf {
        self.root.join(QUERIES_DIR)
    }

    /// The file a saved query is written to. A `schema` files the query one level deeper. A group
    /// query lives under `_groups/<group_id>/` instead of a connection/database folder.
    pub fn query_file_path(
        &self,
        connection_id: &str,
        database: &str,
        schema: Option<&str>,
        name: &str,
    ) -> PathBuf {
        let mut path = self
            .queries_dir()
            .join(sanitize_component(connection_id))
            .join(sanitize_component(database));
        if let Some(schema) = schema.filter(|schema| !schema.is_empty()) {
            path = path.join(sanitize_component(schema));
        }
        path.join(format!("{}.sql", sanitize_component(name)))
    }

    /// The folder holding group queries, one subfolder per connection-tree group.
    pub fn group_queries_dir(&self) -> PathBuf {
        self.queries_dir().join("_groups")
    }

    /// The file a saved group query is written to: `queries/_groups/<group_id>/<name>.sql`.
    pub fn group_query_file_path(&self, group_id: u64, name: &str) -> PathBuf {
        self.group_queries_dir()
            .join(group_id.to_string())
            .join(format!("{}.sql", sanitize_component(name)))
    }

    /// Write (or overwrite) one saved query's `.sql` file.
    pub fn save_query_file(&self, query: &SavedQuery) -> ConfigResult<PathBuf> {
        let path = match query.group_id {
            Some(group_id) => self.group_query_file_path(group_id, &query.name),
            None => self.query_file_path(
                &query.connection_id,
                &query.database,
                query.schema.as_deref(),
                &query.name,
            ),
        };
        write_atomic(&path, query.sql.as_bytes())?;
        Ok(path)
    }

    /// Remove one saved query's `.sql` file.
    pub fn delete_query_file(&self, query: &SavedQuery) -> ConfigResult<()> {
        let path = match query.group_id {
            Some(group_id) => self.group_query_file_path(group_id, &query.name),
            None => self.query_file_path(
                &query.connection_id,
                &query.database,
                query.schema.as_deref(),
                &query.name,
            ),
        };
        if path.exists() {
            fs::remove_file(path)?;
        }
        Ok(())
    }

    /// Move a set of legacy `queries.json` entries into the per-file tree (once). The old file is
    /// renamed to `queries.json.bak` so the migration does not run again.
    pub fn migrate_legacy_queries(&self) -> ConfigResult<()> {
        let path = self.queries_path();
        if !path.exists() {
            return Ok(());
        }
        if let Ok(contents) = fs::read_to_string(&path)
            && let Ok(file) = serde_json::from_str::<QueriesFile>(&contents)
        {
            for query in &file.queries {
                let _ = self.save_query_file(query);
            }
        }
        let _ = fs::rename(&path, self.root.join(format!("{QUERIES_FILE}.bak")));
        Ok(())
    }

    /// The root directory of this app's NB3 backups. Files live under
    /// `<root>/backups/<connection_id>/<database>/<name>.nb3`.
    pub fn backups_dir(&self) -> PathBuf {
        self.root.join(BACKUPS_DIR)
    }

    pub fn load_profiles(&self) -> ConfigResult<Vec<ConnectionProfile>> {
        let path = self.profiles_path();
        if !path.exists() {
            return Ok(Vec::new());
        }
        let contents = fs::read_to_string(path)?;
        let file: ProfilesFile = serde_json::from_str(&contents)?;
        Ok(migrate(file).profiles)
    }

    pub fn save_profiles(&self, profiles: &[ConnectionProfile]) -> ConfigResult<()> {
        fs::create_dir_all(&self.root)?;
        let file = ProfilesFile {
            version: CURRENT_VERSION,
            profiles: profiles.to_vec(),
        };
        let contents = serde_json::to_string_pretty(&file)?;
        write_atomic(&self.profiles_path(), contents.as_bytes())?;
        Ok(())
    }

    pub fn load_secrets(&self) -> ConfigResult<BTreeMap<String, String>> {
        secrets::load(&self.root)
    }

    pub fn save_secrets(&self, secrets: &BTreeMap<String, String>) -> ConfigResult<()> {
        secrets::save(&self.root, secrets)
    }

    /// Encrypt one profile field before `connections.json` is written.
    pub fn protect_secret(&self, plaintext: &str) -> ConfigResult<String> {
        secrets::protect_field(&self.root, plaintext)
    }

    /// Decrypt one profile field read from `connections.json`: `Ok(None)` for a plain legacy
    /// value, an error when a protected value cannot be decrypted.
    pub fn unprotect_secret(&self, value: &str) -> ConfigResult<Option<String>> {
        secrets::unprotect_field(&self.root, value)
    }

    pub fn load_settings(&self) -> ConfigResult<AppSettings> {
        let path = self.settings_path();
        if !path.exists() {
            return Ok(AppSettings::default());
        }
        let contents = fs::read_to_string(path)?;
        let file: SettingsFile = serde_json::from_str(&contents)?;
        Ok(AppSettings {
            theme: file.theme,
            theme_light: file.theme_light,
            theme_dark: file.theme_dark,
            language: file.language,
            show_info_pane: file.show_info_pane,
            sql_safety_enabled: file.sql_safety_enabled,
            sql_safety_rules: file.sql_safety_rules,
            view_modes: file.view_modes,
            editor_font_family: file.editor_font_family,
            editor_font_size: file.editor_font_size,
            nav_font_family: file.nav_font_family,
            nav_font_size: file.nav_font_size,
            main_font_family: file.main_font_family,
            main_font_size: file.main_font_size,
            grid_font_family: file.grid_font_family,
            grid_font_size: file.grid_font_size,
            ui_ctrl_wheel_zoom: file.ui_ctrl_wheel_zoom,
            compact_layout: file.compact_layout,
            editor_line_numbers: file.editor_line_numbers,
            editor_word_wrap: file.editor_word_wrap,
            editor_ctrl_wheel_zoom: file.editor_ctrl_wheel_zoom,
            expanded_connections: file.expanded_connections,
            expanded_databases: file.expanded_databases,
            tree_folders_open: file.tree_folders_open,
            groups: file.groups,
            connection_colors: file.connection_colors,
            database_remarks: file.database_remarks,
            connection_remarks: file.connection_remarks,
            table_remarks: file.table_remarks,
            grid_field_layouts: file.grid_field_layouts,
            grid_color_rules: file.grid_color_rules,
            grid_virtual_structures: file.grid_virtual_structures,
            grid_saved_filters: file.grid_saved_filters,
            grid_show_comments: file.grid_show_comments,
            grid_show_whitespace: file.grid_show_whitespace,
            grid_mark_value_occurrences: file.grid_mark_value_occurrences,
            grid_colorize_types: file.grid_colorize_types,
            grid_show_column_position: file.grid_show_column_position,
            grid_show_attribute_ordering: file.grid_show_attribute_ordering,
            grid_visualize_complex_columns: file.grid_visualize_complex_columns,
            grid_show_odd_rows: file.grid_show_odd_rows,
            grid_row_batch_size: file.grid_row_batch_size,
            grid_highlight_selected_rows: file.grid_highlight_selected_rows,
            grid_show_boolean_as_checkbox: file.grid_show_boolean_as_checkbox,
            grid_click_toggle_boolean: file.grid_click_toggle_boolean,
            grid_right_justify_numbers: file.grid_right_justify_numbers,
            grid_right_justify_datetime: file.grid_right_justify_datetime,
            grid_double_click_behavior: file.grid_double_click_behavior,
            grid_inline_enter: file.grid_inline_enter,
            grid_calc_column_width_by_values: file.grid_calc_column_width_by_values,
            grid_max_column_def_width: file.grid_max_column_def_width,
            grid_find_all_interactive: file.grid_find_all_interactive,
            grid_copy_settings: file.grid_copy_settings,
            grid_paste_settings: file.grid_paste_settings,
            boolean_style: file.boolean_style,
            sql_templates: file.sql_templates,
            props_hidden_columns: file.props_hidden_columns,
            shortcuts: fold_legacy_shortcuts(
                file.shortcuts,
                file.run_shortcut,
                file.run_selected_shortcut,
            ),
            preserve_object_search: file.preserve_object_search
                || file.version < PRESERVE_OBJECT_SEARCH_SINCE,
            restore_session: file.restore_session,
            single_click_open: file.single_click_open,
            max_statements_per_run: file.max_statements_per_run,
            query_max_rows: file.query_max_rows,
            stop_on_error: file.stop_on_error,
            sql_output_auto_show: file.sql_output_auto_show,
            sql_output_clear_before_execute: file.sql_output_clear_before_execute,
            grid_value_auto_apply: file.grid_value_auto_apply,
            grid_value_word_wrap: file.grid_value_word_wrap,
            grid_value_auto_format: file.grid_value_auto_format,
            grid_value_minify: file.grid_value_minify,
            grid_value_height: sanitize_value_panel_height(file.grid_value_height),
            grid_value_views: file.grid_value_views,
            grid_value_max_text_kb: sanitize_value_max_text_kb(file.grid_value_max_text_kb),
            ai_api_style: file.ai_api_style,
            ai_base_url: file.ai_base_url,
            ai_model: file.ai_model,
            ai_schema_context: file.ai_schema_context,
            mcp_enabled: file.mcp_enabled,
            mcp_port: file.mcp_port,
            update_repo_url: normalize_update_repo_url(&file.update_repo_url),
            update_auto_check: file.update_auto_check,
            update_ignored_version: file.update_ignored_version.trim().to_string(),
            navigator_filter_text: file.navigator_filter_text,
            navigator_filter_type: file.navigator_filter_type,
            navigator_filter_connected: file.navigator_filter_connected,
            audit_log_enabled: file.audit_log_enabled,
            audit_log_days: file.audit_log_days,
        })
    }

    pub fn save_settings(&self, settings: &AppSettings) -> ConfigResult<()> {
        fs::create_dir_all(&self.root)?;
        let file = SettingsFile {
            version: SETTINGS_VERSION,
            theme: settings.theme,
            theme_light: settings.theme_light.clone(),
            theme_dark: settings.theme_dark.clone(),
            language: settings.language,
            show_info_pane: settings.show_info_pane,
            sql_safety_enabled: settings.sql_safety_enabled,
            sql_safety_rules: settings.sql_safety_rules.clone(),
            view_modes: settings.view_modes.clone(),
            editor_font_family: settings.editor_font_family.clone(),
            editor_font_size: settings.editor_font_size,
            nav_font_family: settings.nav_font_family.clone(),
            nav_font_size: settings.nav_font_size,
            main_font_family: settings.main_font_family.clone(),
            main_font_size: settings.main_font_size,
            grid_font_family: settings.grid_font_family.clone(),
            grid_font_size: settings.grid_font_size,
            ui_ctrl_wheel_zoom: settings.ui_ctrl_wheel_zoom,
            compact_layout: settings.compact_layout,
            editor_line_numbers: settings.editor_line_numbers,
            editor_word_wrap: settings.editor_word_wrap,
            editor_ctrl_wheel_zoom: settings.editor_ctrl_wheel_zoom,
            expanded_connections: settings.expanded_connections.clone(),
            expanded_databases: settings.expanded_databases.clone(),
            tree_folders_open: settings.tree_folders_open.clone(),
            groups: settings.groups.clone(),
            connection_colors: settings.connection_colors.clone(),
            database_remarks: settings.database_remarks.clone(),
            connection_remarks: settings.connection_remarks.clone(),
            table_remarks: settings.table_remarks.clone(),
            grid_field_layouts: settings.grid_field_layouts.clone(),
            grid_color_rules: settings.grid_color_rules.clone(),
            grid_virtual_structures: settings.grid_virtual_structures.clone(),
            grid_saved_filters: settings.grid_saved_filters.clone(),
            grid_show_comments: settings.grid_show_comments,
            grid_show_whitespace: settings.grid_show_whitespace,
            grid_mark_value_occurrences: settings.grid_mark_value_occurrences,
            grid_colorize_types: settings.grid_colorize_types,
            grid_show_column_position: settings.grid_show_column_position,
            grid_show_attribute_ordering: settings.grid_show_attribute_ordering,
            grid_visualize_complex_columns: settings.grid_visualize_complex_columns,
            grid_show_odd_rows: settings.grid_show_odd_rows,
            grid_row_batch_size: settings.grid_row_batch_size,
            grid_highlight_selected_rows: settings.grid_highlight_selected_rows,
            grid_show_boolean_as_checkbox: settings.grid_show_boolean_as_checkbox,
            grid_click_toggle_boolean: settings.grid_click_toggle_boolean,
            grid_right_justify_numbers: settings.grid_right_justify_numbers,
            grid_right_justify_datetime: settings.grid_right_justify_datetime,
            grid_double_click_behavior: settings.grid_double_click_behavior,
            grid_inline_enter: settings.grid_inline_enter,
            grid_calc_column_width_by_values: settings.grid_calc_column_width_by_values,
            grid_max_column_def_width: settings.grid_max_column_def_width,
            grid_find_all_interactive: settings.grid_find_all_interactive,
            grid_copy_settings: settings.grid_copy_settings.clone(),
            grid_paste_settings: settings.grid_paste_settings.clone(),
            boolean_style: settings.boolean_style.clone(),
            sql_templates: settings.sql_templates.clone(),
            props_hidden_columns: settings.props_hidden_columns.clone(),
            shortcuts: settings.shortcuts.clone(),
            preserve_object_search: settings.preserve_object_search,
            restore_session: settings.restore_session,
            single_click_open: settings.single_click_open,
            max_statements_per_run: settings.max_statements_per_run,
            query_max_rows: settings.query_max_rows,
            stop_on_error: settings.stop_on_error,
            sql_output_auto_show: settings.sql_output_auto_show,
            sql_output_clear_before_execute: settings.sql_output_clear_before_execute,
            grid_value_auto_apply: settings.grid_value_auto_apply,
            grid_value_word_wrap: settings.grid_value_word_wrap,
            grid_value_auto_format: settings.grid_value_auto_format,
            grid_value_minify: settings.grid_value_minify,
            grid_value_height: sanitize_value_panel_height(settings.grid_value_height),
            grid_value_views: settings.grid_value_views.clone(),
            grid_value_max_text_kb: sanitize_value_max_text_kb(settings.grid_value_max_text_kb),
            ai_api_style: settings.ai_api_style.clone(),
            ai_base_url: settings.ai_base_url.clone(),
            ai_model: settings.ai_model.clone(),
            ai_schema_context: settings.ai_schema_context,
            mcp_enabled: settings.mcp_enabled,
            mcp_port: settings.mcp_port,
            update_repo_url: normalize_update_repo_url(&settings.update_repo_url),
            update_auto_check: settings.update_auto_check,
            update_ignored_version: settings.update_ignored_version.trim().to_string(),
            navigator_filter_text: settings.navigator_filter_text.clone(),
            navigator_filter_type: settings.navigator_filter_type.clone(),
            navigator_filter_connected: settings.navigator_filter_connected,
            audit_log_enabled: settings.audit_log_enabled,
            audit_log_days: settings.audit_log_days,
            run_shortcut: None,
            run_selected_shortcut: None,
        };
        let contents = serde_json::to_string_pretty(&file)?;
        write_atomic(&self.settings_path(), contents.as_bytes())?;
        Ok(())
    }

    pub fn load_queries(&self) -> ConfigResult<Vec<SavedQuery>> {
        let path = self.queries_path();
        if !path.exists() {
            return Ok(Vec::new());
        }
        let contents = fs::read_to_string(path)?;
        let file: QueriesFile = serde_json::from_str(&contents)?;
        Ok(file.queries)
    }

    pub fn save_queries(&self, queries: &[SavedQuery]) -> ConfigResult<()> {
        fs::create_dir_all(&self.root)?;
        let file = QueriesFile {
            version: QUERIES_VERSION,
            queries: queries.to_vec(),
        };
        let contents = serde_json::to_string_pretty(&file)?;
        write_atomic(&self.queries_path(), contents.as_bytes())?;
        Ok(())
    }

    pub fn load_backups(&self) -> ConfigResult<Vec<SavedBackup>> {
        let path = self.root.join(BACKUPS_FILE);
        if !path.exists() {
            return Ok(Vec::new());
        }
        let contents = fs::read_to_string(path)?;
        let file: BackupsFile = serde_json::from_str(&contents)?;
        Ok(file.backups)
    }

    pub fn save_backups(&self, backups: &[SavedBackup]) -> ConfigResult<()> {
        fs::create_dir_all(&self.root)?;
        let file = BackupsFile {
            version: BACKUPS_VERSION,
            backups: backups.to_vec(),
        };
        let contents = serde_json::to_string_pretty(&file)?;
        write_atomic(&self.root.join(BACKUPS_FILE), contents.as_bytes())?;
        Ok(())
    }

    /// The remembered database names per connection profile id.
    pub fn load_database_cache(&self) -> ConfigResult<BTreeMap<String, Vec<String>>> {
        let path = self.root.join(DATABASES_FILE);
        if !path.exists() {
            return Ok(BTreeMap::new());
        }
        let contents = fs::read_to_string(path)?;
        let file: DatabasesFile = serde_json::from_str(&contents)?;
        Ok(file.databases)
    }

    pub fn save_database_cache(
        &self,
        databases: &BTreeMap<String, Vec<String>>,
    ) -> ConfigResult<()> {
        fs::create_dir_all(&self.root)?;
        let file = DatabasesFile {
            version: DATABASES_VERSION,
            databases: databases.clone(),
        };
        let contents = serde_json::to_string_pretty(&file)?;
        write_atomic(&self.root.join(DATABASES_FILE), contents.as_bytes())?;
        Ok(())
    }
}

/// The custom data directory recorded in `home`, when its directory is reachable. A pointer whose
/// directory is missing (an unplugged drive, for instance) falls back to the default location so
/// the app can still start; the pointer itself is left in place for the next launch.
fn load_data_dir(home: &Path) -> Option<PathBuf> {
    let contents = fs::read_to_string(home.join(DATA_DIR_FILE)).ok()?;
    let file: DataDirFile = serde_json::from_str(&contents).ok()?;
    if file.path.is_dir() {
        return Some(file.path);
    }
    // A deleted data folder whose parent still exists is recreated instead of silently switching
    // back to the default location.
    if file.path.parent().is_some_and(Path::is_dir) {
        fs::create_dir_all(&file.path).ok()?;
        if file.path.is_dir() {
            return Some(file.path);
        }
    }
    None
}

/// Copy a file or directory tree, used when the data directory moves to another volume.
fn copy_entry(source: &Path, destination: &Path) -> std::io::Result<()> {
    let metadata = fs::symlink_metadata(source)?;
    if metadata.is_dir() {
        fs::create_dir_all(destination)?;
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            copy_entry(&entry.path(), &destination.join(entry.file_name()))?;
        }
        Ok(())
    } else if metadata.is_file() {
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(source, destination)?;
        Ok(())
    } else {
        Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "unsupported file type in the data directory",
        ))
    }
}

/// Remove a copied file or directory tree again; only used to roll back a failed move.
fn remove_entry(path: &Path) -> std::io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

impl PendingDataDir {
    /// Reconcile edits made while the copy ran, write the pointer and drop the old entries.
    ///
    /// This runs on the caller's thread (the UI thread in the app), so no new edits can slip in
    /// between the reconcile and the pointer switch.
    pub fn finish(self) -> ConfigResult<ConfigStore> {
        let store = ConfigStore {
            home: self.home.clone(),
            root: self.target.clone(),
        };
        if self.same {
            store.record_data_dir(&self.target)?;
            return Ok(store);
        }
        // The app can create a whole new top-level entry (a first backup folder, a new session
        // file) while the copy runs; reconcile those too.
        let mut entries = self.entries.clone();
        if self.source.exists() {
            for entry in fs::read_dir(&self.source)? {
                let entry = entry?;
                let name = entry.file_name();
                let name_text = name.to_string_lossy();
                if name_text == DATA_DIR_FILE || name_text == format!("{DATA_DIR_FILE}.tmp") {
                    continue;
                }
                if !entries.contains(&name) {
                    if self.target.join(&name).exists() {
                        for name in &entries {
                            let _ = remove_entry(&self.target.join(name));
                        }
                        return Err(ConfigError::DataDirConflict(
                            self.target.join(&name).display().to_string(),
                        ));
                    }
                    entries.push(name);
                }
            }
        }
        // A file deleted (or replaced by a directory) while the copy ran must not survive in the
        // target. Only paths recorded in the manifest are touched, never user files.
        for relative in self.manifest.keys() {
            if !self.source.join(relative).is_file() {
                let target = self.target.join(relative);
                if target.exists() {
                    let _ = remove_entry(&target);
                }
            }
        }
        for name in &entries {
            if !self.source.join(name).exists() {
                let _ = remove_entry(&self.target.join(name));
                continue;
            }
            if let Err(error) =
                reconcile_entry(&self.source, &self.target, Path::new(name), &self.manifest)
            {
                for name in &entries {
                    let _ = remove_entry(&self.target.join(name));
                }
                return Err(ConfigError::Io(error));
            }
        }
        if let Err(error) = store.record_data_dir(&self.target) {
            for name in &entries {
                let _ = remove_entry(&self.target.join(name));
            }
            return Err(error);
        }
        // The target is complete and the pointer is in place; the old entries are now only extra
        // copies, so a failed removal can be ignored.
        for name in &entries {
            let _ = remove_entry(&self.source.join(name));
        }
        if self.source_canonical != self.home_canonical {
            let _ = fs::remove_dir(&self.source);
        }
        Ok(store)
    }
}

/// Record every file's size and modification time under `relative`, so a later
/// [`reconcile_entry`] can skip the files that did not change while the copy ran.
fn collect_manifest(
    root: &Path,
    relative: &Path,
    manifest: &mut BTreeMap<PathBuf, (u64, Option<std::time::SystemTime>)>,
) -> std::io::Result<()> {
    let path = root.join(relative);
    let metadata = fs::symlink_metadata(&path)?;
    if metadata.is_dir() {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            collect_manifest(root, &relative.join(entry.file_name()), manifest)?;
        }
    } else if metadata.is_file() {
        manifest.insert(
            relative.to_path_buf(),
            (metadata.len(), metadata.modified().ok()),
        );
    }
    Ok(())
}

/// Bring one copied entry in line with the source, copying only files whose stamp changed since
/// the manifest was recorded and any file that appeared after it.
fn reconcile_entry(
    source_root: &Path,
    target_root: &Path,
    relative: &Path,
    manifest: &BTreeMap<PathBuf, (u64, Option<std::time::SystemTime>)>,
) -> std::io::Result<()> {
    let source = source_root.join(relative);
    let target = target_root.join(relative);
    let metadata = fs::symlink_metadata(&source)?;
    if metadata.is_dir() {
        fs::create_dir_all(&target)?;
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            reconcile_entry(
                source_root,
                target_root,
                &relative.join(entry.file_name()),
                manifest,
            )?;
        }
        Ok(())
    } else if metadata.is_file() {
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let stamp = (metadata.len(), metadata.modified().ok());
        let unchanged = manifest
            .get(relative)
            .is_some_and(|recorded| *recorded == stamp);
        if !(unchanged && target.is_file()) {
            fs::copy(source, target)?;
        }
        Ok(())
    } else {
        Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "unsupported file type in the data directory",
        ))
    }
}

/// Make a filesystem-safe path component from a connection id or database name.
fn sanitize_component(value: &str) -> String {
    value
        .chars()
        .map(|character| match character {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            _ => character,
        })
        .collect()
}

fn migrate(mut file: ProfilesFile) -> ProfilesFile {
    if file.version < CURRENT_VERSION {
        file.version = CURRENT_VERSION;
    }
    file
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn a_workspace_session_round_trips_and_tolerates_missing_fields() {
        let session = WorkspaceSession {
            connections: vec!["conn-1".to_string()],
            queries: vec![SessionQuery {
                connection_id: Some("conn-1".to_string()),
                sql: Some("SELECT 1;".to_string()),
                caret: 9,
                ..Default::default()
            }],
            tables: vec![SessionTable {
                connection_id: "conn-1".to_string(),
                database: "shop".to_string(),
                table: "orders".to_string(),
                is_view: false,
                page_index: 2,
            }],
            active: Some(SessionActive::Table(0)),
            databases: vec![SessionDatabase {
                connection_id: "conn-1".to_string(),
                database: "shop".to_string(),
            }],
            current_database: Some(SessionDatabase {
                connection_id: "conn-1".to_string(),
                database: "shop".to_string(),
            }),
        };
        let json = serde_json::to_string(&SessionFile {
            version: SESSION_VERSION,
            session: session.clone(),
        })
        .expect("serialize");
        let back: SessionFile = serde_json::from_str(&json).expect("parse");
        assert_eq!(back.session, session);

        let minimal: SessionFile = serde_json::from_str(r#"{ "version": 1 }"#).expect("minimal");
        assert_eq!(minimal.session, WorkspaceSession::default());
    }

    #[test]
    fn legacy_run_shortcuts_at_their_defaults_add_no_override() {
        let folded = fold_legacy_shortcuts(
            BTreeMap::new(),
            Some(LEGACY_RUN_DEFAULT.to_string()),
            Some(LEGACY_RUN_SELECTED_DEFAULT.to_string()),
        );
        assert!(folded.is_empty());
    }

    #[test]
    fn changed_legacy_run_shortcuts_become_overrides() {
        let folded = fold_legacy_shortcuts(
            BTreeMap::new(),
            Some("f9".to_string()),
            Some("f8".to_string()),
        );
        assert_eq!(folded.get(LEGACY_RUN_COMMAND), Some(&keys(&["f9"])));
        // Version 11 always bound Ctrl/⌘+Enter to 运行已选 as well; the override keeps it.
        assert_eq!(
            folded.get(LEGACY_RUN_SELECTED_COMMAND),
            Some(&keys(&["f8", "secondary-enter"]))
        );
    }

    #[test]
    fn a_legacy_run_selected_of_ctrl_enter_is_not_listed_twice() {
        let folded =
            fold_legacy_shortcuts(BTreeMap::new(), None, Some("secondary-enter".to_string()));
        assert_eq!(
            folded.get(LEGACY_RUN_SELECTED_COMMAND),
            Some(&keys(&["secondary-enter"]))
        );
    }

    #[test]
    fn an_existing_override_wins_over_a_legacy_value() {
        let mut shortcuts = BTreeMap::new();
        shortcuts.insert(LEGACY_RUN_COMMAND.to_string(), Vec::new());
        let folded = fold_legacy_shortcuts(shortcuts, Some("f9".to_string()), None);
        assert_eq!(folded.get(LEGACY_RUN_COMMAND), Some(&Vec::new()));
    }

    #[test]
    fn version_11_settings_load_and_save_without_the_legacy_fields() {
        let v11 = r#"{ "version": 11, "run_shortcut": "f9", "run_selected_shortcut": "secondary-shift-r" }"#;
        let file: SettingsFile = serde_json::from_str(v11).expect("parse v11");
        let shortcuts = fold_legacy_shortcuts(
            file.shortcuts,
            file.run_shortcut,
            file.run_selected_shortcut,
        );
        assert_eq!(shortcuts.len(), 1);
        assert_eq!(shortcuts.get(LEGACY_RUN_COMMAND), Some(&keys(&["f9"])));

        let saved = SettingsFile {
            version: SETTINGS_VERSION,
            shortcuts,
            run_shortcut: Some("ignored".to_string()),
            run_selected_shortcut: None,
            ..serde_json::from_str(r#"{ "version": 12 }"#).expect("parse v12")
        };
        let json = serde_json::to_string(&saved).expect("serialize");
        assert!(!json.contains("run_shortcut"));
        assert!(json.contains(r#""query.run":["f9"]"#));
    }

    #[test]
    fn preserve_object_search_turns_on_once_and_restore_session_defaults_on() {
        // A file written before version 14 kept the old default (`false`); upgrading turns the
        // setting on, because "保留对象搜索" is on by default now.
        let old = r#"{ "version": 13, "preserve_object_search": false }"#;
        let file: SettingsFile = serde_json::from_str(old).expect("parse v13");
        assert!(file.preserve_object_search || file.version < PRESERVE_OBJECT_SEARCH_SINCE);
        assert!(file.restore_session, "启动时恢复 defaults to on");
        assert!(
            file.editor_ctrl_wheel_zoom,
            "Ctrl + wheel zoom defaults to on"
        );

        // A file written once the switch became a deliberate choice keeps the user's decision.
        let chosen = format!(
            r#"{{ "version": {PRESERVE_OBJECT_SEARCH_SINCE}, "preserve_object_search": false }}"#
        );
        let file: SettingsFile = serde_json::from_str(&chosen).expect("parse v14");
        assert!(!(file.preserve_object_search || file.version < PRESERVE_OBJECT_SEARCH_SINCE));
    }

    #[test]
    fn find_all_interactive_defaults_on_and_keeps_a_saved_choice() {
        let older: SettingsFile = serde_json::from_str(r#"{ "version": 27 }"#).expect("parse v27");
        assert!(
            older.grid_find_all_interactive,
            "Find All interactive filtering defaults on"
        );

        let chosen: SettingsFile =
            serde_json::from_str(r#"{ "version": 28, "grid_find_all_interactive": false }"#)
                .expect("parse v28");
        assert!(!chosen.grid_find_all_interactive);
    }

    #[test]
    fn server_output_settings_default_like_dbeaver_and_keep_a_saved_choice() {
        // A file written before the switches existed: the 输出 panel opens on new server output
        // and is not cleared before a run, as DBeaver defaults to.
        let older: SettingsFile = serde_json::from_str(r#"{ "version": 32 }"#).expect("parse v32");
        assert!(older.sql_output_auto_show);
        assert!(!older.sql_output_clear_before_execute);

        let chosen: SettingsFile = serde_json::from_str(
            r#"{ "version": 33, "sql_output_auto_show": false, "sql_output_clear_before_execute": true }"#,
        )
        .expect("parse v33");
        assert!(!chosen.sql_output_auto_show);
        assert!(chosen.sql_output_clear_before_execute);
    }

    #[test]
    fn value_viewer_settings_default_like_dbeaver_and_keep_a_saved_choice() {
        // A file written before the settings existed: edits auto-apply, nothing is wrapped,
        // formatted or minified, the panel has its default height and no column has a saved
        // representation — DBeaver's defaults for the same switches.
        let older: SettingsFile = serde_json::from_str(r#"{ "version": 33 }"#).expect("parse v33");
        assert!(older.grid_value_auto_apply);
        assert!(!older.grid_value_word_wrap);
        assert!(!older.grid_value_auto_format);
        assert!(!older.grid_value_minify);
        assert_eq!(older.grid_value_height, DEFAULT_VALUE_PANEL_HEIGHT);
        assert!(older.grid_value_views.is_empty());

        let chosen: SettingsFile = serde_json::from_str(
            r#"{ "version": 34, "grid_value_auto_apply": false, "grid_value_word_wrap": true,
                "grid_value_auto_format": true, "grid_value_minify": true, "grid_value_height": 260,
                "grid_value_views": { "conn|db|table|col": "json" } }"#,
        )
        .expect("parse v34");
        assert!(!chosen.grid_value_auto_apply);
        assert!(chosen.grid_value_word_wrap);
        assert!(chosen.grid_value_auto_format);
        assert!(chosen.grid_value_minify);
        assert_eq!(chosen.grid_value_height, 260.0);
        assert_eq!(
            chosen
                .grid_value_views
                .get("conn|db|table|col")
                .map(String::as_str),
            Some("json")
        );
    }

    #[test]
    fn value_panel_height_outside_the_draggable_range_is_clamped() {
        let (min, max) = VALUE_PANEL_HEIGHT_RANGE;
        assert_eq!(sanitize_value_panel_height(10.0), min);
        assert_eq!(sanitize_value_panel_height(99_999.0), max);
        assert_eq!(sanitize_value_panel_height(200.0), 200.0);
        assert_eq!(
            sanitize_value_panel_height(f32::NAN),
            DEFAULT_VALUE_PANEL_HEIGHT
        );
    }

    #[test]
    fn value_max_text_kb_defaults_and_is_clamped_to_its_range() {
        let older: SettingsFile = serde_json::from_str(r#"{ "version": 33 }"#).expect("parse v33");
        assert_eq!(older.grid_value_max_text_kb, DEFAULT_VALUE_MAX_TEXT_KB);
        let (min, max) = VALUE_MAX_TEXT_KB_RANGE;
        assert_eq!(sanitize_value_max_text_kb(0), DEFAULT_VALUE_MAX_TEXT_KB);
        assert_eq!(sanitize_value_max_text_kb(5), min);
        assert_eq!(sanitize_value_max_text_kb(u32::MAX), max);
        assert_eq!(sanitize_value_max_text_kb(4096), 4096);
    }

    #[test]
    fn update_settings_default_like_dbeaver_and_keep_a_saved_choice() {
        // A file written before the update settings existed: the official GitHub repository, the
        // startup check on (DBeaver's `ui.auto.update.check` default) and no ignored version.
        let older: SettingsFile = serde_json::from_str(r#"{ "version": 34 }"#).expect("parse v34");
        assert_eq!(older.update_repo_url, DEFAULT_UPDATE_REPO_URL);
        assert!(older.update_auto_check);
        assert!(older.update_ignored_version.is_empty());

        let chosen: SettingsFile = serde_json::from_str(
            r#"{ "version": 35, "update_repo_url": "https://gh.gitcafe.ink/yunluo/DBear",
                "update_auto_check": false, "update_ignored_version": "v0.1.35" }"#,
        )
        .expect("parse v35");
        assert_eq!(
            chosen.update_repo_url,
            "https://gh.gitcafe.ink/yunluo/DBear"
        );
        assert!(!chosen.update_auto_check);
        assert_eq!(chosen.update_ignored_version, "v0.1.35");
    }

    #[test]
    fn update_repo_url_is_normalized_to_a_repository_root() {
        assert_eq!(
            normalize_update_repo_url("  https://gh.gitcafe.ink/yunluo/DBear/  "),
            "https://gh.gitcafe.ink/yunluo/DBear"
        );
        assert_eq!(
            normalize_update_repo_url("https://github.com/yunluo/DBear.git"),
            "https://github.com/yunluo/DBear"
        );
        assert_eq!(
            normalize_update_repo_url("https://github.com/yunluo/DBear?tab=readme"),
            "https://github.com/yunluo/DBear"
        );
        assert_eq!(
            normalize_update_repo_url("https://github.com/yunluo/DBear/releases/latest"),
            DEFAULT_UPDATE_REPO_URL
        );
        assert_eq!(normalize_update_repo_url(""), DEFAULT_UPDATE_REPO_URL);
        assert_eq!(
            normalize_update_repo_url("github.com/yunluo/DBear"),
            DEFAULT_UPDATE_REPO_URL
        );
        assert_eq!(
            normalize_update_repo_url("https://github.com/yunluo"),
            DEFAULT_UPDATE_REPO_URL
        );
        assert_eq!(
            normalize_update_repo_url("https://user name/x/y"),
            DEFAULT_UPDATE_REPO_URL
        );
    }

    #[test]
    fn copy_and_paste_special_default_like_dbeaver_and_round_trip() {
        let older: SettingsFile = serde_json::from_str(r#"{ "version": 28 }"#).expect("parse v28");
        assert_eq!(older.grid_copy_settings, GridCopySettings::default());
        assert_eq!(older.grid_paste_settings, GridPasteSettings::default());
        assert!(older.grid_copy_settings.copy_header);
        assert!(older.grid_copy_settings.quote_cells);
        assert!(!older.grid_copy_settings.force_quotes);
        assert!(older.grid_paste_settings.insert_multiple_rows);
        assert!(!older.grid_paste_settings.insert_nulls);

        let saved = GridCopySettings {
            column_delimiter: ";".to_string(),
            row_delimiter: "|".to_string(),
            quote_string: "'".to_string(),
            copy_header: false,
            copy_row_numbers: true,
            quote_cells: false,
            force_quotes: true,
            copy_html: true,
            format: GridCopyFormat::Edit,
        };
        let paste = GridPasteSettings {
            insert_multiple_rows: false,
            insert_new_rows: true,
            ignore_quotes: true,
            insert_nulls: true,
            null_value_mark: "NULL".to_string(),
        };
        let written = serde_json::json!({
            "version": SETTINGS_VERSION,
            "grid_copy_settings": saved,
            "grid_paste_settings": paste,
        })
        .to_string();
        let parsed: SettingsFile = serde_json::from_str(&written).expect("parse settings");
        assert_eq!(parsed.grid_copy_settings, saved);
        assert_eq!(parsed.grid_paste_settings, paste);
    }

    #[test]
    fn visualize_complex_columns_defaults_on_and_keeps_a_saved_choice() {
        let older: SettingsFile = serde_json::from_str(r#"{ "version": 30 }"#).expect("parse v30");
        assert!(
            older.grid_visualize_complex_columns,
            "Visualize complex columns defaults on (DBeaver RESULT_TRANSFORM_COMPLEX_TYPES)"
        );

        let chosen: SettingsFile =
            serde_json::from_str(r#"{ "version": 31, "grid_visualize_complex_columns": false }"#)
                .expect("parse v31");
        assert!(!chosen.grid_visualize_complex_columns);
    }

    #[test]
    fn boolean_style_and_sql_templates_default_and_round_trip() {
        let older: SettingsFile = serde_json::from_str(r#"{ "version": 31 }"#).expect("parse v31");
        assert_eq!(older.boolean_style, BooleanStyleSettings::default());
        assert_eq!(older.sql_templates, SqlTemplateSettings::default());
        assert_eq!(older.boolean_style.mode, BooleanStyleMode::Icon);
        assert_eq!(older.boolean_style.checked.text, "[v]");
        assert_eq!(older.boolean_style.unchecked.text, "[ ]");
        assert_eq!(older.boolean_style.null.text, "[NULL]");

        let template = SqlTemplate {
            id: "org.jkiss.dbeaver.templates.sf".to_string(),
            name: "sf".to_string(),
            context: "sql_postgresql".to_string(),
            description: "select from".to_string(),
            pattern: "select *\nfrom ${table};".to_string(),
            auto_insert: false,
        };
        let style = BooleanStyleSettings {
            mode: BooleanStyleMode::Text,
            checked: BooleanValueStyle {
                text: "yes".to_string(),
                align: BooleanStyleAlign::Left,
                font: BooleanStyleFont::Bold,
                color: Some("#12ab34".to_string()),
            },
            unchecked: BooleanValueStyle {
                text: "no".to_string(),
                align: BooleanStyleAlign::Right,
                font: BooleanStyleFont::Italic,
                color: Some("#abcdef".to_string()),
            },
            null: BooleanValueStyle {
                text: "?".to_string(),
                align: BooleanStyleAlign::Center,
                font: BooleanStyleFont::Normal,
                color: None,
            },
        };
        let written = serde_json::json!({
            "version": SETTINGS_VERSION,
            "boolean_style": style,
            "sql_templates": {
                "custom": [template],
                "removed": ["org.jkiss.dbeaver.templates.scount"],
            },
        })
        .to_string();
        let parsed: SettingsFile = serde_json::from_str(&written).expect("parse settings");
        assert_eq!(parsed.boolean_style.mode, BooleanStyleMode::Text);
        assert_eq!(parsed.boolean_style.checked.text, "yes");
        assert_eq!(
            parsed.boolean_style.checked.color.as_deref(),
            Some("#12ab34")
        );
        assert_eq!(parsed.sql_templates.custom.len(), 1);
        assert_eq!(parsed.sql_templates.custom[0].context, "sql_postgresql");
        assert_eq!(
            parsed.sql_templates.removed,
            vec!["org.jkiss.dbeaver.templates.scount".to_string()]
        );
    }

    #[test]
    fn props_hidden_columns_default_empty_and_round_trip() {
        let older: SettingsFile = serde_json::from_str(r#"{ "version": 29 }"#).expect("parse v29");
        assert!(older.props_hidden_columns.is_empty());

        let mut hidden = BTreeMap::new();
        hidden.insert(
            "columns".to_string(),
            vec!["comment".to_string(), "decimals".to_string()],
        );
        let written = serde_json::json!({
            "version": SETTINGS_VERSION,
            "props_hidden_columns": hidden,
        })
        .to_string();
        let parsed: SettingsFile = serde_json::from_str(&written).expect("parse settings");
        assert_eq!(parsed.props_hidden_columns, hidden);
    }

    #[test]
    fn sql_safety_defaults_on_and_keeps_saved_levels() {
        let older: SettingsFile = serde_json::from_str(r#"{ "version": 20 }"#).expect("parse v20");
        assert!(older.sql_safety_enabled, "SQL safety checks default on");
        assert!(older.sql_safety_rules.is_empty());

        let chosen: SettingsFile = serde_json::from_str(
            r#"{ "version": 21, "sql_safety_enabled": false, "sql_safety_rules": { "drop_object": "block", "delete_without_where": "off" } }"#,
        )
        .expect("parse v21");
        assert!(!chosen.sql_safety_enabled);
        assert_eq!(
            chosen.sql_safety_rules.get("drop_object"),
            Some(&SqlSafetyLevel::Block)
        );
        assert_eq!(
            chosen.sql_safety_rules.get("delete_without_where"),
            Some(&SqlSafetyLevel::Off)
        );
    }

    #[test]
    fn single_click_open_defaults_off_and_keeps_a_saved_choice() {
        // 单击模式 is off by default: objects open on double-click.
        let older: SettingsFile = serde_json::from_str(r#"{ "version": 15 }"#).expect("parse v15");
        assert!(!older.single_click_open);

        let chosen: SettingsFile =
            serde_json::from_str(r#"{ "version": 16, "single_click_open": true }"#)
                .expect("parse v16");
        assert!(chosen.single_click_open);
    }

    #[test]
    fn tree_folders_open_default_collapsed_and_round_trips() {
        // Folder rows (数据库/模式/管理/系统信息) start collapsed: the default is empty.
        let older: SettingsFile = serde_json::from_str(r#"{ "version": 16 }"#).expect("parse v16");
        assert!(older.tree_folders_open.is_empty());

        let chosen: SettingsFile = serde_json::from_str(
            r#"{ "version": 26, "tree_folders_open": ["dbfolder-0", "schemafolder-0-0"] }"#,
        )
        .expect("parse");
        assert_eq!(chosen.tree_folders_open.len(), 2);

        let round: SettingsFile =
            serde_json::from_str(&serde_json::to_string(&chosen).expect("serialize"))
                .expect("round trip");
        assert_eq!(
            round.tree_folders_open,
            vec!["dbfolder-0".to_string(), "schemafolder-0-0".to_string()]
        );
    }

    fn temp_dir(name: &str) -> PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "dbear-config-{name}-{}-{unique}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("temp dir");
        path
    }

    #[test]
    fn relocating_moves_the_data_and_records_a_pointer() {
        let home = temp_dir("move-home");
        let target = temp_dir("move-target");
        let store = ConfigStore::with_root(&home);
        fs::write(home.join("connections.json"), "[]").expect("profile");
        fs::create_dir_all(home.join("queries").join("conn-1")).expect("query dir");
        fs::write(
            home.join("queries").join("conn-1").join("a.sql"),
            "SELECT 1",
        )
        .expect("query");

        let moved = store.relocate_to(target.clone()).expect("relocate");
        assert_eq!(moved.home(), home);
        assert_eq!(moved.root(), target);
        assert!(target.join("connections.json").exists());
        assert!(target.join("queries").join("conn-1").join("a.sql").exists());
        assert!(!home.join("connections.json").exists());
        let pointer = fs::read_to_string(home.join(DATA_DIR_FILE)).expect("pointer");
        let pointer: DataDirFile = serde_json::from_str(&pointer).expect("pointer JSON");
        assert_eq!(pointer.path, target);

        let back = moved.relocate_to(home.clone()).expect("relocate back");
        assert_eq!(back.root(), home);
        assert!(home.join("connections.json").exists());
        assert!(!home.join(DATA_DIR_FILE).exists());
        let _ = fs::remove_dir_all(&home);
        let _ = fs::remove_dir_all(&target);
    }

    #[test]
    fn finishing_a_data_dir_move_picks_up_edits_made_during_the_copy() {
        let home = temp_dir("reconcile-home");
        let target = temp_dir("reconcile-target");
        let store = ConfigStore::with_root(&home);
        fs::write(home.join("connections.json"), "before").expect("profile");
        fs::write(home.join("settings.json"), "deleted").expect("settings");

        let pending = store.copy_data_dir(target.clone()).expect("copy");
        // The app keeps writing to the source while the copy runs.
        fs::write(home.join("connections.json"), "after").expect("edit");
        fs::write(home.join("session.json"), "new file").expect("new file");
        fs::remove_file(home.join("settings.json")).expect("delete");

        let moved = pending.finish().expect("finish");
        assert_eq!(moved.root(), target);
        assert_eq!(
            fs::read_to_string(target.join("connections.json")).expect("profile"),
            "after"
        );
        assert_eq!(
            fs::read_to_string(target.join("session.json")).expect("new file"),
            "new file"
        );
        assert!(
            !target.join("settings.json").exists(),
            "a file deleted during the copy does not reappear"
        );
        let _ = fs::remove_dir_all(&home);
        let _ = fs::remove_dir_all(&target);
    }

    #[test]
    fn relocating_refuses_a_target_that_already_has_app_data() {
        let home = temp_dir("conflict-home");
        let target = temp_dir("conflict-target");
        let store = ConfigStore::with_root(&home);
        fs::write(home.join("connections.json"), "old").expect("profile");
        fs::write(target.join("connections.json"), "other").expect("target profile");

        let error = store.relocate_to(target.clone()).expect_err("collision");
        assert!(error.to_string().contains("connections.json"));
        assert!(
            home.join("connections.json").exists(),
            "a failed move leaves the original data in place"
        );
        let _ = fs::remove_dir_all(&home);
        let _ = fs::remove_dir_all(&target);
    }

    #[test]
    fn database_remarks_default_empty_and_round_trip() {
        let older: SettingsFile = serde_json::from_str(r#"{ "version": 19 }"#).expect("parse v19");
        assert!(older.database_remarks.is_empty());

        let root = temp_dir("database-remarks");
        let store = ConfigStore::with_root(&root);
        let mut settings = AppSettings::default();
        store.save_settings(&settings).expect("save empty");
        let empty_json = fs::read_to_string(store.settings_path()).expect("read empty");
        assert!(!empty_json.contains("database_remarks"));
        assert!(!empty_json.contains("connection_remarks"));
        assert!(!empty_json.contains("table_remarks"));

        settings
            .database_remarks
            .entry("conn-1".to_string())
            .or_default()
            .insert("fusion_gold".to_string(), "国际版".to_string());
        store.save_settings(&settings).expect("save with remarks");
        let loaded = store.load_settings().expect("load with remarks");
        assert_eq!(
            loaded
                .database_remarks
                .get("conn-1")
                .and_then(|map| map.get("fusion_gold"))
                .map(String::as_str),
            Some("国际版")
        );

        settings
            .connection_remarks
            .insert("conn-1".to_string(), "生产主库".to_string());
        store
            .save_settings(&settings)
            .expect("save with connection remark");
        let loaded = store.load_settings().expect("load with connection remark");
        assert_eq!(
            loaded.connection_remarks.get("conn-1").map(String::as_str),
            Some("生产主库")
        );

        settings
            .table_remarks
            .entry("conn-1".to_string())
            .or_default()
            .entry("fusion_gold".to_string())
            .or_default()
            .insert("public.users".to_string(), "客户主表".to_string());
        store
            .save_settings(&settings)
            .expect("save with table remark");
        let loaded = store.load_settings().expect("load with table remark");
        assert_eq!(
            loaded
                .table_remarks
                .get("conn-1")
                .and_then(|map| map.get("fusion_gold"))
                .and_then(|map| map.get("public.users"))
                .map(String::as_str),
            Some("客户主表")
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn grid_color_rules_default_empty_and_round_trip() {
        let older: SettingsFile = serde_json::from_str(r#"{ "version": 21 }"#).expect("parse v21");
        assert!(older.grid_color_rules.is_empty());

        let root = temp_dir("grid-color-rules");
        let store = ConfigStore::with_root(&root);
        let mut settings = AppSettings::default();
        store.save_settings(&settings).expect("save empty");
        let empty_json = fs::read_to_string(store.settings_path()).expect("read empty");
        assert!(!empty_json.contains("grid_color_rules"));

        let rule = GridColorRule {
            column: "score".to_string(),
            operator: GridColorOperator::GreaterEquals,
            value: "60".to_string(),
            background: "#fff2b3".to_string(),
            single_column: true,
            ..Default::default()
        };
        settings
            .grid_color_rules
            .insert("conn\u{1f}db\u{1f}users".to_string(), vec![rule.clone()]);
        store.save_settings(&settings).expect("save with rules");
        let loaded = store.load_settings().expect("load with rules");
        assert_eq!(
            loaded.grid_color_rules.get("conn\u{1f}db\u{1f}users"),
            Some(&vec![rule])
        );
        // A minimal rule JSON written by hand keeps its defaults.
        let minimal: GridColorRule =
            serde_json::from_str(r#"{ "column": "name" }"#).expect("parse minimal color rule");
        assert_eq!(minimal.operator, GridColorOperator::Equals);
        assert!(!minimal.range);
        assert!(!minimal.single_column);
        assert!(minimal.background.is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn grid_virtual_structures_default_empty_and_round_trip() {
        let older: SettingsFile = serde_json::from_str(r#"{ "version": 22 }"#).expect("parse v22");
        assert!(older.grid_virtual_structures.is_empty());

        let root = temp_dir("grid-virtual-structures");
        let store = ConfigStore::with_root(&root);
        let mut settings = AppSettings::default();
        store.save_settings(&settings).expect("save empty");
        let empty_json = fs::read_to_string(store.settings_path()).expect("read empty");
        assert!(!empty_json.contains("grid_virtual_structures"));

        let structure = GridVirtualStructure {
            columns: vec![VirtualColumn {
                name: "full_price".to_string(),
                expression: "price * quantity".to_string(),
            }],
            unique_keys: vec![VirtualUniqueKey {
                name: "KEY_1".to_string(),
                columns: vec!["code".to_string(), "region".to_string()],
            }],
            foreign_keys: vec![VirtualForeignKey {
                name: "FK_1".to_string(),
                columns: vec!["user_id".to_string()],
                referenced_table: "public.users".to_string(),
                referenced_columns: vec!["id".to_string()],
            }],
        };
        settings
            .grid_virtual_structures
            .insert("conn\u{1f}db\u{1f}orders".to_string(), structure.clone());
        store.save_settings(&settings).expect("save with virtual");
        let loaded = store.load_settings().expect("load with virtual");
        assert_eq!(
            loaded
                .grid_virtual_structures
                .get("conn\u{1f}db\u{1f}orders"),
            Some(&structure)
        );
        let minimal: GridVirtualStructure =
            serde_json::from_str(r#"{ "unique_keys": [{ "name": "K" }] }"#)
                .expect("parse minimal virtual structure");
        assert!(minimal.columns.is_empty());
        assert_eq!(minimal.unique_keys.len(), 1);
        assert!(minimal.unique_keys[0].columns.is_empty());
        assert!(minimal.foreign_keys.is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn grid_saved_filters_default_empty_and_round_trip() {
        let older: SettingsFile = serde_json::from_str(r#"{ "version": 24 }"#).expect("parse v24");
        assert!(older.grid_saved_filters.is_empty());

        let root = temp_dir("grid-saved-filters");
        let store = ConfigStore::with_root(&root);
        let mut settings = AppSettings::default();
        store.save_settings(&settings).expect("save empty");
        let empty_json = fs::read_to_string(store.settings_path()).expect("read empty");
        assert!(!empty_json.contains("grid_saved_filters"));

        let saved = GridSavedFilter {
            filters: vec![FilterNode::Condition(dbear_core::FilterCondition {
                column: "course_id".to_string(),
                operator: dbear_core::FilterOperator::GreaterThan,
                value: "100".to_string(),
                value2: String::new(),
                values: Vec::new(),
                conjunction: dbear_core::FilterConjunction::And,
                enabled: true,
            })],
            filter_expression: "title LIKE 'a%'".to_string(),
            sort_columns: vec![SortColumn {
                column: "title".to_string(),
                descending: true,
            }],
        };
        settings
            .grid_saved_filters
            .insert("conn\u{1f}db\u{1f}courses".to_string(), saved.clone());
        store.save_settings(&settings).expect("save with filters");
        let loaded = store.load_settings().expect("load with filters");
        assert_eq!(
            loaded.grid_saved_filters.get("conn\u{1f}db\u{1f}courses"),
            Some(&saved)
        );
        // A default written by hand with only a sort keeps the other two parts empty.
        let minimal: GridSavedFilter = serde_json::from_str(
            r#"{ "sort_columns": [{ "column": "id", "descending": false }] }"#,
        )
        .expect("parse minimal saved filter");
        assert!(minimal.filters.is_empty());
        assert!(minimal.filter_expression.is_empty());
        assert_eq!(minimal.sort_columns.len(), 1);
        assert!(!minimal.is_empty());
        assert!(GridSavedFilter::default().is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ai_and_mcp_settings_round_trip_with_defaults() {
        let older: SettingsFile = serde_json::from_str(r#"{ "version": 32 }"#).expect("parse v32");
        assert_eq!(older.ai_api_style, "auto");
        assert_eq!(older.ai_base_url, DEFAULT_AI_BASE_URL);
        assert_eq!(older.ai_model, DEFAULT_AI_MODEL);
        assert!(older.ai_schema_context);
        assert!(!older.mcp_enabled);
        assert_eq!(older.mcp_port, DEFAULT_MCP_PORT);

        let root = temp_dir("ai-mcp-settings");
        let store = ConfigStore::with_root(&root);
        let mut settings = AppSettings::default();
        assert_eq!(settings.ai_api_style, "auto");
        assert_eq!(settings.ai_base_url, DEFAULT_AI_BASE_URL);
        assert_eq!(settings.ai_model, DEFAULT_AI_MODEL);
        assert!(settings.ai_schema_context);
        assert!(!settings.mcp_enabled);
        assert_eq!(settings.mcp_port, DEFAULT_MCP_PORT);

        settings.ai_api_style = "responses".to_string();
        settings.ai_base_url = "http://127.0.0.1:11434/v1".to_string();
        settings.ai_model = "local-model".to_string();
        settings.ai_schema_context = false;
        settings.mcp_enabled = true;
        settings.mcp_port = 47822;
        store.save_settings(&settings).expect("save");
        let loaded = store.load_settings().expect("load");
        assert_eq!(loaded.ai_api_style, "responses");
        assert_eq!(loaded.ai_base_url, "http://127.0.0.1:11434/v1");
        assert_eq!(loaded.ai_model, "local-model");
        assert!(!loaded.ai_schema_context);
        assert!(loaded.mcp_enabled);
        assert_eq!(loaded.mcp_port, 47822);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn audit_log_settings_default_off_and_round_trip() {
        let older: SettingsFile = serde_json::from_str(r#"{ "version": 19 }"#).expect("parse v19");
        assert!(
            !older.audit_log_enabled,
            "audit logging stays off by default"
        );
        assert_eq!(older.audit_log_days, DEFAULT_AUDIT_LOG_DAYS);

        let root = temp_dir("audit-log-settings");
        let store = ConfigStore::with_root(&root);
        let mut settings = AppSettings::default();
        assert!(!settings.audit_log_enabled);
        assert_eq!(settings.audit_log_days, DEFAULT_AUDIT_LOG_DAYS);

        settings.audit_log_enabled = true;
        settings.audit_log_days = 30;
        store.save_settings(&settings).expect("save");
        let loaded = store.load_settings().expect("load");
        assert!(loaded.audit_log_enabled);
        assert_eq!(loaded.audit_log_days, 30);
        let _ = fs::remove_dir_all(&root);
    }
}
