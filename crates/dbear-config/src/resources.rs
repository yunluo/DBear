//! The sidebar's bottom resource tree: 书签 (bookmarks), 看板 (dashboards) and the scripts
//! library. `resources.json` holds the bookmark and dashboard trees plus the pane's layout
//! state; the script tree is the `scripts/` directory itself (a folder is a folder, a `.sql`
//! file is a leaf), so edits made outside the app still show up.

use std::{fs, path::PathBuf};

use serde::{Deserialize, Serialize};

use super::{ConfigError, ConfigResult, ConfigStore, sanitize_component};

const RESOURCES_FILE: &str = "resources.json";
const RESOURCES_VERSION: u32 = 1;
const SCRIPTS_DIR: &str = "scripts";
const DEFAULT_PANE_HEIGHT: f32 = 240.0;

/// A user-created folder in a resource tree. Folders nest arbitrarily.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceFolder {
    pub id: u64,
    pub name: String,
    #[serde(default)]
    pub expanded: bool,
    #[serde(default)]
    pub children: Vec<ResourceNode>,
}

/// A bookmark pointing at one table or view of one connection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceBookmark {
    pub id: u64,
    /// The display name (the table's name until the user renames it).
    pub name: String,
    /// The owning connection profile's id; dangling once that profile is deleted.
    pub connection_id: String,
    pub database: String,
    /// Reserved for schema-qualified engines; empty for now — table opening locates by
    /// database + table, matching the connection tree's own behavior.
    #[serde(default)]
    pub schema: String,
    pub table: String,
    #[serde(default)]
    pub is_view: bool,
}

/// A dashboard entry: a saved query bound to a connection, rendered as a bar, line or pie chart.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceDashboard {
    pub id: u64,
    pub name: String,
    #[serde(default)]
    pub sql: String,
    /// `bar`, `line` or `pie`.
    #[serde(default = "default_chart_type")]
    pub chart_type: String,
    /// The owning connection profile's id; empty for dashboards saved before connections were
    /// bound (the detail page then asks the user to pick one).
    #[serde(default)]
    pub connection_id: String,
    /// The database the query runs against; empty uses the connection's default database.
    #[serde(default)]
    pub database: String,
}

fn default_chart_type() -> String {
    "bar".to_string()
}

/// One node of a bookmark or dashboard tree.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ResourceNode {
    Folder(ResourceFolder),
    Bookmark(ResourceBookmark),
    Dashboard(ResourceDashboard),
}

/// The bottom pane's layout, persisted so the next launch keeps the user's split.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ResourcePaneState {
    /// The bottom (resources) pane's height in pixels.
    #[serde(default = "default_pane_height")]
    pub height: f32,
    #[serde(default)]
    pub collapsed: bool,
}

impl Default for ResourcePaneState {
    fn default() -> Self {
        Self {
            height: DEFAULT_PANE_HEIGHT,
            collapsed: false,
        }
    }
}

fn default_pane_height() -> f32 {
    DEFAULT_PANE_HEIGHT
}

/// The whole `resources.json` document. `next_id` is the global id counter shared by every
/// folder, bookmark and dashboard; freed ids are never reused.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourcesFile {
    pub version: u32,
    #[serde(default)]
    pub bookmarks: Vec<ResourceNode>,
    #[serde(default)]
    pub dashboards: Vec<ResourceNode>,
    /// Relative directory paths (forward-slash separated) the scripts tree shows expanded.
    #[serde(default)]
    pub scripts_expanded: Vec<String>,
    #[serde(default)]
    pub pane: ResourcePaneState,
    #[serde(default)]
    pub next_id: u64,
}

impl Default for ResourcesFile {
    fn default() -> Self {
        Self {
            version: RESOURCES_VERSION,
            bookmarks: Vec::new(),
            dashboards: Vec::new(),
            scripts_expanded: Vec::new(),
            pane: ResourcePaneState::default(),
            next_id: 1,
        }
    }
}

/// Make a filesystem-safe single path component from a user-entered name. Beyond the usual
/// punctuation mapping this rejects `.` / `..` / blank names outright — the queries code only
/// sanitizes punctuation, but script paths are built from user-created folder names, so a
/// bare `..` must not become a parent-directory escape.
pub fn safe_component(value: &str) -> String {
    let sanitized = sanitize_component(value).trim().to_string();
    if sanitized.is_empty() || sanitized == "." || sanitized == ".." {
        "_".to_string()
    } else {
        sanitized
    }
}

/// Split a relative scripts directory (`""` = scripts root, components `/`-separated) into
/// sanitized components.
fn script_rel_components(rel_dir: &str) -> Vec<String> {
    rel_dir
        .split('/')
        .filter(|part| !part.is_empty())
        .map(safe_component)
        .collect()
}

impl ConfigStore {
    /// The `resources.json` path inside the data root.
    pub fn resources_path(&self) -> PathBuf {
        self.root.join(RESOURCES_FILE)
    }

    /// The scripts library root: `<data root>/scripts`.
    pub fn scripts_dir(&self) -> PathBuf {
        self.root.join(SCRIPTS_DIR)
    }

    /// Load `resources.json`. A missing file is a fresh default; a corrupt file is kept as
    /// `resources.json.bak` and replaced with a fresh default so the app still starts.
    pub fn load_resources(&self) -> ConfigResult<ResourcesFile> {
        let path = self.resources_path();
        if !path.exists() {
            return Ok(ResourcesFile::default());
        }
        let contents = fs::read_to_string(&path)?;
        match serde_json::from_str(&contents) {
            Ok(file) => Ok(file),
            Err(_) => {
                let _ = fs::rename(&path, self.root.join(format!("{RESOURCES_FILE}.bak")));
                Ok(ResourcesFile::default())
            }
        }
    }

    /// Write `resources.json`.
    pub fn save_resources(&self, file: &ResourcesFile) -> ConfigResult<()> {
        fs::create_dir_all(&self.root)?;
        let contents = serde_json::to_string_pretty(file)?;
        crate::write_atomic(&self.resources_path(), contents.as_bytes())?;
        Ok(())
    }

    /// Resolve a relative scripts directory to a real path under the scripts root.
    fn script_dir_path(&self, rel_dir: &str) -> PathBuf {
        let mut path = self.scripts_dir();
        for part in script_rel_components(rel_dir) {
            path = path.join(part);
        }
        path
    }

    /// Reject a target name an entry already uses.
    fn ensure_unique(&self, path: &std::path::Path) -> ConfigResult<()> {
        if path.exists() {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default();
            return Err(ConfigError::DataDirConflict(name));
        }
        Ok(())
    }

    /// Create a folder under `parent_rel` (`""` = scripts root).
    pub fn create_script_folder(&self, parent_rel: &str, name: &str) -> ConfigResult<PathBuf> {
        let path = self.script_dir_path(parent_rel).join(safe_component(name));
        self.ensure_unique(&path)?;
        fs::create_dir_all(&path)?;
        Ok(path)
    }

    /// Create an empty `<parent_rel>/<name>.sql` script file.
    pub fn create_script(&self, parent_rel: &str, name: &str) -> ConfigResult<PathBuf> {
        let parent = self.script_dir_path(parent_rel);
        let path = parent.join(format!("{}.sql", safe_component(name)));
        self.ensure_unique(&path)?;
        fs::create_dir_all(&parent)?;
        fs::write(&path, "")?;
        Ok(path)
    }

    /// Rename a script file (without extension) or folder in place.
    pub fn rename_script_entry(&self, rel_path: &str, new_name: &str) -> ConfigResult<PathBuf> {
        let source = self.script_dir_path(rel_path);
        let target = if source.is_dir() {
            source.with_file_name(safe_component(new_name))
        } else {
            // Build the whole file name at once: `with_extension("sql")` would truncate a
            // renamed name that itself contains a dot (`v1.2` → `v1.sql`).
            source.with_file_name(format!("{}.sql", safe_component(new_name)))
        };
        self.ensure_unique(&target)?;
        fs::rename(&source, &target)?;
        Ok(target)
    }

    /// Delete a script file, or a folder and everything inside it.
    pub fn delete_script_entry(&self, rel_path: &str) -> ConfigResult<()> {
        let path = self.script_dir_path(rel_path);
        if path.is_dir() {
            fs::remove_dir_all(&path)?;
        } else if path.exists() {
            fs::remove_file(&path)?;
        }
        Ok(())
    }

    /// Move a script file or folder into `target_rel_dir` (`""` = scripts root).
    pub fn move_script_entry(&self, rel_path: &str, target_rel_dir: &str) -> ConfigResult<PathBuf> {
        let source = self.script_dir_path(rel_path);
        let name = source
            .file_name()
            .ok_or_else(|| ConfigError::Io(std::io::Error::other("empty script path")))?;
        let target = self.script_dir_path(target_rel_dir).join(name);
        self.ensure_unique(&target)?;
        fs::rename(&source, &target)?;
        Ok(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The lib tests' temp-dir helper, duplicated here because sibling test modules cannot
    /// see each other's private items.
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

    fn store_in(name: &str) -> (ConfigStore, PathBuf) {
        let root = temp_dir(name);
        (ConfigStore::with_root(&root), root)
    }

    #[test]
    fn safe_component_rejects_parent_directories() {
        assert_eq!(safe_component(".."), "_");
        assert_eq!(safe_component("."), "_");
        assert_eq!(safe_component("  "), "_");
        assert_eq!(safe_component("a/b\\c:d"), "a_b_c_d");
        assert_eq!(safe_component("报表 2026"), "报表 2026");
    }

    #[test]
    fn resources_round_trip() {
        let (store, _root) = store_in("resources-round-trip");
        let mut file = ResourcesFile::default();
        file.bookmarks
            .push(ResourceNode::Bookmark(ResourceBookmark {
                id: file.next_id,
                name: "orders".into(),
                connection_id: "conn-1".into(),
                database: "shop".into(),
                schema: String::new(),
                table: "orders".into(),
                is_view: false,
            }));
        file.next_id += 1;
        file.pane.height = 300.0;
        store.save_resources(&file).expect("save");
        assert_eq!(store.load_resources().expect("load"), file);
    }

    #[test]
    fn dashboards_load_legacy_files_without_connection_fields() {
        let legacy = r#"{
            "version": 1,
            "dashboards": [
                {"kind": "dashboard", "id": 7, "name": "Legacy", "sql": "SELECT 1", "chart_type": "line"}
            ],
            "next_id": 8
        }"#;
        let file: ResourcesFile = serde_json::from_str(legacy).expect("legacy dashboard file");
        let ResourceNode::Dashboard(dashboard) = &file.dashboards[0] else {
            panic!("expected dashboard node");
        };
        assert_eq!(dashboard.id, 7);
        assert_eq!(dashboard.chart_type, "line");
        assert!(dashboard.connection_id.is_empty());
        assert!(dashboard.database.is_empty());
    }

    #[test]
    fn a_corrupt_resources_file_is_backed_up_and_reset() {
        let (store, root) = store_in("resources-corrupt");
        fs::write(store.resources_path(), "{ not json").expect("write junk");
        assert_eq!(
            store.load_resources().expect("load"),
            ResourcesFile::default()
        );
        assert!(root.join("resources.json.bak").exists());
    }

    #[test]
    fn a_missing_resources_file_is_a_fresh_default() {
        let (store, _root) = store_in("resources-missing");
        assert_eq!(
            store.load_resources().expect("load"),
            ResourcesFile::default()
        );
    }

    #[test]
    fn scripts_crud_and_conflicts() {
        let (store, root) = store_in("scripts-crud");
        // folder + script
        store.create_script_folder("", "报表").expect("folder");
        let script = store.create_script("报表", "日销售").expect("script");
        assert_eq!(script, root.join("scripts").join("报表").join("日销售.sql"));
        assert!(script.exists());
        // duplicate names conflict
        assert!(store.create_script("报表", "日销售").is_err());
        assert!(store.create_script_folder("", "报表").is_err());
        // rename a file
        let moved = store
            .rename_script_entry("报表/日销售.sql", "周销售")
            .expect("rename");
        assert_eq!(moved, root.join("scripts").join("报表").join("周销售.sql"));
        assert!(!script.exists());
        // move into another folder
        store.create_script_folder("", "归档").expect("folder2");
        let target = store
            .move_script_entry("报表/周销售.sql", "归档")
            .expect("move");
        assert!(target.exists());
        // rename a folder
        let folder = store
            .rename_script_entry("归档", "历史")
            .expect("rename dir");
        assert!(folder.is_dir());
        // delete a folder recursively
        store.delete_script_entry("报表").expect("delete dir");
        assert!(!root.join("scripts").join("报表").exists());
        // traversal is neutralized
        let escaped = store.create_script_folder("", "..").expect("safe name");
        assert_eq!(escaped.file_name().and_then(|n| n.to_str()), Some("_"));
    }

    #[test]
    fn renaming_a_script_keeps_dots_in_the_new_name() {
        let (store, root) = store_in("scripts-dotted");
        store.create_script("", "old").expect("script");
        let moved = store
            .rename_script_entry("old.sql", "v1.2 日报")
            .expect("rename");
        assert_eq!(moved, root.join("scripts").join("v1.2 日报.sql"));
        assert!(moved.exists());
        // A folder whose name ends in `.sql` is still renamed as a folder.
        store.create_script_folder("", "notes.sql").expect("folder");
        let renamed = store
            .rename_script_entry("notes.sql", "archive")
            .expect("rename folder");
        assert!(renamed.is_dir());
        assert_eq!(renamed, root.join("scripts").join("archive"));
    }
}
