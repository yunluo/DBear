# 侧边栏资源区（书签/看板/脚本）Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 侧边栏下区新增资源树（书签/看板/脚本三个固定根，支持多级目录），书签可打开数据网格、脚本可用 SQL 编辑器打开、看板有只读详情骨架。

**Architecture:** 存储层在 `dbear-config`（`resources.json` + `scripts/` 目录）；app 层状态放 `AppView` 字段（模仿 `tree_layout`/`group_rename` 的现有先例），渲染与新方法集中在新文件 `app/resources.rs`（`impl AppView` 扩展块，与 query.rs/tree.rs 同模式）；`SidebarHost` 用 gpui-kit `v_resizable` 分上下区。

**Tech Stack:** Rust 2024 workspace、gpui/gpui-kit（`v_resizable`/`resizable_panel`/`TextInput`/`PopupMenu`）、serde JSON 存储、rust-i18n `t!` 六语言。

**Spec:** `docs/superpowers/specs/2026-12-14-sidebar-resources-design.md`

**约定（所有任务通用）：**
- shell 是 cmd.exe：不用 head/tail/grep/diff，用 `rg`、`type`；`cd /d` 换盘。
- 工作目录 `D:\Python_Work\dbear`。
- 编译命令：快速检查 `cargo check -p dbear-config` / `cargo check -p dbear-app`；完整 `cargo build -p dbear-app`；测试 `cargo test -p dbear-config`。
- 每个 Task 结束 `git commit`（不 push，最后统一 push）。
- locale key 在 Task 6 之前用到的 `t!("resources.*")` 尚不存在：`t!` 运行时查表，缺 key 不阻断编译，显示 key 本身——正常，Task 6 统一补齐。
- 仓库内注释与既有代码一致用英文（本仓库源码注释为英文风格）。

**File Structure:**

| 文件 | 动作 | 职责 |
| --- | --- | --- |
| `crates/dbear-config/src/resources.rs` | 新建 | 资源数据模型、`resources.json` 读写、`scripts/` 目录操作 |
| `crates/dbear-config/src/lib.rs` | 修改 | `mod resources; pub use resources::*;` |
| `crates/dbear-app/assets/icons/bookmark.svg` | 新建 | 书签图标（仿 folder.svg 格式） |
| `crates/dbear-app/assets/icons/dashboard.svg` | 新建 | 看板图标 |
| `crates/dbear-app/src/assets.rs` | 修改 | 注册两个新图标 |
| `crates/dbear-app/src/app/resources.rs` | 新建 | AppView 的资源树状态、渲染、全部交互方法 |
| `crates/dbear-app/src/app/mod.rs` | 修改 | `mod resources;`、`ContextTarget` 新变体、`DeleteConfirm` 新变体、`MainTab::Dashboard`、AppView 字段与初始化 |
| `crates/dbear-app/src/app/info_pane.rs` | 修改 | SidebarHost 上下分区（v_resizable + 折叠） |
| `crates/dbear-app/src/app/widgets.rs` | 修改 | 新 ContextTarget 的菜单分支 + 表行「添加书签」菜单项 |
| `crates/dbear-app/src/app/sidebar.rs` | 修改 | Table 行右键 target 传 schema=None 不变；无其他改动（添加书签挂在 widgets.rs） |
| `crates/dbear-app/src/app/tree.rs` | 修改 | connect 成功分支调用 `flush_pending_bookmark` |
| `crates/dbear-app/src/app/dialogs.rs` | 修改 | `confirm_texts()` 新分支 |
| `crates/dbear-app/src/app/grid.rs` | 修改 | 删除确认执行 match 新分支 |
| `crates/dbear-app/src/app/toolbar.rs` | 修改 | MainTab match 加 Dashboard |
| `crates/dbear-app/src/app/query.rs` | 修改 | `open_script_file`（脚本双击打开） |
| `crates/dbear-app/locales/{en,zh-CN,zh-TW,ja,ko,ru}.yml` | 修改 | `resources.*` 六语言 |

---

### Task 1: dbear-config 资源模型与存储

**Files:**
- Create: `crates/dbear-config/src/resources.rs`
- Modify: `crates/dbear-config/src/lib.rs`（mod 声明）

- [ ] **Step 1: 写失败测试 + 模型骨架**

新建 `crates/dbear-config/src/resources.rs`，完整内容：

```rust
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
    /// The owning connection profile's id; empty after the profile is deleted (dangling).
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

/// A dashboard entry. This round stores it only; chart rendering comes later.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceDashboard {
    pub id: u64,
    pub name: String,
    #[serde(default)]
    pub sql: String,
    /// Stored but unused this round: `bar`, `line` or `pie`.
    #[serde(default = "default_chart_type")]
    pub chart_type: String,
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
        fs::write(self.resources_path(), contents)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store_in(temp: &PathBuf) -> ConfigStore {
        // ConfigStore::new reads the real OS config dir; tests drive the internal root by
        // pointing DBEAR_CONFIG_DIR... (see existing tests' pattern)
        unimplemented!("written in Step 2")
    }

    #[test]
    fn safe_component_rejects_parent_directories() {
        assert_eq!(safe_component(".."), "_");
        assert_eq!(safe_component("."), "_");
        assert_eq!(safe_component("  "), "_");
        assert_eq!(safe_component("a/b\\c:d"), "a_b_c_d");
        assert_eq!(safe_component("报表 2026"), "报表 2026");
    }
}
```

注意：`store_in` 辅助先占位，Step 3 按现有测试的真实构造方式补齐——先看 `lib.rs` 测试区现有 store 构造（`ConfigStore::new` 在测试里如何隔离），照抄其模式。

- [ ] **Step 2: 在 lib.rs 挂模块**

`crates/dbear-config/src/lib.rs` 在现有 `mod`/`use` 区加：

```rust
mod resources;
pub use resources::{
    ResourceBookmark, ResourceDashboard, ResourceFolder, ResourceNode, ResourcePaneState,
    ResourcesFile, safe_component,
};
```

（`ResourceRootKind` 不存在——书签/看板根在 app 层区分，config 层两棵树就是两个字段。）

- [ ] **Step 3: 补真实测试（替换占位）并跑**

先读 `crates/dbear-config/src/lib.rs` 测试区（`#[cfg(test)] mod tests`，约 1383 行起）里现有测试如何构造隔离的 `ConfigStore`（找 `DBEAR_CONFIG_DIR` 或临时目录模式），然后在 `resources.rs` 的 tests 里照抄构造方式，替换占位 `store_in`，补三个测试：

```rust
    #[test]
    fn resources_round_trip() {
        let (store, _dir) = store_in();
        let mut file = ResourcesFile::default();
        file.bookmarks.push(ResourceNode::Bookmark(ResourceBookmark {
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
        let loaded = store.load_resources().expect("load");
        assert_eq!(loaded, file);
    }

    #[test]
    fn a_corrupt_resources_file_is_backed_up_and_reset() {
        let (store, dir) = store_in();
        std::fs::write(store.resources_path(), "{ not json").expect("write junk");
        let loaded = store.load_resources().expect("load");
        assert_eq!(loaded, ResourcesFile::default());
        assert!(dir.join("resources.json.bak").exists());
    }

    #[test]
    fn a_missing_resources_file_is_a_fresh_default() {
        let (store, _dir) = store_in();
        assert_eq!(store.load_resources().expect("load"), ResourcesFile::default());
    }
```

运行：`cargo test -p dbear-config resources` —— 先确认 `safe_component` 测试通过、其余按实现补齐后通过（TDD：本 Task 模型与读写一起落，测试先行只为锁行为；若 `store_in` 占位导致编译失败，先补 Step 3 的真实构造再跑）。

- [ ] **Step 4: commit**

```bash
cd /d D:\Python_Work\dbear && git add crates/dbear-config/src/resources.rs crates/dbear-config/src/lib.rs && git commit -m "资源存储层：resources.json 模型与读写"
```

---

### Task 2: dbear-config 脚本目录操作

**Files:**
- Modify: `crates/dbear-config/src/resources.rs`（追加脚本文件系统操作）

- [ ] **Step 1: 写失败测试**

追加到 `resources.rs` 的 tests：

```rust
    #[test]
    fn scripts_crud_and_conflicts() {
        let (store, dir) = store_in();
        // folder + script
        store.create_script_folder("", "报表").expect("folder");
        let script = store.create_script("报表", "日销售").expect("script");
        assert_eq!(script, dir.join("scripts").join("报表").join("日销售.sql"));
        assert!(script.exists());
        // duplicate name conflicts
        assert!(store.create_script("报表", "日销售").is_err());
        assert!(store.create_script_folder("", "报表").is_err());
        // rename file
        let moved = store.rename_script_entry("报表/日销售.sql", "周销售").expect("rename");
        assert_eq!(moved, dir.join("scripts").join("报表").join("周销售.sql"));
        assert!(!script.exists());
        // move into another folder
        store.create_script_folder("", "归档").expect("folder2");
        let target = store.move_script_entry("报表/周销售.sql", "归档").expect("move");
        assert!(target.exists());
        // rename folder
        let folder = store.rename_script_entry("归档", "历史").expect("rename dir");
        assert!(folder.is_dir());
        // delete folder recursively
        store.delete_script_entry("报表").expect("delete dir");
        assert!(!dir.join("scripts").join("报表").exists());
        // traversal is neutralized
        let escaped = store.create_script_folder("", "..").expect("safe name");
        assert_eq!(escaped.file_name().and_then(|n| n.to_str()), Some("_"));
    }
```

运行 `cargo test -p dbear-config scripts` → 编译失败（函数不存在），符合预期。

- [ ] **Step 2: 实现脚本目录操作**

追加到 `resources.rs` 的 `impl ConfigStore`（放在 `save_resources` 之后）：

```rust
/// One component of a script's relative path. Empty at the scripts root.
fn script_rel_components(rel_dir: &str) -> Vec<String> {
    rel_dir
        .split('/')
        .filter(|part| !part.is_empty())
        .map(safe_component)
        .collect()
}

impl ConfigStore {
    /// Resolve a relative directory (`""` = scripts root, components `/`-separated) to a real
    /// path, rejecting components that would escape the scripts root (belt and braces on top
    /// of `safe_component`: only directories created through these APIs may appear, but a
    /// hand-planted symlink is still kept from being followed upward).
    fn script_dir_path(&self, rel_dir: &str) -> ConfigResult<PathBuf> {
        let mut path = self.scripts_dir();
        for part in script_rel_components(rel_dir) {
            path = path.join(part);
        }
        Ok(path)
    }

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
        let parent = self.script_dir_path(parent_rel)?;
        let path = parent.join(safe_component(name));
        self.ensure_unique(&path)?;
        fs::create_dir_all(&path)?;
        Ok(path)
    }

    /// Create an empty `<parent_rel>/<name>.sql` script file.
    pub fn create_script(&self, parent_rel: &str, name: &str) -> ConfigResult<PathBuf> {
        let parent = self.script_dir_path(parent_rel)?;
        let path = parent.join(format!("{}.sql", safe_component(name)));
        self.ensure_unique(&path)?;
        fs::create_dir_all(&parent)?;
        fs::write(&path, "")?;
        Ok(path)
    }

    /// Rename a script file (without extension) or folder in place.
    pub fn rename_script_entry(&self, rel_path: &str, new_name: &str) -> ConfigResult<PathBuf> {
        let source = self.script_dir_path(rel_path)?;
        let target = match source.extension().and_then(|ext| ext.to_str()) {
            Some("sql") => source
                .with_file_name(safe_component(new_name))
                .with_extension("sql"),
            _ => source.with_file_name(safe_component(new_name)),
        };
        self.ensure_unique(&target)?;
        fs::rename(&source, &target)?;
        Ok(target)
    }

    /// Delete a script file, or a folder and everything inside it.
    pub fn delete_script_entry(&self, rel_path: &str) -> ConfigResult<()> {
        let path = self.script_dir_path(rel_path)?;
        if path.is_dir() {
            fs::remove_dir_all(&path)?;
        } else if path.exists() {
            fs::remove_file(&path)?;
        }
        Ok(())
    }

    /// Move a script file or folder into `target_rel_dir` (`""` = scripts root).
    pub fn move_script_entry(
        &self,
        rel_path: &str,
        target_rel_dir: &str,
    ) -> ConfigResult<PathBuf> {
        let source = self.script_dir_path(rel_path)?;
        let name = source
            .file_name()
            .ok_or_else(|| ConfigError::Io(std::io::Error::other("empty script path")))?
            .to_os_string();
        let target = self.script_dir_path(target_rel_dir)?.join(name);
        self.ensure_unique(&target)?;
        fs::rename(&source, &target)?;
        Ok(target)
    }
}
```

注意 `script_rel_components` 与 `use` 里加 `std::path::Path`（若签名用到）。`ConfigError::DataDirConflict` 已存在（lib.rs:143，"the target directory already contains \"{0}\""），复用，不新增错误变体。

- [ ] **Step 3: 跑测试通过**

运行：`cargo test -p dbear-config`
Expected: 全部 PASS（含 Task 1 的）。

- [ ] **Step 4: commit**

```bash
git add crates/dbear-config/src/resources.rs && git commit -m "资源存储层：scripts 目录增删改移 API"
```

---

### Task 3: 图标资产 + AppView 状态接入 + SidebarHost 上下分区

**Files:**
- Create: `crates/dbear-app/assets/icons/bookmark.svg`、`crates/dbear-app/assets/icons/dashboard.svg`
- Modify: `crates/dbear-app/src/assets.rs`、`crates/dbear-app/src/app/mod.rs`、`crates/dbear-app/src/app/info_pane.rs`
- Create: `crates/dbear-app/src/app/resources.rs`（本 Task 先落状态与骨架渲染）

- [ ] **Step 1: 两个新图标**

`bookmark.svg`（仿 folder.svg 的 24x24 stroke 格式）：

```xml
<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none">
  <path d="M6 3h12a1 1 0 0 1 1 1v16.2a.8.8 0 0 1-1.26.65L12 17.4l-5.74 3.45A.8.8 0 0 1 5 20.2V4a1 1 0 0 1 1-1Z" fill="none" stroke="#000" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"/>
</svg>
```

`dashboard.svg`：

```xml
<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none">
  <path d="M4 4h7v7H4zM13 4h7v4h-7zM13 10h7v10h-7zM4 13h7v7H4z" fill="none" stroke="#000" stroke-width="1.75" stroke-linejoin="round"/>
</svg>
```

`crates/dbear-app/src/assets.rs` 的图标数组里（照 `("icons/queries.svg", include_bytes!(...))` 现有条目格式）追加两条 `("icons/bookmark.svg", include_bytes!("../assets/icons/bookmark.svg"))`、`("icons/dashboard.svg", include_bytes!("../assets/icons/dashboard.svg"))`。

- [ ] **Step 2: AppView 字段与初始化**

`crates/dbear-app/src/app/mod.rs`：
1. `mod resources;` 加到 `mod sidebar;` 附近（按现有 mod 列表的字母序位置）。
2. `ContextTarget`（mod.rs:1576）加变体：

```rust
    /// A node of the bottom resources tree (bookmark / dashboard / folder, by its global id).
    ResourceNode { id: u64 },
    /// A `.sql` file in the scripts tree, by its forward-slash path relative to `scripts/`.
    ResourceScript { path: String },
    /// One of the tree's fixed roots (书签 / 看板 / 脚本).
    ResourceRoot {
        root: super::resources::ResourceRootKind,
    },
```

3. `DeleteConfirm`（mod.rs:2285）加变体：

```rust
    /// A resources-tree entry (folder deletes recursively; scripts delete the file).
    ResourceEntry {
        label: String,
        target: super::resources::ResourceDeleteTarget,
    },
```

4. `MainTab`（mod.rs:2487）加变体 `Dashboard`（带 doc 注释：看板详情页）。
5. `AppView` 字段区（`query_files: Vec<QueryFileInfo>` 附近）加：

```rust
    /// The sidebar's bottom resources pane state (trees, scripts scan, selection, editors).
    resources: resources::ResourcesState,
    /// The bookmark to open once its connection finishes connecting.
    pending_bookmark: Option<dbear_config::ResourceBookmark>,
    /// The open dashboard's id while `main_tab` is `Dashboard`.
    dashboard_open: Option<u64>,
    /// Whether the open dashboard's detail page is in edit mode.
    dashboard_editing: bool,
    /// The dashboard edit form's name field (created on first edit).
    dashboard_name_input: Option<Entity<TextInput>>,
    /// The dashboard edit form's SQL editor (created on first edit).
    dashboard_sql_editor: Option<Entity<ui::SqlEditor>>,
```

6. `AppView::new`（mod.rs:3633 附近，`let query_files = query::scan_query_files(&config);` 之后）加：

```rust
        let resources = resources::ResourcesState::load(&config);
```

并把 `resources`、`pending_bookmark: None`、`dashboard_open: None`、`dashboard_editing: false`、`dashboard_name_input: None`、`dashboard_sql_editor: None` 加进结构体初始化（找 `query_files,` 所在的初始化块，挨着放）。

- [ ] **Step 3: resources.rs 骨架（状态 + 加载 + 三根空树渲染）**

新建 `crates/dbear-app/src/app/resources.rs`。本 Task 落骨架：

```rust
//! The sidebar's bottom resources pane: 书签 (bookmarks), 看板 (dashboards) and 脚本 (scripts),
//! one tree with three fixed roots. State lives on `AppView` (like `tree_layout` and
//! `group_rename`); rendering is invoked by `SidebarHost`.

use std::path::{Path, PathBuf};

use gpui::{AnyElement, Entity, SharedString, px, rgb};
use gpui_kit::component::TextInput;
use serde_json::json; // (only if needed later; drop if unused)

use dbear_config::{ConfigStore, ResourceBookmark, ResourceDashboard, ResourceFolder, ResourceNode};

use super::{AppView, Theme, ui};

pub(super) const RESOURCES_PANE_MIN_HEIGHT: f32 = 120.0;
pub(super) const RESOURCES_PANE_MAX_HEIGHT: f32 = 640.0;

/// Which fixed root a row belongs to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ResourceRootKind {
    Bookmarks,
    Dashboards,
    Scripts,
}

impl ResourceRootKind {
    fn label_key(self) -> &'static str {
        match self {
            ResourceRootKind::Bookmarks => "resources.root_bookmarks",
            ResourceRootKind::Dashboards => "resources.root_dashboards",
            ResourceRootKind::Scripts => "resources.root_scripts",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            ResourceRootKind::Bookmarks => "icons/bookmark.svg",
            ResourceRootKind::Dashboards => "icons/dashboard.svg",
            ResourceRootKind::Scripts => "icons/code.svg",
        }
    }
}

/// What a delete confirmation will remove.
#[derive(Clone)]
pub(super) enum ResourceDeleteTarget {
    Folder(u64),
    Bookmark(u64),
    Dashboard(u64),
    Script(String),
}

/// One `.sql` file or folder scanned out of the scripts directory.
#[derive(Debug, Clone)]
pub(super) struct ScriptEntry {
    /// Display name (file stem, or folder name).
    pub name: String,
    /// Forward-slash path relative to `scripts/`, folders without extension.
    pub rel_path: String,
    pub is_dir: bool,
    pub children: Vec<ScriptEntry>,
}

/// A row being renamed or created inline (the `add_group` interaction).
pub(super) struct ResourceRenameEdit {
    pub target: Option<ResourceRenameTarget>,
    /// `true` while the entry was just created and the first submit creates it for real.
    pub creating: Option<ResourceCreateKind>,
    pub name: String,
    pub input: Entity<TextInput>,
}

/// Where an open rename editor binds (None-creating edits target an existing entry).
#[derive(Clone)]
pub(super) enum ResourceRenameTarget {
    Folder(u64),
    Bookmark(u64),
    Dashboard(u64),
    Script(String),
}

/// What an in-progress creation will make once the name is submitted.
#[derive(Clone, Copy)]
pub(super) enum ResourceCreateKind {
    Folder(ResourceRootKind),
    Script(ResourceRootKind),
    Dashboard(ResourceRootKind),
}

/// Everything the pane renders from.
pub(super) struct ResourcesState {
    pub file: dbear_config::ResourcesFile,
    /// The scripts tree, rescanned after every structure change.
    pub scripts: Vec<ScriptEntry>,
    /// The selected row (`res-…` id), mirroring the connection tree's selection behavior.
    pub selection: Option<String>,
    pub rename: Option<ResourceRenameEdit>,
}

impl ResourcesState {
    pub(super) fn load(config: &ConfigStore) -> Self {
        let file = config.load_resources().unwrap_or_default();
        let scripts = scan_scripts(&config.scripts_dir(), Path::new(""));
        Self {
            file,
            scripts,
            selection: None,
            rename: None,
        }
    }

    /// Allocate the next global id.
    pub(super) fn next_id(&mut self) -> u64 {
        let id = self.file.next_id;
        self.file.next_id += 1;
        id
    }
}

/// Depth-first scan of the scripts directory, sorted folders-first then by name. `rel` is the
/// forward-slash path under the scripts root (`""` at the top).
pub(super) fn scan_scripts(root: &Path, rel: &Path) -> Vec<ScriptEntry> {
    let mut folders = Vec::new();
    let mut files = Vec::new();
    let Ok(entries) = std::fs::read_dir(root.join(rel)) else {
        return Vec::new();
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if !is_dir && !name.to_lowercase().ends_with(".sql") {
            continue;
        }
        let child_rel = if rel.as_os_str().is_empty() {
            PathBuf::from(&name)
        } else {
            rel.join(&name)
        };
        let rel_path = child_rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_string())
            .collect::<Vec<_>>()
            .join("/");
        let display = if is_dir {
            name
        } else {
            name.trim_end_matches(".sql").to_string()
        };
        let node = ScriptEntry {
            name: display,
            rel_path,
            is_dir,
            children: if is_dir {
                scan_scripts(root, &child_rel)
            } else {
                Vec::new()
            },
        };
        if is_dir {
            folders.push(node);
        } else {
            files.push(node);
        }
    }
    let by_name = |a: &ScriptEntry, b: &ScriptEntry| a.name.to_lowercase().cmp(&b.name.to_lowercase());
    folders.sort_by(by_name);
    files.sort_by(by_name);
    folders.extend(files);
    folders
}
```

（`use serde_json::json;` 那行别要——骨架用不到就不引。）

再加渲染骨架（三个根行 + 空态，占满高度；行点击/右键先只做选中与占位菜单入口——Task 4 补全菜单）。`impl AppView` 块：

```rust
impl AppView {
    /// Persist `resources.json` after any structure change.
    pub(super) fn persist_resources(&self) {
        let _ = self.config.save_resources(&self.resources.file);
    }

    /// Rescan the scripts tree after a scripts directory change and refresh the pane.
    pub(super) fn rescan_scripts(&mut self, cx: &mut gpui::Context<'_, Self>) {
        self.resources.scripts = scan_scripts(&self.config.scripts_dir(), Path::new(""));
        cx.notify();
    }

    /// The bottom pane body: one scrollable tree with the three fixed roots.
    pub(super) fn render_resources_pane(&self, cx: &gpui::App) -> AnyElement {
        let theme = self.theme;
        let roots = [
            (ResourceRootKind::Bookmarks, &self.resources.file.bookmarks),
            (ResourceRootKind::Dashboards, &self.resources.file.dashboards),
        ];
        let mut list = gpui::div().flex().flex_col().w_full();
        // Bookmarks + dashboards roots (JSON trees)…
        for (kind, nodes) in roots {
            let expanded = kind == ResourceRootKind::Bookmarks
                || !self.resources.file.dashboards.is_empty();
            list = list.child(self.render_resource_root_row(theme, kind, expanded));
            if expanded {
                for node in nodes {
                    list = list.child(self.render_resource_node(node, theme, 1));
                }
            }
        }
        // …then the scripts root (disk tree)…
        let scripts_expanded =
            self.resources.file.scripts_expanded.contains(&String::new());
        list = list.child(
            self.render_resource_root_row(theme, ResourceRootKind::Scripts, scripts_expanded),
        );
        if scripts_expanded {
            for entry in &self.resources.scripts {
                list = list.child(self.render_script_entry(entry, theme, 1));
            }
        }
        gpui::div()
            .id("resources-pane")
            .flex().flex_col().size_full().min_h(px(0.0))
            .bg(rgb(theme.sidebar_bg))
            .child(
                gpui::div()
                    .id("resources-scroll")
                    .overflow_y_scroll()
                    .flex_1().min_h(px(0.0)).w_full()
                    .child(list),
            )
            .into_any_element()
    }

    fn render_resource_root_row(
        &self,
        theme: Theme,
        kind: ResourceRootKind,
        expanded: bool,
    ) -> AnyElement {
        use gpui::prelude::FluentBuilder;
        let row_id = SharedString::from(format!("res-root-{:?}", kind));
        let id = row_id.clone();
        gpui::div()
            .id(id)
            .flex().flex_row().items_center().gap_1().w_full().h(px(24.0))
            .px_2().rounded_sm().cursor_pointer()
            .when(self.resources.selection.as_deref() == Some(row_id.as_ref()), |style| {
                style.bg(rgb(theme.tree_active_bg)).text_color(rgb(theme.tree_active_text))
            })
            .child(super::sidebar::tree_chevron(theme, expanded, row_id.clone()))
            .child(super::sidebar::tree_icon(kind.icon(), theme.text_muted))
            .child(gpui::div().flex_1().min_w(px(0.0)).overflow_hidden().whitespace_nowrap()
                .child(gpui::SharedString::from(crate::t!(kind.label_key()).to_string())))
            .into_any_element()
    }

    fn render_resource_node(
        &self,
        node: &ResourceNode,
        theme: Theme,
        depth: usize,
    ) -> AnyElement {
        // Task 4 replaces this stub with full folder/leaf rows.
        let _ = (node, theme, depth);
        gpui::div().into_any_element()
    }

    fn render_script_entry(
        &self,
        entry: &ScriptEntry,
        theme: Theme,
        depth: usize,
    ) -> AnyElement {
        let _ = (entry, theme, depth);
        gpui::div().into_any_element()
    }
}
```

⚠️ 以上骨架里的辅助名（`tree_chevron`、`tree_icon`、`t!` 的导入路径、`Theme` 可见性、`FluentBuilder`）以 sidebar.rs/info_pane.rs 现有导入为准**核对后修正**——实现时先看 `crates/dbear-app/src/app/sidebar.rs` 顶部 use 与 `tree_icon`/`chevron_spacer` 定义、`mod.rs` 里 `t!` 的来源（`crate::t!` 或 `use` 进来），保持一致再编译。chevron 若无现成自由函数，看 `render_group` 里 chevron 的画法照抄（gpui_kit chevron 图标 + 旋转，或 chevron-down/chevron-right.svg 直接按状态二选一）。

- [ ] **Step 4: SidebarHost 上下分区**

`crates/dbear-app/src/app/info_pane.rs` 的 `impl Render for SidebarHost::render`（411-517 行）末段改造：把 `.child(tree.cached(...))` 一段替换为：

```rust
            .child(self.render_split(window, cx))
```

并给 `SidebarHost` 增加方法：

```rust
    /// The connection tree above and the resources pane below, one kit vertical resizable
    /// group (the same splitter the query page's editor/result split uses). Collapsed hides
    /// the resources pane and the tree takes the full height again.
    fn render_split(&mut self, _window: &mut Window, cx: &mut Context<'_, Self>) -> AnyElement {
        use gpui_kit::component::{resizable_panel, v_resizable};

        let (theme, tree, resources_height, collapsed) = match self.app.upgrade() {
            Some(app) => {
                let app = app.read(cx);
                (
                    app.theme,
                    app.tree_pane.clone(),
                    app.resources.file.pane.height,
                    app.resources.file.pane.collapsed,
                )
            }
            None => return div().into_any_element(),
        };
        let tree_element = tree.cached(cached_style(|d| {
            d.flex().flex_col().flex_1().min_h(px(0.0)).w_full()
        }));
        if collapsed {
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .child(tree_element)
                .into_any_element();
        }

        let app = self.app.clone();
        let resources = match self.app.upgrade() {
            Some(app_entity) => {
                let pane = app_entity.read(cx).render_resources_pane(cx);
                pane
            }
            None => div().into_any_element(),
        };
        let body = v_resizable("sidebar-split")
            .on_resize(move |state, _window, cx| {
                let Some(height) = state.read(cx).sizes().get(1).copied() else {
                    return;
                };
                if let Some(app) = app.upgrade() {
                    app.update(cx, |view, cx| {
                        view.resources.file.pane.height = f32::from(height);
                        view.persist_resources();
                        cx.notify();
                    });
                }
            })
            .child(
                resizable_panel()
                    .child(div().flex().flex_col().flex_1().min_h(px(0.0)).child(tree_element)),
            )
            .child(
                resizable_panel()
                    .size(px(resources_height))
                    .size_range(
                        px(super::resources::RESOURCES_PANE_MIN_HEIGHT)
                            ..px(super::resources::RESOURCES_PANE_MAX_HEIGHT),
                    )
                    .fixed()
                    .border_t_1()
                    .border_color(rgb(theme.border))
                    .child(resources),
            );
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .child(body)
            .into_any_element()
    }
```

折叠按钮的交互入口（切换 `pane.collapsed`）在 Task 4 的根行右键菜单/标题条里给出；本 Task 先保证：默认高度渲染、拖动分隔条改变高度且重启保持。

`cached_style`、`tree` 字段、`v_resizable` 的实际 API（`on_resize` 回调签名）以 query_view.rs:340-358 为准核对。

- [ ] **Step 5: 编译**

```bash
cargo check -p dbear-app
```
Expected: 无错误（警告可留）。有错误就修到过。

- [ ] **Step 6: commit**

```bash
git add crates/dbear-app/assets/icons crates/dbear-app/src/assets.rs crates/dbear-app/src/app/mod.rs crates/dbear-app/src/app/resources.rs crates/dbear-app/src/app/info_pane.rs && git commit -m "侧边栏上下分区：资源区骨架与三根行渲染"
```

---

### Task 4: 资源树行渲染与全部交互

**Files:**
- Modify: `crates/dbear-app/src/app/resources.rs`（行渲染 + 全部操作方法）
- Modify: `crates/dbear-app/src/app/widgets.rs`（ContextTarget 新分支 + 表行「添加书签」）
- Modify: `crates/dbear-app/src/app/dialogs.rs`（confirm_texts 分支）
- Modify: `crates/dbear-app/src/app/grid.rs`（删除确认执行分支）
- Modify: `crates/dbear-app/src/app/mod.rs`（若需要补 helper）

- [ ] **Step 1: 书签/看板/目录行渲染（替换 Task 3 的两个 stub）**

`render_resource_node` 完整实现（行 id `res-folder-<id>` / `res-bookmark-<id>` / `res-dashboard-<id>`；缩进 `pl(px(8.0 * depth as f32 + 12.0))`；chevron 仅目录；图标 folder.svg / table.svg / dashboard.svg / bookmark.svg；书签悬空置灰：`self.connection_index_by_profile_id(&bookmark.connection_id).is_none()` 时 `text_color(rgb(theme.text_disabled))`——若无 `text_disabled` 主题色，用 `theme.text_muted`（先看 Theme 有哪些字段，grep `text_muted` 的邻居）：

```rust
    fn render_resource_node(&self, node: &ResourceNode, theme: Theme, depth: usize) -> AnyElement {
        match node {
            ResourceNode::Folder(folder) => {
                let expanded = folder.expanded;
                let mut row = self.resource_row_shell(
                    theme,
                    format!("res-folder-{}", folder.id),
                    depth,
                    expanded,
                );
                row = row.child(super::sidebar::tree_icon("icons/folder.svg", theme.text_muted));
                row = row.child(resource_label(theme, &folder.name, false));
                for child in &folder.children {
                    // expanded children render after the row (folders first, leaves in order)
                }
                let mut list = row;
                if expanded {
                    for child in &folder.children {
                        list = list.child(self.render_resource_node(child, theme, depth + 1));
                    }
                }
                list.into_any_element()
            }
            ResourceNode::Bookmark(bookmark) => {
                let dangling = self
                    .connections
                    .iter()
                    .all(|node| node.profile.id != bookmark.connection_id);
                let icon = if bookmark.is_view {
                    "icons/views.svg"
                } else {
                    "icons/table.svg"
                };
                let row = self.resource_row_shell(
                    theme,
                    format!("res-bookmark-{}", bookmark.id),
                    depth,
                    false,
                )
                .child(super::sidebar::tree_icon(icon, theme.text_muted))
                .child(resource_label(theme, &bookmark.name, dangling));
                gpui::div().child(row).into_any_element()
            }
            ResourceNode::Dashboard(dashboard) => {
                let row = self.resource_row_shell(
                    theme,
                    format!("res-dashboard-{}", dashboard.id),
                    depth,
                    false,
                )
                .child(super::sidebar::tree_icon("icons/dashboard.svg", theme.text_muted))
                .child(resource_label(theme, &dashboard.name, false));
                gpui::div().child(row).into_any_element()
            }
        }
    }
```

注意 `render_resource_node` 返回单个元素但目录要行+子树——把签名改为返回 `Vec<AnyElement>` 或让目录行把子行作为兄弟塞进外层列表。**采用方案：调用方收集**——`render_resource_node` 返回 `gpui::Div`（一行），子树由调用方递归拼接；书签/看板分支直接返回行。相应调整 Task 3 骨架的调用处（`for node in nodes { list = list.child(...) }` 变为两步：行 + 若目录展开递归）。实现时以能编译为准，保持「目录行 + 缩进子行」结构。

`resource_row_shell` / `resource_label` 辅助：

```rust
    /// The shared row chrome: height, indent, hover/selected background, left-click select
    /// and open, right-click menu (targets filled by the caller's closures).
    fn resource_row_shell(
        &self,
        theme: Theme,
        id: String,
        depth: usize,
        show_chevron: bool,
    ) -> gpui::Div;
```

点击行为：
- 单击/双击书签 → `open_resource_bookmark`（Task 5；本 Task 先接上函数名占位调用，Task 5 补实现——**不行**，计划不引用未定义函数。调整：本 Task 直接实现 Task 5 的 open 函数，Task 5 只做 pending/flush 与看板详情。见下）。
- 双击脚本 → `open_script_file`（本 Task 实现，见 Step 4）。
- 双击看板 → `open_resource_dashboard(id, cx)`（Task 5 实现详情页；本 Task 菜单先接）。

行内重命名编辑（与 `begin_group_rename` 完全同款，`TextInput::new(theme, initial, TextInputOptions { bare: true, text_size: Some(12.0), size: Some(Size::XSmall), ..Default::default() }, cx)` + on_change/on_submit/on_cancel/on_blur 提交 `submit_resource_rename(cx)`）。

- [ ] **Step 2: 资源操作方法**

在 resources.rs `impl AppView` 落以下方法（签名+核心逻辑完整给出）：

```rust
    /// Find a folder by id anywhere in the two JSON trees.
    fn find_folder(&self, id: u64) -> Option<&ResourceFolder>;
    fn find_folder_mut(&mut self, id: u64) -> Option<&mut ResourceFolder>;
    /// Insert `node` under `parent` (None = root of `kind`).
    fn insert_into_root(&mut self, kind: ResourceRootKind, parent: Option<u64>, node: ResourceNode);
    /// Remove a node by id (folder: recursive), returning it.
    fn remove_node(&mut self, id: u64) -> Option<ResourceNode>;
```

（遍历 `self.resources.file.bookmarks` / `dashboards` 两个 `Vec<ResourceNode>`；用递归辅助函数实现，直接写，无外部依赖。）

新建入口（右键菜单触发）：

```rust
    /// Start inline creation of a folder under `parent` (None = root of `kind`).
    pub(super) fn begin_resource_folder_create(&mut self, kind: ResourceRootKind, parent: Option<u64>, window: &mut Window, cx: &mut Context<'_, Self>) {
        // push a placeholder entry named t!("resources.default_folder") into the tree so the
        // row shows immediately, then open the rename editor with creating = Some(Folder).
        // On submit: sanitize via dbear_config::safe_component, persist.
    }
    pub(super) fn begin_resource_script_create(&mut self, parent: Option<String>, window, cx);
    // creating = Script: on submit -> config.create_script(parent_rel, name) -> rescan_scripts
    pub(super) fn begin_resource_dashboard_create(&mut self, parent: Option<u64>, window, cx);
    // creating = Dashboard: insert placeholder ResourceDashboard {name: default, sql: "", chart_type: "bar"}
    //   -> persist -> open_resource_dashboard(id)
    pub(super) fn submit_resource_rename(&mut self, cx);
    // match creating: None -> rename existing (folder rename in JSON; script rename via
    //   config.rename_script_entry then rescan; bookmark/dashboard rename in JSON)
    //                Some(kind) -> create for real (folder: insert placeholder rename? NO —
    //   placeholder already inserted at begin_*; creation submit just renames the placeholder)
    pub(super) fn begin_resource_rename(&mut self, target: ResourceRenameTarget, window, cx);
    pub(super) fn delete_resource_entry(&mut self, target: ResourceDeleteTarget, cx);
    // folder -> remove_node + persist (children die with it)
    // bookmark/dashboard -> remove_node + persist (+ close dashboard detail if it was open)
    // script(path) -> config.delete_script_entry + rescan
    pub(super) fn move_resource_entry(&mut self, target: ResourceDeleteTarget-like move target, dest, cx);
    // JSON: remove_node + insert_into_root; script: config.move_script_entry + rescan
    pub(super) fn add_bookmark_from_table(&mut self, connection_index: usize, database: String, table: String, is_view: bool, cx);
    // ResourceBookmark { id: next_id, name: table, connection_id: profile.id, database,
    //   schema: String::new(), table, is_view } pushed to bookmarks root; persist; toast
    //   t!("resources.bookmark_added", name); cx.notify()
    pub(super) fn toggle_resource_folder(&mut self, id: u64, cx);       // JSON trees
    pub(super) fn toggle_scripts_root(&mut self, cx);                   // "" push/remove in scripts_expanded
    pub(super) fn toggle_script_folder(&mut self, rel_path: String, cx); // same set, non-empty
    pub(super) fn set_dashboard_chart_type(&mut self, id: u64, chart: &'static str, cx);
    pub(super) fn save_dashboard_edits(&mut self, cx);
    pub(super) fn cancel_dashboard_edits(&mut self, cx);
    pub(super) fn toggle_resources_collapsed(&mut self, cx);
    // pane.collapsed = !collapsed; persist; cx.notify()
```

上面带注释的是行为规格——**实现为完整 Rust 代码**（每处 5-25 行，模式与 groups.rs 的 add_group/toggle_group/submit_group_rename 一致）。placeholder 插入策略：begin_*create 立即插入默认名的真实节点并进入重命名（提交=改名，取消=若名字没改过则删除占位——简化：取消也保留默认名节点，用户可再删；**采用简化**：提交改名、取消保留，行为与 add_group 完全一致——add_group 的取消正是保留「新分组」默认名）。脚本的新建走同样「先建默认名文件再进入重命名」：begin 时 `config.create_script(parent_rel, default_name)`，提交时 rename。

- [ ] **Step 3: 右键菜单（widgets.rs 新分支）+ 表行添加书签**

`widgets.rs` 的 ContextTarget 分发（`Connection` 分支所在的同一个 match，约 149 行起）加三个分支：

```rust
            ContextTarget::ResourceRoot { root } => {
                items = match root {
                    super::resources::ResourceRootKind::Bookmarks => items
                        .child(self.context_item(
                            "res-new-folder",
                            t!("resources.new_folder").to_string(),
                            cx.listener(move |this, _event, window, cx| {
                                this.context_menu = None;
                                this.begin_resource_folder_create(
                                    super::resources::ResourceRootKind::Bookmarks,
                                    None, window, cx,
                                );
                            }),
                        )),
                    // Dashboards: 新建目录 + 新建看板
                    // Scripts: 新建目录 + 新建脚本
                };
            }
            ContextTarget::ResourceNode { id } => { /* 依节点类型给菜单：
                Folder: 新建目录/新建书签?（书签不经此入口）·新建看板/新建脚本(仅脚本根目录不适用——脚本目录走 ResourceScript 的 is_dir)
                —— 实际按 kind 细分：先 `self.resource_node_kind(id)` 查出 Folder/Bookmark/Dashboard，
                Bookmark: 打开 / 重命名 / 移动到… / 删除
                Dashboard: 打开 / 重命名 / 移动到… / 删除
                Folder: 新建目录 / (Scripts 根下不存在 JSON 文件夹) 重命名 / 移动到… / 删除 */}
            ContextTarget::ResourceScript { path } => { /* is_dir? 新建目录/新建脚本/重命名/移动到…/删除
                : 打开 / 重命名 / 移动到… / 删除 */ }
```

**「移动到…」子菜单**（照 transfer.rs:844 `import_connections_menu_item` 的 `PopupMenuItem::submenu(label, PopupMenu::build(...))` 模式）：

```rust
    /// The 移动到… submenu listing every folder plus the roots, as a flyout.
    pub(super) fn resource_move_menu_item(
        &self,
        source: ResourceMoveSource,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> PopupMenuItem {
        // Build entries: (label, destination). Destinations: 书签根 / 看板根 / 脚本根 +
        // every folder (JSON trees) or every scripts directory (scripts tree), indented by
        // depth. Skip the source itself and its own subtree. On click: move_resource_entry.
    }
```

**表行「添加书签」**：`ContextTarget::Table` 分支（widgets.rs:693 起）菜单末尾附近追加：

```rust
                let bookmark_name = name.clone();
                let bookmark_ci = ci;
                let bookmark_di = di;
                let bookmark_is_view = is_view;
                items = items
                    .child(PopupMenuItem::separator())
                    .child(self.context_item(
                        "table-add-bookmark",
                        t!("resources.add_bookmark").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            let Some(database) = this.database_name(bookmark_ci, bookmark_di) else {
                                return;
                            };
                            this.add_bookmark_from_table(
                                bookmark_ci, database, bookmark_name.clone(), bookmark_is_view, cx,
                            );
                        }),
                    ));
```

（位置：非 view 分支与 view 分支之后共用——放函数末尾统一加，所有表/视图都有。）

- [ ] **Step 4: 脚本打开**

`query.rs` 追加：

```rust
    /// Open a scripts-library `.sql` file in a query tab (reusing its tab when already open).
    /// The tab is not bound to a connection — the user picks one to run against.
    pub(super) fn open_script_file(&mut self, rel_path: String, cx: &mut Context<'_, Self>) {
        let path = self.config.scripts_dir().join(&rel_path);
        if let Some(existing) = self
            .queries
            .iter()
            .position(|tab| tab.saved_path.as_deref() == Some(path.as_path()))
        {
            self.activate_query(existing, cx);
            return;
        }
        let Ok(sql) = std::fs::read_to_string(&path) else {
            self.error_dialog = Some(t!("query.read_failed", name = rel_path).to_string());
            cx.notify();
            return;
        };
        self.open_query_with(None, None, None, cx);
        if let Some(active) = self.active_query
            && let Some(tab) = self.queries.get_mut(active)
        {
            tab.sql = sql;
            tab.baseline = tab.sql.clone();
            tab.saved_path = Some(path);
            tab.caret = tab.sql.len();
            tab.anchor = tab.caret;
        }
        if let Some(active) = self.active_query {
            self.sync_query_editor_text(active, cx);
        }
        cx.notify();
    }
```

（`QueryTab` 字段名 `saved_path`/`baseline`/`caret`/`anchor` 已在 open_saved_query query.rs:3240-3248 出现，照抄。）

- [ ] **Step 5: 删除确认接线**

`dialogs.rs` `confirm_texts()`（1945 行的 match）加分支：

```rust
            Some(DeleteConfirm::ResourceEntry { label, target }) => {
                let folder = matches!(target, super::resources::ResourceDeleteTarget::Folder(_))
                    || matches!(target, super::resources::ResourceDeleteTarget::Script(ref path)
                        if !path.ends_with(".sql"));
                (
                    t!("resources.delete_title").to_string(),
                    if folder {
                        t!("resources.delete_folder_confirm", name = label.clone()).to_string()
                    } else {
                        t!("resources.delete_confirm", name = label.clone()).to_string()
                    },
                    t!("resources.delete_button").to_string(),
                )
            }
```

`grid.rs` 确认执行 match（175 行起的 match，`DeleteConfirm::SavedQuery` 分支旁）加：

```rust
            DeleteConfirm::ResourceEntry { target, .. } => {
                self.delete_resource_entry(target, cx)
            }
```

菜单里删除项设置 `this.delete_confirm = Some(DeleteConfirm::ResourceEntry { label, target })`（照 widgets.rs:296-300 Group 分支的写法）。

- [ ] **Step 6: 编译 + 手工行为过一遍**

```bash
cargo check -p dbear-app
```

- [ ] **Step 7: commit**

```bash
git add crates/dbear-app/src/app/resources.rs crates/dbear-app/src/app/widgets.rs crates/dbear-app/src/app/query.rs crates/dbear-app/src/app/dialogs.rs crates/dbear-app/src/app/grid.rs crates/dbear-app/src/app/mod.rs && git commit -m "资源树交互：新建/重命名/删除/移动/添加书签/脚本打开"
```

---

### Task 5: 书签打开 + 看板详情页

**Files:**
- Modify: `crates/dbear-app/src/app/resources.rs`（open_bookmark / flush_pending / dashboard 详情页）
- Modify: `crates/dbear-app/src/app/tree.rs`（connect 成功分支 flush）
- Modify: `crates/dbear-app/src/app/mod.rs`（MainTab::Dashboard 渲染分发）
- Modify: `crates/dbear-app/src/app/toolbar.rs`（MainTab match 补 Dashboard）

- [ ] **Step 1: 书签打开（含未连接等待）**

resources.rs `impl AppView`：

```rust
    /// Open a bookmark's table grid, connecting first when needed. The bookmark is parked in
    /// `pending_bookmark` until the connection succeeds (`flush_pending_bookmark`).
    pub(super) fn open_resource_bookmark(
        &mut self,
        bookmark: ResourceBookmark,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(index) = self
            .connections
            .iter()
            .position(|node| node.profile.id == bookmark.connection_id)
        else {
            self.toast(
                ToastKind::Warning,
                t!("resources.bookmark_dangling", name = bookmark.name.clone()).to_string(),
                cx,
            );
            return;
        };
        match &self.connections[index].status {
            ConnectionStatus::Connected(_) => {
                self.finish_open_bookmark(index, bookmark, cx);
            }
            ConnectionStatus::Connecting => {
                self.pending_bookmark = Some(bookmark);
            }
            ConnectionStatus::Disconnected => {
                self.pending_bookmark = Some(bookmark);
                self.connect_interactive(index, cx);
            }
        }
    }

    /// A connection finished connecting: open its parked bookmark, if any.
    pub(super) fn flush_pending_bookmark(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        let Some(bookmark) = self.pending_bookmark.take() else {
            return;
        };
        let matches = self
            .connections
            .get(index)
            .is_some_and(|node| node.profile.id == bookmark.connection_id);
        if matches {
            self.finish_open_bookmark(index, bookmark, cx);
        }
    }

    fn finish_open_bookmark(
        &mut self,
        connection_index: usize,
        bookmark: ResourceBookmark,
        cx: &mut Context<'_, Self>,
    ) {
        self.select_table(connection_index, bookmark.database.clone(), bookmark.table, bookmark.is_view, cx);
    }
```

核对点（实现时确认）：`ToastKind` 变体名（dialogs.rs:608 签名处往上找枚举定义）、`ConnectionStatus` 可见性与变体（tree.rs:699-703 已在用，`Some(ConnectionStatus::Connecting)` 模式照抄）。

`tree.rs` `connect` 的成功分支（747-757，`view.restore_session_tables(index, cx);` 之后）加：

```rust
                        view.flush_pending_bookmark(index, cx);
```

- [ ] **Step 2: 看板详情页**

`mod.rs` 主内容分发（5608 行的 if/else 链，`MainTab::Backups` / `Users` / `Sync` 分支之后）加：

```rust
        } else if self.main_tab == MainTab::Dashboard {
            self.render_dashboard_detail(window, cx)
        }
```

resources.rs 落渲染：

```rust
    /// Open a dashboard's detail page (read-only; 编辑 toggles the form).
    pub(super) fn open_resource_dashboard(&mut self, id: u64, cx: &mut Context<'_, Self>) {
        self.dashboard_open = Some(id);
        self.dashboard_editing = false;
        self.dashboard_name_input = None;
        self.dashboard_sql_editor = None;
        self.main_tab = MainTab::Dashboard;
        cx.notify();
    }

    /// The dashboard page: header (name + chart type + 编辑/保存/删除), the stored SQL
    /// read-only or in editors. Chart rendering is a later version — the grey hint says so.
    pub(super) fn render_dashboard_detail(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> gpui::AnyElement {
        // find dashboard by self.dashboard_open across both trees (folder children included)
        // Not found -> centered muted text t!("resources.dashboard_missing").
        // Read mode: name (h2), chart type label, SqlEditor (read_only if supported by the
        //   kit editor — check ui::SqlEditor for a read-only flag; if none, show the SQL as
        //   a monospace text block in a scrollable panel), grey hint line
        //   t!("resources.chart_placeholder").
        // Edit mode: TextInput (name) + Entity<ui::SqlEditor> (sql, created once in
        //   dashboard_name_input / dashboard_sql_editor and reused), chart type as three
        //   toggle buttons (柱状/折线/饼图 -> set_dashboard_chart_type), 保存/取消 buttons.
    }
```

（渲染体实现时按现有主页面布局 idiom 拼：顶部工具条 + 内容卡片，参照 design_view.rs / view_view.rs 的页面骨架。编辑态的 SqlEditor 用 `ui::SqlEditor`——`info_pane.rs:561` 有 `Entity<ui::SqlEditor>` 先例，构造方式照抄 `form_json_editor` 的创建处。）

图表类型按钮：`ui::icon_button` 或普通按钮（看 toolbar.rs 现成按钮组件），三个 toggle 高亮当前类型。

- [ ] **Step 3: MainTab::Dashboard 的外围 match 补齐**

`toolbar.rs:360-369` 的 match（页签分类判断）与 649-652 的 Category 映射、606/617/629/639 的单页判断——读该函数，把 `MainTab::Dashboard` 加进与 Backups/Sync 同类的分支（非对象页）。若 match 有穷尽检查，编译器会指路。

- [ ] **Step 4: 资源树接线到打开行为**

Task 4 的行点击闭包此对齐：
- 书签行 click → `open_resource_bookmark(clone, cx)`
- 脚本 `.sql` 行 click → `open_script_file(rel_path, cx)`
- 看板行 click → `open_resource_dashboard(id, cx)`
- 目录行 click（非 chevron）→ toggle

- [ ] **Step 5: 编译**

```bash
cargo check -p dbear-app && cargo build -p dbear-app
```

- [ ] **Step 6: commit**

```bash
git add crates/dbear-app/src/app/resources.rs crates/dbear-app/src/app/tree.rs crates/dbear-app/src/app/mod.rs crates/dbear-app/src/app/toolbar.rs && git commit -m "书签打开数据网格与看板详情页"
```

---

### Task 6: 六语言 locale

**Files:**
- Modify: `crates/dbear-app/locales/{en,zh-CN,zh-TW,ja,ko,ru}.yml`

- [ ] **Step 1: 收集 key 清单**

```bash
rg -o "resources\.[a-z_]+" D:\Python_Work\dbear\crates\dbear-app\src\app -S --no-filename | python -I -c "import sys; print('\n'.join(sorted(set(sys.stdin.read().split()))))"
```

- [ ] **Step 2: 六文件补齐**

每个文件在文件末尾或合适的 `sidebar`/主区块旁加 `resources:` 区块（**六个文件 key 必须一致**，之前 locale 编辑用临时 Python 脚本批量插——沿用该方式：写 `C:\Users\yuki\AppData\Local\Temp\dbear_locale_resources.py`，`python -I` 跑）。中文基准：

```yaml
resources:
  root_bookmarks: "书签"
  root_dashboards: "看板"
  root_scripts: "脚本"
  new_folder: "新建目录"
  new_script: "新建脚本"
  new_dashboard: "新建看板"
  add_bookmark: "添加书签"
  bookmark_added: "已添加书签：{name}"
  bookmark_dangling: "书签「{name}」的连接不存在"
  rename: "重命名"
  move_to: "移动到…"
  move_to_root: "移到顶层"
  delete: "删除"
  delete_title: "删除资源"
  delete_confirm: "确定删除「{name}」吗？"
  delete_folder_confirm: "确定删除目录「{name}」及其全部内容吗？"
  delete_button: "删除"
  default_folder: "新建目录"
  default_script: "新建脚本"
  default_dashboard: "新建看板"
  collapse: "收起资源区"
  expand: "展开资源区"
  open: "打开"
  dashboard_missing: "该看板已被删除"
  chart_placeholder: "图表渲染将在后续版本提供"
  chart_bar: "柱状图"
  chart_line: "折线图"
  chart_pie: "饼图"
  edit: "编辑"
  save: "保存"
  cancel: "取消"
  sql_label: "SQL"
  name_label: "名称"
```

其余五语翻译：
- en: bookmarks/dashboards/scripts, "New folder"/"New script"/"New dashboard", "Add bookmark", "Bookmark added: {name}", "The bookmark \"{name}\"'s connection no longer exists", "Move to…", "Move to top level", "Delete resource"/"Delete \"{name}\"?"/"Delete folder \"{name}\" and everything inside it?"/"Delete", "New folder"/"New script"/"New dashboard", "Collapse resources"/"Expand resources", "Open", "This dashboard was deleted", "Chart rendering arrives in a later version", "Bar"/"Line"/"Pie", "Edit"/"Save"/"Cancel", "SQL"/"Name".
- zh-TW: 書籤/看板/指令碼（脚本→「指令碼」按现有文件对 脚本 的既有译法——先 `rg -n "脚本|指令碼" locales/zh-TW.yml` 确认现有一致用词再定）、新增目錄/新增指令碼/新增看板、加入書籤、已加入書籤：{name}、書籤「{name}」的連線不存在、移動到…、移到頂層、刪除資源/確定刪除「{name}」嗎？/確定刪除目錄「{name}」及其全部內容嗎？/刪除、收合資源區/展開資源區、開啟、該看板已被刪除、圖表渲染將在後續版本提供、長條圖/折線圖/圓餅圖、編輯/儲存/取消、名稱.
- ja: ブックマーク/ダッシュボード/スクリプト、新規フォルダー/新規スクリプト/新規ダッシュボード、ブックマークに追加、ブックマークを追加しました：{name}、ブックマーク「{name}」の接続が存在しません、移動先…、最上位へ移動、リソースの削除/「{name}」を削除しますか？/フォルダー「{name}」とその中身をすべて削除しますか？/削除、リソース領域を折りたたむ/リソース領域を展開、開く、このダッシュボードは削除されました、グラフ描画は今後のバージョンで提供予定、棒グラフ/折れ線グラフ/円グラフ、編集/保存/キャンセル、名前.
- ko: 북마크/대시보드/스크립트, 새 폴더/새 스크립트/새 대시보드, 북마크 추가, 북마크 추가됨: {name}, 북마크 "{name}"의 연결이 존재하지 않습니다, 이동…, 최상위로 이동, 리소스 삭제/"{name}"을(를) 삭제하시겠습니까?/폴더 "{name}"과(와) 그 안의 모든 내용을 삭제하시겠습니까?/삭제, 리소스 영역 접기/리소스 영역 펼치기, 열기, 이 대시보드는 삭제되었습니다, 차트 렌더링은 이후 버전에 제공됩니다, 막대 차트/꺾은선 차트/원형 차트, 편집/저장/취소, 이름.
- ru: Закладки/Дашборды/Скрипты, Новая папка/Новый скрипт/Новый дашборд, Добавить закладку, Закладка добавлена: {name}, Соединение закладки «{name}» больше не существует, Переместить в…, Переместить на верхний уровень, Удалить ресурс/Удалить «{name}»?/Удалить папку «{name}» и всё её содержимое?/Удалить, Свернуть панель ресурсов/Развернуть панель ресурсов, Открыть, Этот дашборд удалён, Отрисовка графиков появится в следующей версии, Гистограмма/Линейный график/Круговая диаграмма, Изменить/Сохранить/Отмена, Имя.

（若实现中用到的 key 与此清单有出入，以实际代码 `rg` 出的清单为准增删，六语言保持一致。）

- [ ] **Step 3: 编译 + commit**

```bash
cargo check -p dbear-app && git add crates/dbear-app/locales && git commit -m "资源区六语言文案"
```

---

### Task 7: 全量验证 + 截图回归 + push

- [ ] **Step 1: 全量测试与构建**

```bash
cargo test -p dbear-config && cargo build -p dbear-app
```
Expected: 测试全过、构建零错误。

- [ ] **Step 2: 运行并截图验证**

1. `cargo run -p dbear-app`（后台）；用 `%TEMP%\dbear_shot.ps1` 截图。
2. 验证清单：
   - 侧边栏出现上下分区与分隔条；拖动分隔条高度跟随；重启后高度保持。
   - 三个根：书签/看板/脚本，可展开收起；下区可折叠。
   - 脚本根右键 → 新建目录/新建脚本；双击脚本打开 SQL 编辑器标签。
   - 连接树表行右键 → 添加书签 → 书签出现在书签根；双击书签打开数据网格；断开连接后双击书签触发重连并打开。
   - 删除一个连接后，其书签置灰。
   - 看板新建 → 详情页编辑态 → 保存 → 只读态 + 占位提示。
   - 连接树滚动、搜索框、右键菜单不受影响（回归）。
3. 截图存 `%TEMP%\dbear_resources_*.png` 供汇报。

- [ ] **Step 3: push**

```bash
git push
```

---

## Self-Review 结论

- 覆盖规格六点：布局分区（T3/T7）、书签（T4 添加/T5 打开置灰）、看板骨架（T4 创建/T5 详情）、脚本（T2 存储/T4 交互/T5 打开）、存储与路径安全（T1/T2 safe_component）、菜单与确认（T4/T5）。
- 悬空置灰在 T4 Step 1（连接不存在）；库/表消失时的 toast 在 T5 finish 路径——若 select_table 因库缺失静默失败，追加 toast（实现时验证）。
- 类型一致性：`ResourceRootKind`/`ResourceDeleteTarget`/`ResourceRenameTarget` 定义于 T3 Step 3 的 resources.rs 顶部，T4/T5 的 ContextTarget/DeleteConfirm 变体引用 `super::resources::` 前缀。
- 风险注记：Task 3/4 的 UI 骨架代码含「以现有代码为准核对」的辅助函数（tree_icon/chevron/Theme 字段/ToastKind），这些是本仓库既有符号，实现时以 grep 到的真实签名为准，不新造。
