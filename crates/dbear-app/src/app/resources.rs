//! The sidebar's bottom resources pane: 书签 (bookmarks), 看板 (dashboards) and 脚本 (scripts),
//! one tree with three fixed roots. State lives on `AppView` (like `tree_layout` and
//! `group_rename`); `SidebarHost` invokes the renderers below the connection tree and owns the
//! drag-resizable split. The bookmark and dashboard trees are stored in `resources.json`; the
//! scripts tree *is* the `scripts/` directory on disk, so files edited outside the app still
//! show up.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use dbear_config::{ResourceBookmark, ResourceDashboard, ResourceFolder, ResourceNode};
use gpui_kit::component::Size;

use super::*;

/// Clamp bounds of the bottom pane (the splitter and the persisted height).
pub(super) const RESOURCES_PANE_MIN_HEIGHT: f32 = 120.0;
pub(super) const RESOURCES_PANE_MAX_HEIGHT: f32 = 640.0;
/// Row height of every resources row (the connection tree's rows are 20-22px).
const RESOURCES_ROW_HEIGHT: f32 = 22.0;
/// Per-level indent of the tree.
const RESOURCES_INDENT: f32 = 16.0;

/// Which fixed root a row belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

    /// Index into the roots' in-memory expanded flags.
    fn expanded_slot(self) -> usize {
        match self {
            ResourceRootKind::Bookmarks => 0,
            ResourceRootKind::Dashboards => 1,
            ResourceRootKind::Scripts => 2,
        }
    }
}

/// What a delete confirmation will remove.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ResourceDeleteTarget {
    /// A folder of the bookmark or dashboard tree (deletes recursively).
    Folder(u64),
    Bookmark(u64),
    Dashboard(u64),
    /// A scripts-tree entry, by its forward-slash path relative to `scripts/` (a directory
    /// deletes recursively).
    Script(String),
}

impl ResourceDeleteTarget {
    /// The row's display name, for the confirmation dialog.
    fn label(&self, view: &AppView) -> String {
        match self {
            ResourceDeleteTarget::Folder(id) => view
                .find_folder(*id)
                .map(|folder| folder.name.clone())
                .unwrap_or_default(),
            ResourceDeleteTarget::Bookmark(id) => view
                .find_bookmark(*id)
                .map(|bookmark| bookmark.name.clone())
                .unwrap_or_default(),
            ResourceDeleteTarget::Dashboard(id) => view
                .find_dashboard(*id)
                .map(|dashboard| dashboard.name.clone())
                .unwrap_or_default(),
            ResourceDeleteTarget::Script(path) => path
                .rsplit('/')
                .next()
                .unwrap_or(path)
                .trim_end_matches(".sql")
                .to_string(),
        }
    }
}

/// What an in-progress rename binds to. Creation reuses the same editor: the entry is created
/// for real first (with its default name), so a submit is always just a rename — cancelling
/// keeps the default name, exactly like the connection tree's groups.
#[derive(Clone)]
pub(super) enum ResourceRenameTarget {
    Folder(u64),
    Bookmark(u64),
    Dashboard(u64),
    /// A scripts-tree entry (file or folder), by its relative path.
    Script(String),
}

/// Where a 移动到… submenu's source lives, so the same builder serves JSON nodes and scripts
/// entries.
#[derive(Clone)]
pub(super) enum ResourceMoveSource {
    Node(u64),
    Script(String),
}

/// One `.sql` file or folder scanned out of the scripts directory.
#[derive(Debug, Clone)]
pub(super) struct ScriptEntry {
    /// Display name (file stem, or folder name).
    pub name: String,
    /// Forward-slash path relative to `scripts/`; folders carry no extension.
    pub rel_path: String,
    pub is_dir: bool,
    pub children: Vec<ScriptEntry>,
}

/// The open dashboard's latest SQL run.
#[derive(Clone)]
pub(super) enum DashboardRunState {
    Idle,
    Loading,
    Loaded(DashboardRunResult),
    Failed(String),
}

/// A dashboard query's rows, kept for charting and the row/elapsed summary line.
#[derive(Clone)]
pub(super) struct DashboardRunResult {
    pub(super) columns: Vec<String>,
    pub(super) rows: Vec<Vec<CellValue>>,
    pub(super) elapsed: std::time::Duration,
    pub(super) truncated: bool,
}

/// The row being renamed inline (the `add_group` interaction).
pub(super) struct ResourceRenameEdit {
    pub target: ResourceRenameTarget,
    pub name: String,
    pub input: Entity<TextInput>,
}

/// Everything the pane renders from.
pub(super) struct ResourcesState {
    pub file: dbear_config::ResourcesFile,
    /// The scripts tree, rescanned after every scripts-directory change.
    pub scripts: Vec<ScriptEntry>,
    /// The selected row's id (`res-…`), mirroring the connection tree's selection behavior.
    pub selection: Option<String>,
    pub rename: Option<ResourceRenameEdit>,
    /// The three fixed roots' in-memory expanded state (not persisted; the trees open shown).
    pub roots_expanded: [bool; 3],
}

impl ResourcesState {
    pub(super) fn load(config: &dbear_config::ConfigStore) -> Self {
        let file = config.load_resources().unwrap_or_default();
        let scripts = scan_scripts(&config.scripts_dir(), Path::new(""));
        Self {
            file,
            scripts,
            selection: None,
            rename: None,
            roots_expanded: [true; 3],
        }
    }

    /// Allocate the next global id.
    pub(super) fn next_id(&mut self) -> u64 {
        let id = self.file.next_id;
        self.file.next_id += 1;
        id
    }

    /// Whether the scripts root (or one of its folders) is expanded.
    fn scripts_expanded(&self, rel_dir: &str) -> bool {
        self.file
            .scripts_expanded
            .iter()
            .any(|open| open == rel_dir)
    }
}

/// Depth-first scan of the scripts directory, sorted folders-first then by name. `rel` is the
/// forward-slash path under the scripts root (empty at the top).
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
        let node = ScriptEntry {
            name: if is_dir {
                name
            } else {
                name.trim_end_matches(".sql").to_string()
            },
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
    let by_name =
        |a: &ScriptEntry, b: &ScriptEntry| a.name.to_lowercase().cmp(&b.name.to_lowercase());
    folders.sort_by(by_name);
    files.sort_by(by_name);
    folders.extend(files);
    folders
}

// ----- Tree traversal helpers ----------------------------------------------------------------

fn find_folder_in(nodes: &[ResourceNode], id: u64) -> Option<ResourceFolder> {
    for node in nodes {
        if let ResourceNode::Folder(folder) = node {
            if folder.id == id {
                return Some(folder.clone());
            }
            if let Some(found) = find_folder_in(&folder.children, id) {
                return Some(found);
            }
        }
    }
    None
}

fn find_folder_mut_in(nodes: &mut [ResourceNode], id: u64) -> Option<&mut ResourceFolder> {
    for node in nodes {
        if let ResourceNode::Folder(folder) = node {
            if folder.id == id {
                return Some(folder);
            }
            if let Some(found) = find_folder_mut_in(&mut folder.children, id) {
                return Some(found);
            }
        }
    }
    None
}

/// The id of the folder directly holding `node_id`, plus the root kind it lives under.
fn folder_of_node_in(
    nodes: &[ResourceNode],
    kind: ResourceRootKind,
    node_id: u64,
) -> Option<(ResourceRootKind, u64)> {
    for node in nodes {
        if let ResourceNode::Folder(folder) = node {
            let holds = folder.children.iter().any(|child| match child {
                ResourceNode::Folder(inner) => inner.id == node_id,
                ResourceNode::Bookmark(bookmark) => bookmark.id == node_id,
                ResourceNode::Dashboard(dashboard) => dashboard.id == node_id,
            });
            if holds {
                return Some((kind, folder.id));
            }
            if let Some(found) = folder_of_node_in(&folder.children, kind, node_id) {
                return Some(found);
            }
        }
    }
    None
}

fn remove_node_in(nodes: &mut Vec<ResourceNode>, id: u64) -> Option<ResourceNode> {
    let index = nodes.iter().position(|node| match node {
        ResourceNode::Folder(folder) => folder.id == id,
        ResourceNode::Bookmark(bookmark) => bookmark.id == id,
        ResourceNode::Dashboard(dashboard) => dashboard.id == id,
    });
    if let Some(index) = index {
        return Some(nodes.remove(index));
    }
    for node in nodes.iter_mut() {
        if let ResourceNode::Folder(folder) = node
            && let Some(removed) = remove_node_in(&mut folder.children, id)
        {
            return Some(removed);
        }
    }
    None
}

/// Whether the folder `candidate` sits inside folder `ancestor`'s subtree (used to refuse
/// moving a folder into itself).
fn subtree_holds_folder(nodes: &[ResourceNode], ancestor: u64, candidate: u64) -> bool {
    for node in nodes {
        if let ResourceNode::Folder(folder) = node {
            if folder.id == ancestor {
                return subtree_has(&folder.children, candidate);
            }
            if subtree_holds_folder(&folder.children, ancestor, candidate) {
                return true;
            }
        }
    }
    false
}

fn subtree_has(nodes: &[ResourceNode], candidate: u64) -> bool {
    nodes.iter().any(|node| match node {
        ResourceNode::Folder(folder) => {
            folder.id == candidate || subtree_has(&folder.children, candidate)
        }
        _ => false,
    })
}

/// Walk every leaf of a JSON tree.
fn for_each_leaf<'a>(nodes: &'a [ResourceNode], visit: &mut dyn FnMut(&'a ResourceNode)) {
    for node in nodes {
        visit(node);
        if let ResourceNode::Folder(folder) = node {
            for_each_leaf(&folder.children, visit);
        }
    }
}

/// Walk every leaf of a JSON tree mutably.
fn for_each_leaf_mut(nodes: &mut [ResourceNode], visit: &mut dyn FnMut(&mut ResourceNode)) {
    for node in nodes.iter_mut() {
        visit(node);
        if let ResourceNode::Folder(folder) = node {
            for_each_leaf_mut(&mut folder.children, visit);
        }
    }
}

// ----- AppView: persistence and model edits ---------------------------------------------------

impl AppView {
    /// Persist `resources.json` after any structure change.
    pub(super) fn persist_resources(&self) {
        let _ = self.config.save_resources(&self.resources.file);
    }

    /// Rescan the scripts tree after a scripts-directory change.
    pub(super) fn rescan_scripts(&mut self, cx: &mut Context<'_, Self>) {
        self.resources.scripts = scan_scripts(&self.config.scripts_dir(), Path::new(""));
        cx.notify();
    }

    pub(super) fn find_folder(&self, id: u64) -> Option<ResourceFolder> {
        find_folder_in(&self.resources.file.bookmarks, id)
            .or_else(|| find_folder_in(&self.resources.file.dashboards, id))
    }

    pub(super) fn find_bookmark(&self, id: u64) -> Option<ResourceBookmark> {
        let mut found = None;
        for_each_leaf(&self.resources.file.bookmarks, &mut |node| {
            if let ResourceNode::Bookmark(bookmark) = node
                && bookmark.id == id
            {
                found = Some(bookmark.clone());
            }
        });
        found
    }

    pub(super) fn find_dashboard(&self, id: u64) -> Option<ResourceDashboard> {
        let mut found = None;
        for_each_leaf(&self.resources.file.dashboards, &mut |node| {
            if let ResourceNode::Dashboard(dashboard) = node
                && dashboard.id == id
            {
                found = Some(dashboard.clone());
            }
        });
        found
    }

    /// Which fixed root a JSON node lives under (folder, bookmark or dashboard alike).
    pub(super) fn node_root(&self, node_id: u64) -> Option<ResourceRootKind> {
        folder_of_node_in(
            &self.resources.file.bookmarks,
            ResourceRootKind::Bookmarks,
            node_id,
        )
        .or_else(|| {
            folder_of_node_in(
                &self.resources.file.dashboards,
                ResourceRootKind::Dashboards,
                node_id,
            )
        })
        .map(|(kind, _)| kind)
        .or_else(|| {
            self.resources
                .file
                .bookmarks
                .iter()
                .any(|node| matches!(node, ResourceNode::Folder(f) if f.id == node_id))
                .then_some(ResourceRootKind::Bookmarks)
        })
        .or_else(|| {
            self.resources
                .file
                .dashboards
                .iter()
                .any(|node| matches!(node, ResourceNode::Folder(f) if f.id == node_id))
                .then_some(ResourceRootKind::Dashboards)
        })
        .or_else(|| {
            self.find_bookmark(node_id)
                .map(|_| ResourceRootKind::Bookmarks)
        })
        .or_else(|| {
            self.find_dashboard(node_id)
                .map(|_| ResourceRootKind::Dashboards)
        })
    }

    /// Insert `node` at the root of `kind`, or inside `parent` (a JSON-tree node).
    fn insert_resource_node(
        &mut self,
        kind: ResourceRootKind,
        parent: Option<u64>,
        node: ResourceNode,
    ) {
        match (kind, parent) {
            (ResourceRootKind::Bookmarks, None) => self.resources.file.bookmarks.push(node),
            (ResourceRootKind::Dashboards, None) => self.resources.file.dashboards.push(node),
            (ResourceRootKind::Scripts, _) => {}
            (kind, Some(folder_id)) => {
                let roots = match kind {
                    ResourceRootKind::Bookmarks => &mut self.resources.file.bookmarks,
                    ResourceRootKind::Dashboards => &mut self.resources.file.dashboards,
                    ResourceRootKind::Scripts => return,
                };
                if let Some(folder) = find_folder_mut_in(roots, folder_id) {
                    folder.children.push(node);
                }
            }
        }
        self.persist_resources();
    }

    /// Remove a JSON node by id (a folder removes its subtree), returning it.
    fn remove_resource_node(&mut self, id: u64) -> Option<ResourceNode> {
        remove_node_in(&mut self.resources.file.bookmarks, id)
            .or_else(|| remove_node_in(&mut self.resources.file.dashboards, id))
    }

    // -- creation / rename --------------------------------------------------------------------

    /// Start inline creation of a JSON-tree folder: the folder is created for real under its
    /// default name, then the row enters the rename editor (a submit renames, cancelling keeps
    /// the default — the connection tree's groups work the same way).
    pub(super) fn begin_resource_folder_create(
        &mut self,
        kind: ResourceRootKind,
        parent: Option<u64>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let id = self.resources.next_id();
        self.insert_resource_node(
            kind,
            parent,
            ResourceNode::Folder(ResourceFolder {
                id,
                name: t!("resources.default_folder").to_string(),
                expanded: true,
                children: Vec::new(),
            }),
        );
        if let Some(slot) = match kind {
            ResourceRootKind::Bookmarks => Some(0),
            ResourceRootKind::Dashboards => Some(1),
            ResourceRootKind::Scripts => None,
        } {
            self.resources.roots_expanded[slot] = true;
        }
        cx.notify();
        self.begin_resource_rename(ResourceRenameTarget::Folder(id), window, cx);
    }

    /// Create a scripts folder under `parent_rel` (`""` = scripts root) and open its rename
    /// editor.
    pub(super) fn begin_scripts_folder_create(
        &mut self,
        parent_rel: Option<String>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Ok(path) = self.config.create_script_folder(
            &parent_rel.unwrap_or_default(),
            t!("resources.default_folder").as_ref(),
        ) else {
            return;
        };
        self.rescan_scripts(cx);
        let rel = scripts_rel_path(&path, self);
        self.begin_resource_rename(ResourceRenameTarget::Script(rel), window, cx);
    }

    /// Create an empty script file under `parent_rel` and open its rename editor.
    pub(super) fn begin_resource_script_create(
        &mut self,
        parent_rel: Option<String>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Ok(path) = self.config.create_script(
            &parent_rel.unwrap_or_default(),
            t!("resources.default_script").as_ref(),
        ) else {
            return;
        };
        self.rescan_scripts(cx);
        let rel = scripts_rel_path(&path, self);
        self.begin_resource_rename(ResourceRenameTarget::Script(rel), window, cx);
    }

    /// Create a dashboard entry (named 新建看板, empty SQL, bar chart, bound to the active
    /// connection) and open its detail page straight into edit mode — the SQL is what a new
    /// dashboard is for.
    pub(super) fn begin_resource_dashboard_create(
        &mut self,
        parent: Option<u64>,
        cx: &mut Context<'_, Self>,
    ) {
        let connection_id = self
            .default_query_connection(cx)
            .and_then(|index| self.connections.get(index))
            .map(|node| node.profile.id.clone())
            .unwrap_or_default();
        let id = self.resources.next_id();
        self.insert_resource_node(
            ResourceRootKind::Dashboards,
            parent,
            ResourceNode::Dashboard(ResourceDashboard {
                id,
                name: t!("resources.default_dashboard").to_string(),
                sql: String::new(),
                chart_type: "bar".to_string(),
                connection_id,
                database: String::new(),
            }),
        );
        self.resources.roots_expanded[1] = true;
        cx.notify();
        self.open_resource_dashboard(id, cx);
        self.begin_dashboard_edit(cx);
    }

    /// Open the inline rename editor for an existing entry.
    pub(super) fn begin_resource_rename(
        &mut self,
        target: ResourceRenameTarget,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let initial = match &target {
            ResourceRenameTarget::Folder(id) => self
                .find_folder(*id)
                .map(|folder| folder.name)
                .unwrap_or_default(),
            ResourceRenameTarget::Bookmark(id) => self
                .find_bookmark(*id)
                .map(|bookmark| bookmark.name)
                .unwrap_or_default(),
            ResourceRenameTarget::Dashboard(id) => self
                .find_dashboard(*id)
                .map(|dashboard| dashboard.name)
                .unwrap_or_default(),
            ResourceRenameTarget::Script(path) => path
                .rsplit('/')
                .next()
                .unwrap_or(path)
                .trim_end_matches(".sql")
                .to_string(),
        };
        let initial_for_input = initial.clone();
        let theme = self.theme;
        let weak = cx.weak_entity();
        let change = weak.clone();
        let submit = weak.clone();
        let cancel = weak.clone();
        let blur = weak.clone();
        let input = cx.new(move |cx| {
            TextInput::new(
                theme,
                initial_for_input,
                TextInputOptions {
                    bare: true,
                    text_size: Some(12.0),
                    size: Some(Size::XSmall),
                    ..Default::default()
                },
                cx,
            )
            .on_change(Rc::new(move |text, _window, cx| {
                let _ = change.update(cx, |view, cx| {
                    if let Some(edit) = view.resources.rename.as_mut() {
                        edit.name = text.to_string();
                    }
                    cx.notify();
                });
            }))
            .on_submit(Rc::new(move |_window, cx| {
                let _ = submit.update(cx, |view, cx| {
                    view.submit_resource_rename(cx);
                });
            }))
            .on_cancel(Rc::new(move |_window, cx| {
                let _ = cancel.update(cx, |view, cx| {
                    view.resources.rename = None;
                    cx.notify();
                });
            }))
            // Losing focus commits the edit (click-away saves); ESC already cleared it above,
            // so this is a no-op then.
            .on_blur(Rc::new(move |_window, cx| {
                let _ = blur.update(cx, |view, cx| {
                    if view.resources.rename.is_some() {
                        view.submit_resource_rename(cx);
                    }
                });
            }))
        });
        let input_entity = input.clone();
        self.resources.rename = Some(ResourceRenameEdit {
            target,
            name: initial,
            input,
        });
        input_entity.update(cx, |input, cx| input.focus_state(window, cx));
        cx.notify();
    }

    /// Commit the open rename. Blank names are ignored so the entry keeps a usable label.
    pub(super) fn submit_resource_rename(&mut self, cx: &mut Context<'_, Self>) {
        let Some(edit) = self.resources.rename.take() else {
            return;
        };
        let name = edit.name.trim().to_string();
        if name.is_empty() {
            cx.notify();
            return;
        }
        match edit.target {
            ResourceRenameTarget::Folder(id) => {
                let roots_bookmarks = &mut self.resources.file.bookmarks;
                let renamed = find_folder_mut_in(roots_bookmarks, id)
                    .or_else(|| find_folder_mut_in(&mut self.resources.file.dashboards, id))
                    .map(|folder| folder.name = name.clone());
                if renamed.is_some() {
                    self.persist_resources();
                }
            }
            ResourceRenameTarget::Bookmark(id) => {
                let mut renamed = false;
                for_each_leaf_mut(&mut self.resources.file.bookmarks, &mut |node| {
                    if let ResourceNode::Bookmark(bookmark) = node
                        && bookmark.id == id
                    {
                        bookmark.name = name.clone();
                        renamed = true;
                    }
                });
                if renamed {
                    self.persist_resources();
                }
            }
            ResourceRenameTarget::Dashboard(id) => {
                let mut renamed = false;
                for_each_leaf_mut(&mut self.resources.file.dashboards, &mut |node| {
                    if let ResourceNode::Dashboard(dashboard) = node
                        && dashboard.id == id
                    {
                        dashboard.name = name.clone();
                        renamed = true;
                    }
                });
                if renamed {
                    self.persist_resources();
                }
            }
            ResourceRenameTarget::Script(path) => {
                let _ = self.config.rename_script_entry(&path, &name);
                self.rescan_scripts(cx);
            }
        }
        cx.notify();
    }

    // -- deletion -----------------------------------------------------------------------------

    /// Ask before deleting a resources entry (the menu sets this up; the confirmation runs it).
    pub(super) fn request_resource_delete(
        &mut self,
        target: ResourceDeleteTarget,
        cx: &mut Context<'_, Self>,
    ) {
        let label = target.label(self);
        self.delete_confirm = Some(DeleteConfirm::ResourceEntry { label, target });
        cx.notify();
    }

    /// Run a confirmed delete.
    pub(super) fn delete_resource_entry(
        &mut self,
        target: ResourceDeleteTarget,
        cx: &mut Context<'_, Self>,
    ) {
        match target {
            ResourceDeleteTarget::Dashboard(id) => {
                // The detail page dies with the entry.
                if self.dashboard_open == Some(id) {
                    self.dashboard_open = None;
                    self.main_tab = MainTab::Tables;
                    self.dashboard_run = DashboardRunState::Idle;
                    self.dashboard_run_generation = self.dashboard_run_generation.wrapping_add(1);
                }
                self.remove_resource_node(id);
                self.persist_resources();
            }
            ResourceDeleteTarget::Folder(id) | ResourceDeleteTarget::Bookmark(id) => {
                self.remove_resource_node(id);
                self.persist_resources();
            }
            ResourceDeleteTarget::Script(path) => {
                let _ = self.config.delete_script_entry(&path);
                self.rescan_scripts(cx);
            }
        }
        cx.notify();
    }

    // -- move ---------------------------------------------------------------------------------

    /// Move a JSON node to `dest_kind`'s root, or into `dest_folder`.
    pub(super) fn move_resource_node(
        &mut self,
        id: u64,
        dest_kind: ResourceRootKind,
        dest_folder: Option<u64>,
        cx: &mut Context<'_, Self>,
    ) {
        if dest_folder == Some(id) {
            return;
        }
        if let Some(root) = self.node_root(id)
            && root != dest_kind
        {
            return;
        }
        // A folder cannot move into its own subtree.
        if let Some(folder) = self.find_folder(id)
            && dest_folder.is_some_and(|dest| {
                subtree_holds_folder(
                    std::slice::from_ref(&ResourceNode::Folder(folder.clone())),
                    id,
                    dest,
                )
            })
        {
            return;
        }
        if let Some(node) = self.remove_resource_node(id) {
            self.insert_resource_node(dest_kind, dest_folder, node);
        }
        cx.notify();
    }

    /// Move a scripts entry into `dest_rel_dir` (`""` = scripts root).
    pub(super) fn move_resource_script(
        &mut self,
        rel_path: &str,
        dest_rel_dir: &str,
        cx: &mut Context<'_, Self>,
    ) {
        // Moving a folder into itself or its own subfolder is a no-op.
        if dest_rel_dir == rel_path || dest_rel_dir.starts_with(&format!("{rel_path}/")) {
            return;
        }
        let _ = self.config.move_script_entry(rel_path, dest_rel_dir);
        self.rescan_scripts(cx);
    }

    // -- expansion ----------------------------------------------------------------------------

    pub(super) fn toggle_resource_root(
        &mut self,
        kind: ResourceRootKind,
        cx: &mut Context<'_, Self>,
    ) {
        let slot = kind.expanded_slot();
        self.resources.roots_expanded[slot] = !self.resources.roots_expanded[slot];
        cx.notify();
    }

    pub(super) fn toggle_resource_folder(&mut self, id: u64, cx: &mut Context<'_, Self>) {
        if let Some(folder) = find_folder_mut_in(&mut self.resources.file.bookmarks, id)
            .or_else(|| find_folder_mut_in(&mut self.resources.file.dashboards, id))
        {
            folder.expanded = !folder.expanded;
            self.persist_resources();
        }
        cx.notify();
    }

    pub(super) fn toggle_script_expanded(&mut self, rel_dir: &str, cx: &mut Context<'_, Self>) {
        let open = &mut self.resources.file.scripts_expanded;
        if let Some(index) = open.iter().position(|path| path == rel_dir) {
            open.remove(index);
        } else {
            open.push(rel_dir.to_string());
        }
        self.persist_resources();
        cx.notify();
    }

    /// Collapse / expand the whole bottom pane.
    pub(super) fn toggle_resources_collapsed(&mut self, cx: &mut Context<'_, Self>) {
        self.resources.file.pane.collapsed = !self.resources.file.pane.collapsed;
        self.persist_resources();
        cx.notify();
    }

    // -- bookmarks ----------------------------------------------------------------------------

    /// Add a bookmark for a table/view the user right-clicked in the connection tree.
    pub(super) fn add_bookmark_from_table(
        &mut self,
        connection_index: usize,
        database: String,
        table: String,
        is_view: bool,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(node) = self.connections.get(connection_index) else {
            return;
        };
        let bookmark = ResourceBookmark {
            id: self.resources.next_id(),
            name: table.clone(),
            connection_id: node.profile.id.clone(),
            database,
            schema: String::new(),
            table,
            is_view,
        };
        let name = bookmark.name.clone();
        self.insert_resource_node(
            ResourceRootKind::Bookmarks,
            None,
            ResourceNode::Bookmark(bookmark),
        );
        self.resources.roots_expanded[0] = true;
        self.toast(
            ToastKind::Success,
            t!("resources.bookmark_added", name = name).to_string(),
            cx,
        );
        cx.notify();
    }

    /// Open a bookmark's table grid, connecting first when needed. The bookmark parks in
    /// `pending_bookmark` until the connection succeeds.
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
                ToastKind::Error,
                t!("resources.bookmark_dangling", name = bookmark.name.clone()).to_string(),
                cx,
            );
            return;
        };
        match &self.connections[index].status {
            ConnectionStatus::Connected(_) => {
                let database = bookmark.database.clone();
                let table = bookmark.table.clone();
                let is_view = bookmark.is_view;
                self.select_table(index, database, table, is_view, cx);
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
        let matches = self.pending_bookmark.as_ref().is_some_and(|bookmark| {
            self.connections
                .get(index)
                .is_some_and(|node| node.profile.id == bookmark.connection_id)
        });
        if !matches {
            // Another connection finished connecting; leave the bookmark parked for its own.
            return;
        }
        let Some(bookmark) = self.pending_bookmark.take() else {
            return;
        };
        let database = bookmark.database.clone();
        let table = bookmark.table.clone();
        let is_view = bookmark.is_view;
        self.select_table(index, database, table, is_view, cx);
    }

    // -- scripts ------------------------------------------------------------------------------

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
        let name = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().to_string())
            .unwrap_or_else(|| rel_path.clone());
        if let Some(active) = self.active_query
            && let Some(tab) = self.queries.get_mut(active)
        {
            tab.sql = sql;
            tab.sql_revision += 1;
            tab.baseline = tab.sql.clone();
            tab.name = Some(name);
            tab.saved_path = Some(path);
            tab.caret = tab.sql.len();
            tab.anchor = tab.caret;
        }
        if let Some(active) = self.active_query {
            self.sync_query_editor_text(active, cx);
        }
        cx.notify();
    }

    // -- dashboards ---------------------------------------------------------------------------

    /// Open a dashboard's detail page (runs its SQL against the bound connection and renders
    /// the chart; 编辑 toggles the form). Like the other management pages, it takes over the
    /// content pane: open grids/queries/designs are deactivated (they keep their tabs).
    pub(super) fn open_resource_dashboard(&mut self, id: u64, cx: &mut Context<'_, Self>) {
        self.dashboard_open = Some(id);
        self.dashboard_editing = false;
        self.dashboard_name_input = None;
        self.dashboard_sql_editor = None;
        self.dashboard_connection_combo = None;
        self.dashboard_database_combo = None;
        self.dashboard_connection_draft.clear();
        self.dashboard_database_draft.clear();
        self.dashboard_run = DashboardRunState::Idle;
        self.dashboard_run_generation = self.dashboard_run_generation.wrapping_add(1);
        self.main_tab = MainTab::Dashboard;
        self.active_grid = None;
        self.active_query = None;
        self.active_design = None;
        if self.find_dashboard(id).is_some_and(|dashboard| {
            !dashboard.sql.trim().is_empty() && !dashboard.connection_id.is_empty()
        }) {
            self.run_dashboard_query(cx);
        }
        cx.notify();
    }

    /// Enter the detail page's edit mode: the name field and SQL editor are created once and
    /// their live text mirrored into the drafts.
    pub(super) fn begin_dashboard_edit(&mut self, cx: &mut Context<'_, Self>) {
        let Some(id) = self.dashboard_open else {
            return;
        };
        let Some(dashboard) = self.find_dashboard(id) else {
            return;
        };
        self.dashboard_name_draft = dashboard.name.clone();
        self.dashboard_sql_draft = dashboard.sql.clone();
        let mut connection_id = dashboard.connection_id.clone();
        if connection_id.is_empty() {
            connection_id = self
                .default_query_connection(cx)
                .and_then(|index| self.connections.get(index))
                .map(|node| node.profile.id.clone())
                .unwrap_or_default();
        }
        self.dashboard_connection_draft = connection_id;
        self.dashboard_database_draft = dashboard.database.clone();
        self.ensure_dashboard_edit_combos(cx);
        self.sync_dashboard_edit_combos(cx);
        if self.dashboard_name_input.is_none() {
            let theme = self.theme;
            let weak = cx.weak_entity();
            let mirror = weak.clone();
            let initial = dashboard.name.clone();
            let input = cx.new(move |cx| {
                TextInput::new(theme, initial, TextInputOptions::default(), cx).on_change(Rc::new(
                    move |text, _window, cx| {
                        let _ = mirror.update(cx, |view, cx| {
                            view.dashboard_name_draft = text.to_string();
                            cx.notify();
                        });
                    },
                ))
            });
            self.dashboard_name_input = Some(input);
        }
        if self.dashboard_sql_editor.is_none() {
            let weak = cx.weak_entity();
            let mirror = weak.clone();
            let (font, size) = (self.editor_font(), self.editor_font_size());
            let editor = cx.new(|cx| {
                ui::SqlEditor::new(cx)
                    .options(ui::SqlEditorOptions {
                        language: "sql".into(),
                        font_family: font.into(),
                        font_size: size,
                        line_number: true,
                        readonly: false,
                    })
                    .on_change(Rc::new(move |text, cx| {
                        let _ = mirror.update(cx, |view, cx| {
                            view.dashboard_sql_draft = text.to_string();
                            cx.notify();
                        });
                    }))
            });
            let initial_sql = self.dashboard_sql_draft.clone();
            editor.update(cx, |editor, cx| editor.set_text(initial_sql, cx));
            self.dashboard_sql_editor = Some(editor);
        }
        self.dashboard_editing = true;
        cx.notify();
    }

    /// Leave edit mode without saving.
    pub(super) fn cancel_dashboard_edit(&mut self, cx: &mut Context<'_, Self>) {
        self.dashboard_editing = false;
        self.dashboard_name_input = None;
        self.dashboard_sql_editor = None;
        self.dashboard_connection_combo = None;
        self.dashboard_database_combo = None;
        cx.notify();
    }

    /// Write the drafts back to the dashboard and return to the read-only page, then run the
    /// saved SQL when the bound connection is open.
    pub(super) fn save_dashboard_edits(&mut self, cx: &mut Context<'_, Self>) {
        let Some(id) = self.dashboard_open else {
            return;
        };
        let name = self.dashboard_name_draft.trim().to_string();
        let sql = self.dashboard_sql_draft.clone();
        let connection_id = self.dashboard_connection_draft.clone();
        let database = self.dashboard_database_draft.clone();
        let mut saved = false;
        for_each_leaf_mut(&mut self.resources.file.dashboards, &mut |node| {
            if let ResourceNode::Dashboard(dashboard) = node
                && dashboard.id == id
            {
                if !name.is_empty() {
                    dashboard.name = name.clone();
                }
                dashboard.sql = sql.clone();
                dashboard.connection_id = connection_id.clone();
                dashboard.database = database.clone();
                saved = true;
            }
        });
        if saved {
            self.persist_resources();
        }
        self.dashboard_editing = false;
        self.dashboard_name_input = None;
        self.dashboard_sql_editor = None;
        self.dashboard_connection_combo = None;
        self.dashboard_database_combo = None;
        if saved {
            self.run_dashboard_query(cx);
        }
        cx.notify();
    }

    /// Switch the dashboard's chart type. The chart re-renders from the loaded rows without
    /// running the query again.
    pub(super) fn set_dashboard_chart_type(
        &mut self,
        chart: &'static str,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(id) = self.dashboard_open else {
            return;
        };
        let mut saved = false;
        for_each_leaf_mut(&mut self.resources.file.dashboards, &mut |node| {
            if let ResourceNode::Dashboard(dashboard) = node
                && dashboard.id == id
            {
                dashboard.chart_type = chart.to_string();
                saved = true;
            }
        });
        if saved {
            self.persist_resources();
        }
        cx.notify();
    }

    /// Create the edit form's connection/database pickers on first use. Their options and
    /// selections are refreshed by [`Self::sync_dashboard_edit_combos`].
    fn ensure_dashboard_edit_combos(&mut self, cx: &mut Context<'_, Self>) {
        let theme = self.theme;
        if self.dashboard_connection_combo.is_none() {
            let weak = cx.weak_entity();
            let placeholder = t!("resources.connection_label").to_string();
            let combo = cx.new(|cx| {
                let weak = weak.clone();
                ComboBox::new(theme, Vec::new(), placeholder, 260.0, cx)
                    .field_width(240.0)
                    .height(26.0)
                    .text_size(12.0)
                    .searchable(true)
                    .on_select(Rc::new(move |value, _window, cx| {
                        let value = value.to_string();
                        let _ = weak.update(cx, |app, cx| {
                            app.dashboard_connection_draft = value;
                            app.dashboard_database_draft.clear();
                            app.sync_dashboard_edit_combos(cx);
                            cx.notify();
                        });
                    }))
            });
            self.dashboard_connection_combo = Some(combo);
        }
        if self.dashboard_database_combo.is_none() {
            let weak = cx.weak_entity();
            let placeholder = t!("resources.database_label").to_string();
            let combo = cx.new(|cx| {
                let weak = weak.clone();
                ComboBox::new(theme, Vec::new(), placeholder, 220.0, cx)
                    .field_width(200.0)
                    .height(26.0)
                    .text_size(12.0)
                    .searchable(true)
                    .on_select(Rc::new(move |value, _window, cx| {
                        let value = value.to_string();
                        let _ = weak.update(cx, |app, cx| {
                            app.dashboard_database_draft = value;
                            app.sync_dashboard_edit_combos(cx);
                            cx.notify();
                        });
                    }))
            });
            self.dashboard_database_combo = Some(combo);
        }
    }

    /// Refresh the edit form's connection and database options from the current connection tree.
    fn sync_dashboard_edit_combos(&mut self, cx: &mut Context<'_, Self>) {
        let mut connection_options = Vec::new();
        let mut has_draft_connection = false;
        for node in &self.connections {
            if node.profile.id == self.dashboard_connection_draft {
                has_draft_connection = true;
            }
            let suffix = if matches!(node.status, ConnectionStatus::Connected(_)) {
                String::new()
            } else {
                t!("resources.disconnected_suffix").to_string()
            };
            connection_options.push(ComboOption::new(
                node.profile.id.clone(),
                format!("{}{}", node.profile.name, suffix),
            ));
        }
        if !self.dashboard_connection_draft.is_empty() && !has_draft_connection {
            connection_options.push(ComboOption::new(
                self.dashboard_connection_draft.clone(),
                t!("resources.connection_missing").to_string(),
            ));
        }
        let mut database_names: Vec<String> = Vec::new();
        if let Some(node) = self
            .connections
            .iter()
            .find(|node| node.profile.id == self.dashboard_connection_draft)
        {
            if let Some(database) = &node.profile.database
                && !database.is_empty()
            {
                database_names.push(database.clone());
            }
            if let Loadable::Loaded(databases) = &node.databases {
                for database in databases {
                    if !database_names.contains(&database.name) {
                        database_names.push(database.name.clone());
                    }
                }
            }
        }
        let draft_database = self.dashboard_database_draft.clone();
        let mut database_options = vec![ComboOption::new(
            "",
            t!("resources.default_database").to_string(),
        )];
        for name in &database_names {
            database_options.push(ComboOption::new(name.clone(), name.clone()));
        }
        if !draft_database.is_empty() && !database_names.contains(&draft_database) {
            database_options.push(ComboOption::new(
                draft_database.clone(),
                draft_database.clone(),
            ));
        }
        let selected_connection = self.dashboard_connection_draft.clone();
        let selected_database = self.dashboard_database_draft.clone();
        let has_connection = !selected_connection.is_empty();
        if let Some(combo) = self.dashboard_connection_combo.clone() {
            combo.update(cx, |combo, cx| {
                combo.set_options(connection_options, cx);
                combo.set_selected(selected_connection, cx);
            });
        }
        if let Some(combo) = self.dashboard_database_combo.clone() {
            combo.update(cx, |combo, cx| {
                combo.set_options(database_options, cx);
                combo.set_enabled(has_connection, cx);
                combo.set_selected(selected_database, cx);
            });
        }
    }

    /// Run the open dashboard's SQL against its bound connection in the background and store
    /// the rows for charting. A generation guard drops results from superseded runs/pages.
    pub(super) fn run_dashboard_query(&mut self, cx: &mut Context<'_, Self>) {
        let Some(id) = self.dashboard_open else {
            return;
        };
        let Some(dashboard) = self.find_dashboard(id) else {
            return;
        };
        if dashboard.sql.trim().is_empty() {
            self.dashboard_run = DashboardRunState::Idle;
            cx.notify();
            return;
        }
        let fail = |app: &mut Self, message: String, cx: &mut Context<'_, Self>| {
            app.dashboard_run = DashboardRunState::Failed(message);
            cx.notify();
        };
        if dashboard.connection_id.is_empty() {
            fail(self, t!("resources.no_connection_binding").to_string(), cx);
            return;
        }
        let Some(index) = self
            .connections
            .iter()
            .position(|node| node.profile.id == dashboard.connection_id)
        else {
            fail(self, t!("resources.connection_missing").to_string(), cx);
            return;
        };
        let Some(connection) = self.connection_arc(index) else {
            fail(self, t!("resources.connection_not_open").to_string(), cx);
            return;
        };
        let database = dashboard.database.clone();
        let sql = dashboard.sql.clone();
        let generation = self.dashboard_run_generation.wrapping_add(1);
        self.dashboard_run_generation = generation;
        self.dashboard_run = DashboardRunState::Loading;
        let runtime = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let started = std::time::Instant::now();
            let result = runtime
                .spawn(async move {
                    let database = database.trim();
                    connection
                        .execute_query((!database.is_empty()).then_some(database), &sql)
                        .await
                })
                .await;
            let elapsed = started.elapsed();
            let _ = this.update(cx, |app, cx| {
                if app.dashboard_open != Some(id) || app.dashboard_run_generation != generation {
                    return;
                }
                app.dashboard_run = match result {
                    Ok(Ok(result)) => DashboardRunState::Loaded(DashboardRunResult {
                        columns: result
                            .columns
                            .into_iter()
                            .map(|column| column.name)
                            .collect(),
                        rows: result.rows,
                        elapsed,
                        truncated: result.truncated,
                    }),
                    Ok(Err(error)) => DashboardRunState::Failed(error.to_string()),
                    Err(error) => DashboardRunState::Failed(Error::other(error).to_string()),
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

/// The forward-slash path of a created scripts entry, relative to the scripts root.
fn scripts_rel_path(path: &Path, view: &AppView) -> String {
    path.strip_prefix(view.config.scripts_dir())
        .map(|rest| rest.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default()
}

// ----- Rendering (called by SidebarHost and the main content dispatch) ------------------------

impl AppView {
    /// The bottom pane: a slim header (title + collapse toggle) above the three-root tree.
    pub(super) fn render_resources_pane(
        &self,
        weak: &WeakEntity<AppView>,
        _cx: &App,
    ) -> AnyElement {
        let theme = self.theme;
        let collapsed = self.resources.file.pane.collapsed;
        let mut pane = div()
            .flex()
            .flex_col()
            .size_full()
            .min_h(px(0.0))
            .bg(rgb(theme.sidebar_bg))
            .child(self.render_resources_header(weak));
        if !collapsed {
            let mut list = div().flex().flex_col().w_full();
            for kind in [
                ResourceRootKind::Bookmarks,
                ResourceRootKind::Dashboards,
                ResourceRootKind::Scripts,
            ] {
                let expanded = self.resources.roots_expanded[kind.expanded_slot()];
                list = list.child(self.render_resource_root_row(kind, weak));
                if expanded {
                    match kind {
                        ResourceRootKind::Scripts => {
                            list = list.child(self.render_script_tree(
                                &self.resources.scripts,
                                1,
                                weak,
                            ));
                        }
                        kind => {
                            let nodes = match kind {
                                ResourceRootKind::Bookmarks => &self.resources.file.bookmarks,
                                ResourceRootKind::Dashboards => &self.resources.file.dashboards,
                                ResourceRootKind::Scripts => unreachable!(),
                            };
                            list = list.child(self.render_json_tree(nodes, kind, 1, weak));
                        }
                    }
                }
            }
            pane = pane.child(
                div()
                    .id("resources-scroll")
                    .overflow_y_scroll()
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .child(list),
            );
        }
        pane.into_any_element()
    }

    /// The pane's title bar: a small 资源 caption and the collapse/expand toggle.
    pub(super) fn render_resources_header(&self, weak: &WeakEntity<AppView>) -> Div {
        let theme = self.theme;
        let collapsed = self.resources.file.pane.collapsed;
        let app = weak.clone();
        div()
            .flex()
            .flex_row()
            .items_center()
            .w_full()
            .h(px(26.0))
            .px_2()
            .gap_1()
            .border_b_1()
            .border_color(rgb(theme.border))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(11.0))
                    .text_color(rgb(theme.text_muted))
                    .child(SharedString::from(t!("resources.pane_title").to_string())),
            )
            .child(ui::icon_button(
                "resources-toggle",
                if collapsed {
                    "icons/chevron-right.svg"
                } else {
                    "icons/chevron-down.svg"
                },
                theme.text_muted,
                20.0,
                20.0,
                false,
                theme,
                move |_event, _window, cx| {
                    let _ = app.update(cx, |view, cx| view.toggle_resources_collapsed(cx));
                },
            ))
    }

    /// One fixed root row (书签 / 看板 / 脚本).
    fn render_resource_root_row(
        &self,
        kind: ResourceRootKind,
        weak: &WeakEntity<AppView>,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let id = format!("res-root-{}", kind.label_key());
        let selected = self.resources.selection.as_deref() == Some(id.as_str());
        let expanded = self.resources.roots_expanded[kind.expanded_slot()];
        let count = match kind {
            ResourceRootKind::Bookmarks => count_roots(&self.resources.file.bookmarks),
            ResourceRootKind::Dashboards => count_roots(&self.resources.file.dashboards),
            ResourceRootKind::Scripts => count_scripts(&self.resources.scripts),
        };
        let app = weak.clone();
        let click_kind = kind;
        let menu_app = weak.clone();
        div()
            .id(SharedString::from(id.clone()))
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .w_full()
            .h(px(RESOURCES_ROW_HEIGHT))
            .px_2()
            .rounded_sm()
            .cursor_pointer()
            .overflow_hidden()
            .when(selected, |style| {
                style
                    .bg(rgb(theme.tree_active_bg))
                    .text_color(rgb(theme.tree_active_text))
            })
            .when(!selected, |style| {
                style.hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
            })
            .on_click(move |_event, _window, cx| {
                let _ = app.update(cx, |view, cx| {
                    view.resources.selection = None;
                    view.toggle_resource_root(click_kind, cx);
                });
            })
            .on_mouse_down(
                MouseButton::Right,
                move |event: &MouseDownEvent, _window, cx| {
                    cx.stop_propagation();
                    let position = event.position;
                    let target = ContextTarget::ResourceRoot { root: kind };
                    let _ = menu_app.update(cx, |view, cx| {
                        view.context_menu = Some(ContextMenu { target, position });
                        cx.notify();
                    });
                },
            )
            .child(tree_chevron(expanded, theme.chevron))
            .child(tree_icon(kind.icon(), theme.text_muted))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(SharedString::from(t!(kind.label_key()).to_string())),
            )
            .when(count > 0, |row| {
                row.child(
                    div()
                        .flex_none()
                        .whitespace_nowrap()
                        .text_color(rgb(theme.text_muted))
                        .child(SharedString::from(format!(" ({count})"))),
                )
            })
    }

    /// The children of a JSON root (bookmarks / dashboards), folders first.
    fn render_json_tree(
        &self,
        nodes: &[ResourceNode],
        kind: ResourceRootKind,
        depth: usize,
        weak: &WeakEntity<AppView>,
    ) -> Div {
        let mut list = div().flex().flex_col().w_full();
        for node in nodes {
            match node {
                ResourceNode::Folder(folder) => {
                    list = list.child(self.render_json_folder_row(folder, kind, depth, weak));
                    if folder.expanded {
                        list = list.child(self.render_json_tree(
                            &folder.children,
                            kind,
                            depth + 1,
                            weak,
                        ));
                    }
                }
                ResourceNode::Bookmark(bookmark) => {
                    list = list.child(self.render_bookmark_row(bookmark, depth, weak));
                }
                ResourceNode::Dashboard(dashboard) => {
                    list = list.child(self.render_dashboard_row(dashboard, depth, weak));
                }
            }
        }
        list
    }

    /// One folder row of a JSON tree.
    fn render_json_folder_row(
        &self,
        folder: &ResourceFolder,
        _kind: ResourceRootKind,
        depth: usize,
        weak: &WeakEntity<AppView>,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let id = format!("res-folder-{}", folder.id);
        let selected = self.resources.selection.as_deref() == Some(id.as_str());
        let renaming = matches!(
            self.resources.rename.as_ref().map(|edit| &edit.target),
            Some(ResourceRenameTarget::Folder(target_id)) if *target_id == folder.id
        );
        let app = weak.clone();
        let click_id = folder.id;
        let menu_app = weak.clone();
        let menu_id = id.clone();
        let menu_target = ContextTarget::ResourceNode { id: folder.id };
        let click_menu_id = menu_id.clone();
        let indent = px(RESOURCES_INDENT * depth as f32 + 4.0);
        div()
            .id(SharedString::from(id.clone()))
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .w_full()
            .h(px(RESOURCES_ROW_HEIGHT))
            .pl(indent)
            .pr_2()
            .rounded_sm()
            .cursor_pointer()
            .overflow_hidden()
            .when(selected, |style| {
                style
                    .bg(rgb(theme.tree_active_bg))
                    .text_color(rgb(theme.tree_active_text))
            })
            .when(!selected, |style| {
                style.hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
            })
            .on_click(move |_event, _window, cx| {
                let _ = app.update(cx, |view, cx| {
                    view.resources.selection = Some(click_menu_id.clone());
                    view.toggle_resource_folder(click_id, cx);
                });
            })
            .on_mouse_down(
                MouseButton::Right,
                move |event: &MouseDownEvent, _window, cx| {
                    cx.stop_propagation();
                    let position = event.position;
                    let target = menu_target.clone();
                    let row = menu_id.clone();
                    let _ = menu_app.update(cx, |view, cx| {
                        view.resources.selection = Some(row);
                        view.context_menu = Some(ContextMenu { target, position });
                        cx.notify();
                    });
                },
            )
            .child(tree_chevron(folder.expanded, theme.chevron))
            .child(tree_icon("icons/folder.svg", theme.text_muted))
            .child(match renaming {
                true => div()
                    .flex_1()
                    .min_w(px(0.0))
                    .h(px(RESOURCES_ROW_HEIGHT))
                    .child(ui::rename_field(
                        theme,
                        self.resources
                            .rename
                            .as_ref()
                            .map(|edit| edit.input.clone())
                            .unwrap_or_else(|| unreachable!()),
                    ))
                    .into_any_element(),
                false => div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(SharedString::from(folder.name.clone()))
                    .into_any_element(),
            })
    }

    /// One bookmark row. Dangling bookmarks (their connection is gone) render muted.
    fn render_bookmark_row(
        &self,
        bookmark: &ResourceBookmark,
        depth: usize,
        weak: &WeakEntity<AppView>,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let dangling = self
            .connections
            .iter()
            .all(|node| node.profile.id != bookmark.connection_id);
        let id = format!("res-bookmark-{}", bookmark.id);
        let selected = self.resources.selection.as_deref() == Some(id.as_str());
        let renaming = matches!(
            self.resources.rename.as_ref().map(|edit| &edit.target),
            Some(ResourceRenameTarget::Bookmark(target_id)) if *target_id == bookmark.id
        );
        let app = weak.clone();
        let open_id = bookmark.id;
        let menu_app = weak.clone();
        let menu_id = id.clone();
        let menu_target = ContextTarget::ResourceNode { id: bookmark.id };
        let click_menu_id = menu_id.clone();
        let indent = px(RESOURCES_INDENT * depth as f32 + 4.0 + 14.0);
        let icon = if bookmark.is_view {
            "icons/views.svg"
        } else {
            "icons/table.svg"
        };
        div()
            .id(SharedString::from(id.clone()))
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .w_full()
            .h(px(RESOURCES_ROW_HEIGHT))
            .pl(indent)
            .pr_2()
            .rounded_sm()
            .cursor_pointer()
            .overflow_hidden()
            .when(selected, |style| {
                style
                    .bg(rgb(theme.tree_active_bg))
                    .text_color(rgb(theme.tree_active_text))
            })
            .when(!selected, |style| {
                style.hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
            })
            .on_click(move |event, _window, cx| {
                let click_count = event.click_count();
                let modifiers = event.modifiers();
                let _ = app.update(cx, |view, cx| {
                    view.resources.selection = Some(click_menu_id.clone());
                    if dangling {
                        cx.notify();
                        return;
                    }
                    if view.click_opens(click_count, modifiers)
                        && let Some(bookmark) = view.find_bookmark(open_id)
                    {
                        view.open_resource_bookmark(bookmark, cx);
                    }
                    cx.notify();
                });
            })
            .on_mouse_down(
                MouseButton::Right,
                move |event: &MouseDownEvent, _window, cx| {
                    cx.stop_propagation();
                    let position = event.position;
                    let target = menu_target.clone();
                    let row = menu_id.clone();
                    let _ = menu_app.update(cx, |view, cx| {
                        view.resources.selection = Some(row);
                        view.context_menu = Some(ContextMenu { target, position });
                        cx.notify();
                    });
                },
            )
            .child(super::chevron_spacer())
            .child(tree_icon(icon, theme.text_muted))
            .child(match renaming {
                true => div()
                    .flex_1()
                    .min_w(px(0.0))
                    .h(px(RESOURCES_ROW_HEIGHT))
                    .child(ui::rename_field(
                        theme,
                        self.resources
                            .rename
                            .as_ref()
                            .map(|edit| edit.input.clone())
                            .unwrap_or_else(|| unreachable!()),
                    ))
                    .into_any_element(),
                false => div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .when(dangling, |style| style.text_color(rgb(theme.text_muted)))
                    .child(SharedString::from(bookmark.name.clone()))
                    .into_any_element(),
            })
    }

    /// One dashboard row.
    fn render_dashboard_row(
        &self,
        dashboard: &ResourceDashboard,
        depth: usize,
        weak: &WeakEntity<AppView>,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let id = format!("res-dashboard-{}", dashboard.id);
        let selected = self.resources.selection.as_deref() == Some(id.as_str());
        let renaming = matches!(
            self.resources.rename.as_ref().map(|edit| &edit.target),
            Some(ResourceRenameTarget::Dashboard(target_id)) if *target_id == dashboard.id
        );
        let app = weak.clone();
        let open_id = dashboard.id;
        let menu_app = weak.clone();
        let menu_id = id.clone();
        let menu_target = ContextTarget::ResourceNode { id: dashboard.id };
        let click_menu_id = menu_id.clone();
        let indent = px(RESOURCES_INDENT * depth as f32 + 4.0 + 14.0);
        div()
            .id(SharedString::from(id.clone()))
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .w_full()
            .h(px(RESOURCES_ROW_HEIGHT))
            .pl(indent)
            .pr_2()
            .rounded_sm()
            .cursor_pointer()
            .overflow_hidden()
            .when(selected, |style| {
                style
                    .bg(rgb(theme.tree_active_bg))
                    .text_color(rgb(theme.tree_active_text))
            })
            .when(!selected, |style| {
                style.hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
            })
            .on_click(move |event, _window, cx| {
                let click_count = event.click_count();
                let modifiers = event.modifiers();
                let _ = app.update(cx, |view, cx| {
                    view.resources.selection = Some(click_menu_id.clone());
                    if view.click_opens(click_count, modifiers) {
                        view.open_resource_dashboard(open_id, cx);
                    }
                    cx.notify();
                });
            })
            .on_mouse_down(
                MouseButton::Right,
                move |event: &MouseDownEvent, _window, cx| {
                    cx.stop_propagation();
                    let position = event.position;
                    let target = menu_target.clone();
                    let row = menu_id.clone();
                    let _ = menu_app.update(cx, |view, cx| {
                        view.resources.selection = Some(row);
                        view.context_menu = Some(ContextMenu { target, position });
                        cx.notify();
                    });
                },
            )
            .child(super::chevron_spacer())
            .child(tree_icon("icons/dashboard.svg", theme.text_muted))
            .child(match renaming {
                true => div()
                    .flex_1()
                    .min_w(px(0.0))
                    .h(px(RESOURCES_ROW_HEIGHT))
                    .child(ui::rename_field(
                        theme,
                        self.resources
                            .rename
                            .as_ref()
                            .map(|edit| edit.input.clone())
                            .unwrap_or_else(|| unreachable!()),
                    ))
                    .into_any_element(),
                false => div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(SharedString::from(dashboard.name.clone()))
                    .into_any_element(),
            })
    }

    /// The scripts tree's rows (disk folders and `.sql` files), folders first.
    fn render_script_tree(
        &self,
        entries: &[ScriptEntry],
        depth: usize,
        weak: &WeakEntity<AppView>,
    ) -> Div {
        let mut list = div().flex().flex_col().w_full();
        for entry in entries {
            // Only entries whose parent folder is expanded are scanned in; the root list is
            // complete but its subfolders are rendered only when expanded.
            let parent = entry
                .rel_path
                .rsplit_once('/')
                .map(|(rest, _)| rest)
                .unwrap_or("");
            if depth > 1 && !self.resources.scripts_expanded(parent) {
                continue;
            }
            if entry.is_dir {
                list = list.child(self.render_script_dir_row(entry, depth, weak));
                let expanded = self.resources.scripts_expanded(&entry.rel_path);
                if expanded {
                    list = list.child(self.render_script_tree(&entry.children, depth + 1, weak));
                }
            } else {
                list = list.child(self.render_script_file_row(entry, depth, weak));
            }
        }
        list
    }

    /// One scripts-tree folder row.
    fn render_script_dir_row(
        &self,
        entry: &ScriptEntry,
        depth: usize,
        weak: &WeakEntity<AppView>,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let id = format!("res-sdir-{}", entry.rel_path);
        let selected = self.resources.selection.as_deref() == Some(id.as_str());
        let renaming = matches!(
            self.resources.rename.as_ref().map(|edit| &edit.target),
            Some(ResourceRenameTarget::Script(path)) if *path == entry.rel_path
        );
        let expanded = self.resources.scripts_expanded(&entry.rel_path);
        let app = weak.clone();
        let toggle_path = entry.rel_path.clone();
        let menu_app = weak.clone();
        let menu_id = id.clone();
        let click_menu_id = menu_id.clone();
        let menu_target = ContextTarget::ResourceScript {
            path: entry.rel_path.clone(),
        };
        let indent = px(RESOURCES_INDENT * depth as f32 + 4.0);
        div()
            .id(SharedString::from(id.clone()))
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .w_full()
            .h(px(RESOURCES_ROW_HEIGHT))
            .pl(indent)
            .pr_2()
            .rounded_sm()
            .cursor_pointer()
            .overflow_hidden()
            .when(selected, |style| {
                style
                    .bg(rgb(theme.tree_active_bg))
                    .text_color(rgb(theme.tree_active_text))
            })
            .when(!selected, |style| {
                style.hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
            })
            .on_click(move |_event, _window, cx| {
                let _ = app.update(cx, |view, cx| {
                    view.resources.selection = Some(click_menu_id.clone());
                    view.toggle_script_expanded(&toggle_path.clone(), cx);
                });
            })
            .on_mouse_down(
                MouseButton::Right,
                move |event: &MouseDownEvent, _window, cx| {
                    cx.stop_propagation();
                    let position = event.position;
                    let target = menu_target.clone();
                    let row = menu_id.clone();
                    let _ = menu_app.update(cx, |view, cx| {
                        view.resources.selection = Some(row);
                        view.context_menu = Some(ContextMenu { target, position });
                        cx.notify();
                    });
                },
            )
            .child(tree_chevron(expanded, theme.chevron))
            .child(tree_icon("icons/folder.svg", theme.text_muted))
            .child(match renaming {
                true => div()
                    .flex_1()
                    .min_w(px(0.0))
                    .h(px(RESOURCES_ROW_HEIGHT))
                    .child(ui::rename_field(
                        theme,
                        self.resources
                            .rename
                            .as_ref()
                            .map(|edit| edit.input.clone())
                            .unwrap_or_else(|| unreachable!()),
                    ))
                    .into_any_element(),
                false => div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(SharedString::from(entry.name.clone()))
                    .into_any_element(),
            })
    }

    /// One `.sql` file row.
    fn render_script_file_row(
        &self,
        entry: &ScriptEntry,
        depth: usize,
        weak: &WeakEntity<AppView>,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let id = format!("res-script-{}", entry.rel_path);
        let selected = self.resources.selection.as_deref() == Some(id.as_str());
        let renaming = matches!(
            self.resources.rename.as_ref().map(|edit| &edit.target),
            Some(ResourceRenameTarget::Script(path)) if *path == entry.rel_path
        );
        let app = weak.clone();
        let open_path = entry.rel_path.clone();
        let menu_app = weak.clone();
        let menu_id = id.clone();
        let click_menu_id = menu_id.clone();
        let menu_target = ContextTarget::ResourceScript {
            path: entry.rel_path.clone(),
        };
        let indent = px(RESOURCES_INDENT * depth as f32 + 4.0 + 14.0);
        div()
            .id(SharedString::from(id.clone()))
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .w_full()
            .h(px(RESOURCES_ROW_HEIGHT))
            .pl(indent)
            .pr_2()
            .rounded_sm()
            .cursor_pointer()
            .overflow_hidden()
            .when(selected, |style| {
                style
                    .bg(rgb(theme.tree_active_bg))
                    .text_color(rgb(theme.tree_active_text))
            })
            .when(!selected, |style| {
                style.hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
            })
            .on_click(move |event, _window, cx| {
                let click_count = event.click_count();
                let modifiers = event.modifiers();
                let _ = app.update(cx, |view, cx| {
                    view.resources.selection = Some(click_menu_id.clone());
                    if view.click_opens(click_count, modifiers) {
                        view.open_script_file(open_path.clone(), cx);
                    }
                    cx.notify();
                });
            })
            .on_mouse_down(
                MouseButton::Right,
                move |event: &MouseDownEvent, _window, cx| {
                    cx.stop_propagation();
                    let position = event.position;
                    let target = menu_target.clone();
                    let row = menu_id.clone();
                    let _ = menu_app.update(cx, |view, cx| {
                        view.resources.selection = Some(row);
                        view.context_menu = Some(ContextMenu { target, position });
                        cx.notify();
                    });
                },
            )
            .child(super::chevron_spacer())
            .child(tree_icon("icons/queries.svg", theme.text_muted))
            .child(match renaming {
                true => div()
                    .flex_1()
                    .min_w(px(0.0))
                    .h(px(RESOURCES_ROW_HEIGHT))
                    .child(ui::rename_field(
                        theme,
                        self.resources
                            .rename
                            .as_ref()
                            .map(|edit| edit.input.clone())
                            .unwrap_or_else(|| unreachable!()),
                    ))
                    .into_any_element(),
                false => div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(SharedString::from(entry.name.clone()))
                    .into_any_element(),
            })
    }

    /// The 移动到… submenu: every folder plus the roots, skipping the source's own subtree.
    pub(super) fn resource_move_menu_item(
        &self,
        source: &ResourceMoveSource,
        window: &mut gpui::Window,
        cx: &mut Context<'_, Self>,
    ) -> gpui_kit::component::menu::PopupMenuItem {
        use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};

        let mut items: Vec<(String, bool, ResourceMoveDestination)> = Vec::new();
        match source {
            ResourceMoveSource::Node(id) => {
                let own_root = self.node_root(*id);
                // A bookmark and a dashboard live in separate trees; moving across trees would
                // strand the node where Open/Rename cannot find it.
                if own_root == Some(ResourceRootKind::Bookmarks) {
                    items.push((
                        t!("resources.root_bookmarks").to_string(),
                        true,
                        ResourceMoveDestination::Json(ResourceRootKind::Bookmarks, None),
                    ));
                }
                if own_root == Some(ResourceRootKind::Dashboards) {
                    items.push((
                        t!("resources.root_dashboards").to_string(),
                        true,
                        ResourceMoveDestination::Json(ResourceRootKind::Dashboards, None),
                    ));
                }
                let mut folders = Vec::new();
                collect_folders(
                    &self.resources.file.bookmarks,
                    ResourceRootKind::Bookmarks,
                    0,
                    &mut folders,
                );
                collect_folders(
                    &self.resources.file.dashboards,
                    ResourceRootKind::Dashboards,
                    0,
                    &mut folders,
                );
                for (kind, folder_id, name, depth) in folders {
                    // Skip the node itself and its own subtree.
                    if *id == folder_id {
                        continue;
                    }
                    if let Some(folder) = self.find_folder(*id)
                        && subtree_holds_folder(
                            std::slice::from_ref(&ResourceNode::Folder(folder.clone())),
                            *id,
                            folder_id,
                        )
                    {
                        continue;
                    }
                    // A dashboard must not move into the bookmarks tree and vice versa —
                    // only folders of the same tree are offered (plus the roots above).
                    if own_root != Some(kind) {
                        continue;
                    }
                    items.push((
                        format!("{}{}", "  ".repeat(depth), name),
                        false,
                        ResourceMoveDestination::Json(kind, Some(folder_id)),
                    ));
                }
            }
            ResourceMoveSource::Script(rel_path) => {
                items.push((
                    t!("resources.root_scripts").to_string(),
                    true,
                    ResourceMoveDestination::Script(String::new()),
                ));
                let mut dirs = Vec::new();
                collect_script_dirs(&self.resources.scripts, 0, &mut dirs);
                for (dir, depth) in dirs {
                    if dir == *rel_path || dir.starts_with(&format!("{rel_path}/")) {
                        continue;
                    }
                    items.push((
                        format!(
                            "{}{}",
                            "  ".repeat(depth),
                            dir.rsplit('/').next().unwrap_or(&dir)
                        ),
                        false,
                        ResourceMoveDestination::Script(dir),
                    ));
                }
            }
        }

        let weak = cx.weak_entity();
        let source = source.clone();
        let menu = PopupMenu::build(window, cx, move |menu, _, _| {
            let mut built = menu.min_w(px(180.0));
            for (label, _is_root, destination) in items {
                let weak = weak.clone();
                let source = source.clone();
                built = built.item(PopupMenuItem::new(label).on_click(
                    move |_event, _window, cx| {
                        let _ = weak.update(cx, |view, cx| match (&source, &destination) {
                            (
                                ResourceMoveSource::Node(id),
                                ResourceMoveDestination::Json(kind, folder),
                            ) => {
                                view.move_resource_node(*id, *kind, *folder, cx);
                            }
                            (
                                ResourceMoveSource::Script(path),
                                ResourceMoveDestination::Script(dir),
                            ) => {
                                view.move_resource_script(path, dir, cx);
                            }
                            _ => {}
                        });
                    },
                ));
            }
            built
        });
        PopupMenuItem::submenu(t!("resources.move_to").to_string(), menu)
    }

    /// The dashboard detail page: runs the saved SQL against its connection and draws the chart;
    /// an edit form sits behind 编辑.
    pub(super) fn render_dashboard_detail(
        &mut self,
        _window: &gpui::Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let Some(id) = self.dashboard_open else {
            return div().into_any_element();
        };
        let Some(dashboard) = self.find_dashboard(id) else {
            return div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .text_color(rgb(theme.text_muted))
                .child(SharedString::from(
                    t!("resources.dashboard_missing").to_string(),
                ))
                .into_any_element();
        };

        if self.dashboard_editing {
            self.ensure_dashboard_edit_combos(cx);
            self.sync_dashboard_edit_combos(cx);
        }
        let weak = cx.weak_entity();
        if self.dashboard_editing {
            // Edit form: name, connection/database, SQL editor, chart-type toggles, save/cancel.
            let chart = dashboard.chart_type.clone();
            let name_input = self.dashboard_name_input.clone();
            let sql_editor = self.dashboard_sql_editor.clone();
            let connection_combo = self.dashboard_connection_combo.clone();
            let database_combo = self.dashboard_database_combo.clone();
            let mut chart_row = div().flex().flex_row().items_center().gap_1();
            for (kind_label, key) in [
                ("resources.chart_bar", "bar"),
                ("resources.chart_line", "line"),
                ("resources.chart_pie", "pie"),
            ] {
                let kind = key;
                chart_row = chart_row.child(ui::button(
                    SharedString::from(format!("dashboard-chart-{key}")),
                    t!(kind_label).to_string(),
                    if chart == key {
                        ButtonKind::Default
                    } else {
                        ButtonKind::Normal
                    },
                    theme,
                    {
                        let weak = weak.clone();
                        move |_event, _window, cx| {
                            let _ =
                                weak.update(cx, |view, cx| view.set_dashboard_chart_type(kind, cx));
                        }
                    },
                ));
            }
            let app_save = weak.clone();
            let app_cancel = weak.clone();
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .overflow_hidden()
                .bg(rgb(theme.editor_bg))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .border_b_1()
                        .border_color(rgb(theme.border))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .text_size(px(14.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .child(SharedString::from(t!("resources.edit_title").to_string())),
                        )
                        .child(ui::button(
                            "dashboard-save",
                            t!("resources.save").to_string(),
                            ButtonKind::Default,
                            theme,
                            move |_event, _window, cx| {
                                let _ =
                                    app_save.update(cx, |view, cx| view.save_dashboard_edits(cx));
                            },
                        ))
                        .child(ui::button(
                            "dashboard-cancel",
                            t!("resources.cancel").to_string(),
                            ButtonKind::Normal,
                            theme,
                            move |_event, _window, cx| {
                                let _ = app_cancel
                                    .update(cx, |view, cx| view.cancel_dashboard_edit(cx));
                            },
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h(px(0.0))
                        .overflow_hidden()
                        .p_3()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(rgb(theme.text_muted))
                                .child(SharedString::from(t!("resources.name_label").to_string())),
                        )
                        .child(div().w_full().h(px(28.0)).children(name_input))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_end()
                                .gap_3()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(
                                            div()
                                                .text_size(px(12.0))
                                                .text_color(rgb(theme.text_muted))
                                                .child(SharedString::from(
                                                    t!("resources.connection_label").to_string(),
                                                )),
                                        )
                                        .child(div().h(px(28.0)).children(connection_combo)),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(
                                            div()
                                                .text_size(px(12.0))
                                                .text_color(rgb(theme.text_muted))
                                                .child(SharedString::from(
                                                    t!("resources.database_label").to_string(),
                                                )),
                                        )
                                        .child(div().h(px(28.0)).children(database_combo)),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(rgb(theme.text_muted))
                                .child(SharedString::from(t!("resources.sql_label").to_string())),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_h(px(120.0))
                                .w_full()
                                .border_1()
                                .rounded(px(4.0))
                                .border_color(rgb(theme.border))
                                .overflow_hidden()
                                .children(sql_editor),
                        )
                        .child(chart_row),
                )
                .into_any_element();
        }

        // Read-only page: connection binding, the rendered chart, then the saved SQL.
        let connection_node = self
            .connections
            .iter()
            .find(|node| node.profile.id == dashboard.connection_id);
        let connection_name = connection_node.map(|node| node.profile.name.clone());
        let connected = connection_node
            .is_some_and(|node| matches!(node.status, ConnectionStatus::Connected(_)));
        let mut binding_label = String::new();
        if let Some(name) = &connection_name {
            binding_label.push_str(name);
            if !dashboard.database.is_empty() {
                binding_label.push_str(" · ");
                binding_label.push_str(&dashboard.database);
            }
        }

        let chart_body: AnyElement = if dashboard.connection_id.is_empty() {
            dashboard_hint(t!("resources.no_connection_binding").to_string(), theme)
        } else if connection_name.is_none() {
            dashboard_hint(t!("resources.connection_missing").to_string(), theme)
        } else if !connected {
            dashboard_hint(
                t!(
                    "resources.connect_hint",
                    name = connection_name.clone().unwrap_or_default()
                )
                .to_string(),
                theme,
            )
        } else {
            match &self.dashboard_run {
                DashboardRunState::Idle if dashboard.sql.trim().is_empty() => {
                    dashboard_hint(t!("resources.sql_empty").to_string(), theme)
                }
                DashboardRunState::Idle => {
                    dashboard_hint(t!("resources.run_hint").to_string(), theme)
                }
                DashboardRunState::Loading => {
                    dashboard_hint(t!("resources.running").to_string(), theme)
                }
                DashboardRunState::Failed(error) => div()
                    .flex()
                    .items_center()
                    .w_full()
                    .min_h(px(120.0))
                    .p_3()
                    .text_size(px(12.0))
                    .text_color(rgb(theme.danger))
                    .child(SharedString::from(error.clone()))
                    .into_any_element(),
                DashboardRunState::Loaded(result) => {
                    let data = charts::ChartData::from_rows(&result.columns, &result.rows, None);
                    let kind = charts::ChartKind::from_setting(&dashboard.chart_type);
                    let mut meta = format!(
                        "{} · {}",
                        t!("resources.row_count", count = result.rows.len()),
                        t!(
                            "resources.elapsed",
                            elapsed = query_editor::format_elapsed(result.elapsed)
                        )
                    );
                    if result.truncated {
                        meta.push_str(" · ");
                        meta.push_str(&t!("resources.truncated").to_string());
                    }
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .w_full()
                        .child(charts::render_chart(
                            "dashboard-chart",
                            &data,
                            kind,
                            charts::ChartNumberFormat::Decimal,
                            260.0,
                            theme,
                        ))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(rgb(theme.text_muted))
                                .child(SharedString::from(meta)),
                        )
                        .into_any_element()
                }
            }
        };

        let app_refresh = weak.clone();
        let app_edit = weak.clone();
        let delete_target = ResourceDeleteTarget::Dashboard(dashboard.id);
        let app_delete = weak.clone();
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .overflow_hidden()
            .bg(rgb(theme.editor_bg))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(rgb(theme.border))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(14.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(SharedString::from(dashboard.name.clone())),
                    )
                    .when(!binding_label.is_empty(), |row| {
                        row.child(
                            div()
                                .flex_none()
                                .px_1()
                                .py_0p5()
                                .rounded(px(3.0))
                                .text_size(px(11.0))
                                .text_color(rgb(theme.text_muted))
                                .child(SharedString::from(binding_label)),
                        )
                    })
                    .child(
                        div()
                            .flex_none()
                            .px_1()
                            .py_0p5()
                            .rounded(px(3.0))
                            .text_size(px(11.0))
                            .text_color(rgb(theme.text_muted))
                            .border_1()
                            .border_color(rgb(theme.border))
                            .child(SharedString::from(t!(chart_label(&dashboard)).to_string())),
                    )
                    .child(ui::button(
                        "dashboard-refresh",
                        t!("resources.refresh").to_string(),
                        ButtonKind::Normal,
                        theme,
                        move |_event, _window, cx| {
                            let _ = app_refresh.update(cx, |view, cx| view.run_dashboard_query(cx));
                        },
                    ))
                    .child(ui::button(
                        "dashboard-edit",
                        t!("resources.edit").to_string(),
                        ButtonKind::Normal,
                        theme,
                        move |_event, _window, cx| {
                            let _ = app_edit.update(cx, |view, cx| view.begin_dashboard_edit(cx));
                        },
                    ))
                    .child(ui::button(
                        "dashboard-delete",
                        t!("resources.delete").to_string(),
                        ButtonKind::Danger,
                        theme,
                        move |_event, _window, cx| {
                            let _ = app_delete.update(cx, |view, cx| {
                                view.request_resource_delete(delete_target.clone(), cx);
                            });
                        },
                    )),
            )
            .child(
                div()
                    .id("dashboard-detail-scroll")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .p_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .w_full()
                                    .min_h(px(280.0))
                                    .border_1()
                                    .rounded(px(4.0))
                                    .border_color(rgb(theme.border))
                                    .bg(rgb(theme.dialog_face))
                                    .p_3()
                                    .child(chart_body),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(rgb(theme.text_muted))
                                    .child(SharedString::from(
                                        t!("resources.sql_label").to_string(),
                                    )),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .border_1()
                                    .rounded(px(4.0))
                                    .border_color(rgb(theme.border))
                                    .p_2()
                                    .text_size(px(12.0))
                                    .children(if dashboard.sql.is_empty() {
                                        vec![div().text_color(rgb(theme.text_muted)).child(
                                            SharedString::from(
                                                t!("resources.sql_empty").to_string(),
                                            ),
                                        )]
                                    } else {
                                        dashboard
                                            .sql
                                            .lines()
                                            .map(|line| div().child(line.to_string()))
                                            .collect::<Vec<_>>()
                                    }),
                            ),
                    ),
            )
            .into_any_element()
    }
}

/// A muted one-line hint inside a dashboard card.
fn dashboard_hint(text: String, theme: Theme) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_center()
        .w_full()
        .min_h(px(120.0))
        .text_size(px(12.0))
        .text_color(rgb(theme.text_muted))
        .child(SharedString::from(text))
        .into_any_element()
}

/// Where a 移动到… destination points.
#[derive(Clone)]
enum ResourceMoveDestination {
    Json(ResourceRootKind, Option<u64>),
    Script(String),
}

/// Count the nodes directly under a JSON root.
fn count_roots(nodes: &[ResourceNode]) -> usize {
    nodes.len()
}

/// Count every `.sql` file in the scripts tree.
fn count_scripts(entries: &[ScriptEntry]) -> usize {
    entries
        .iter()
        .map(|entry| {
            if entry.is_dir {
                count_scripts(&entry.children)
            } else {
                1
            }
        })
        .sum()
}

/// Collect `(kind, id, name, depth)` for every folder of a JSON tree.
fn collect_folders(
    nodes: &[ResourceNode],
    kind: ResourceRootKind,
    depth: usize,
    out: &mut Vec<(ResourceRootKind, u64, String, usize)>,
) {
    for node in nodes {
        if let ResourceNode::Folder(folder) = node {
            out.push((kind, folder.id, folder.name.clone(), depth));
            collect_folders(&folder.children, kind, depth + 1, out);
        }
    }
}

/// Collect `(rel_path, depth)` for every directory of the scripts tree.
fn collect_script_dirs(entries: &[ScriptEntry], depth: usize, out: &mut Vec<(String, usize)>) {
    for entry in entries {
        if entry.is_dir {
            out.push((entry.rel_path.clone(), depth));
            collect_script_dirs(&entry.children, depth + 1, out);
        }
    }
}

/// The localized chart-type label shown on the detail page.
fn chart_label(dashboard: &ResourceDashboard) -> &'static str {
    match dashboard.chart_type.as_str() {
        "line" => "resources.chart_line",
        "pie" => "resources.chart_pie",
        _ => "resources.chart_bar",
    }
}
