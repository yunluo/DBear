//! The app's keymap: every rebindable command, its key context and its built-in keystrokes.
//!
//! The Options window's 快捷键 page lists [`COMMANDS`], and the user's overrides (command id ->
//! keystrokes, stored in `settings.json`) replace a command's defaults. [`bind_keymap`] installs the
//! result. gpui's keymap has no removal API, so a re-bind first shadows every keystroke the previous
//! call bound with a `NoAction` in the same context; a later binding outranks an earlier one for
//! the same keystroke, so only the app's stale bindings stop firing and the kit's own keep working.
//!
//! Mechanics that must not move (Tab / Up / Down inside a cell editor, Tab accepting a completion)
//! are bound in `AppView::new` and are not commands.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui::{
    Action, App, KeyBinding, KeyBindingContextPredicate, Keystroke, NoAction, OperatingSystem,
    Window,
};
use gpui_kit::component::input::ShowCompletions;

use super::{
    AssistTemplates, BACKUP_LIST_CONTEXT, BackupFocusSearch, CloseActiveTab, CloseAllTabs,
    CloseOtherTabs, CloseResultTab, CopyBackupFile, CopyQueryFile, DESIGNER_CONTEXT, DesignerCopy,
    DesignerDeleteRows, DesignerDetails, DesignerFind, DesignerInsertRow, DesignerMoveDown,
    DesignerMoveUp, DesignerPaste, DesignerSelectAll, DuplicateLines, ExplainQuery, FormatQuery,
    GRID_CONTEXT, GotoMatchingBracket, GridCalcPanel, GridColumnMenu, GridCopyFromAbove,
    GridCopyFromBelow, GridCopySpecial, GridCopySpecialLast, GridCut, GridDeleteRow,
    GridDuplicateRow, GridDuplicateRowBefore, GridEditValue, GridFetchAll, GridFetchPage,
    GridFilterByValue, GridFind, GridFirstCell, GridGroupingPanel, GridInsertRow,
    GridInsertRowBefore, GridLastCell, GridNavigateLink, GridNextCell, GridPageDown, GridPageUp,
    GridPasteSpecial, GridPrevCell, GridRecordView, GridRefresh, GridRejectChanges, GridRowEnd,
    GridRowFirst, GridRowLast, GridRowNext, GridRowPrevious, GridRowStart, GridSelectPageDown,
    GridSelectPageUp, GridSetDefault, GridValuePanel, MaximizeResultPanel, MoveLinesDown,
    MoveLinesUp, NewQueryTab, NextTab, OBJECT_LIST_CONTEXT, ObjectDown, ObjectEnd,
    ObjectFocusSearch, ObjectHome, ObjectLeft, ObjectOpen, ObjectPageDown, ObjectPageUp,
    ObjectRename, ObjectRight, ObjectSelectAll, ObjectUp, OpenCommandPalette, OpenDatabaseMenu,
    OpenEditMenu, OpenFileMenu, OpenHelpMenu, OpenMetadataSearch, OpenNavigateMenu, OpenSearchMenu,
    OpenSqlEditorMenu, OpenWindowMenu, PAGE_CONTEXT, PasteBackupFile, PasteQueryFile, PrevTab,
    QUERY_EDITOR_CONTEXT, QUERY_LIST_CONTEXT, QueryFocusSearch, QueryNext, QueryPrev,
    ROW_FORM_CONTEXT, RefreshPage, RenameBackupFile, RenameQueryFile, RunCount, RunExpression,
    RunInNewTab, RunQuery, RunScript, RunScriptFromPosition, RunScriptNewTab, RunSelectedQuery,
    SaveDesign, SaveProps, SaveQuery, SaveRowForm, SelectAllBackups, SelectAllOccurrences,
    SelectAllQueries, SelectToMatchingBracket, ShowExecutionLog, ShowOutline, ShowOutput,
    ShowVariables, SwapLineUp, TREE_CONTEXT, ToggleBlockComment, ToggleComment, ToggleResultPanel,
    ToggleWordWrap, TreeCollapse, TreeDown, TreeEnd, TreeExpand, TreeFocusSearch, TreeHome,
    TreeOpen, TreePageDown, TreePageUp, TreeRename, TreeSelectAll, TreeUp, USER_LIST_CONTEXT,
    UndoDesign, UserFocusSearch, WORKSPACE_CONTEXT,
};

/// Where a command lives, for grouping the 快捷键 page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CommandGroup {
    General,
    ConnectionTree,
    ObjectList,
    TableGrid,
    QueryEditor,
    Designer,
    Lists,
}

impl CommandGroup {
    pub(super) const ALL: [CommandGroup; 7] = [
        CommandGroup::General,
        CommandGroup::ConnectionTree,
        CommandGroup::ObjectList,
        CommandGroup::TableGrid,
        CommandGroup::QueryEditor,
        CommandGroup::Designer,
        CommandGroup::Lists,
    ];

    /// The i18n key of the group's heading.
    pub(super) fn label_key(self) -> &'static str {
        match self {
            CommandGroup::General => "keymap.group.general",
            CommandGroup::TableGrid => "keymap.group.grid",
            CommandGroup::ConnectionTree => "keymap.group.tree",
            CommandGroup::ObjectList => "keymap.group.objects",
            CommandGroup::QueryEditor => "keymap.group.query_editor",
            CommandGroup::Designer => "keymap.group.designer",
            CommandGroup::Lists => "keymap.group.lists",
        }
    }
}

/// One rebindable command.
pub(super) struct Command {
    /// The stable id stored in `settings.json` (`"query.run"`).
    pub id: &'static str,
    /// The i18n key of its label on the 快捷键 page.
    pub label_key: &'static str,
    pub group: CommandGroup,
    /// The gpui key context the binding is registered in.
    pub context: &'static str,
    /// Built-in keystrokes (gpui syntax; `secondary` is Ctrl off macOS and ⌘ on it).
    pub defaults: &'static [&'static str],
    /// Built-in keystrokes on macOS, where they differ from `defaults`.
    pub mac_defaults: Option<&'static [&'static str]>,
    /// Builds `keystroke`'s binding in `context`; `None` when it does not parse.
    pub bind: fn(&str, Option<&'static str>, &App) -> Option<KeyBinding>,
    /// Dispatches a fresh instance of the command's action into the focused window — the
    /// command palette's run path (the menu handlers call their closures directly instead).
    pub run: fn(&mut Window, &mut App),
}

impl Command {
    /// This platform's built-in keystrokes.
    pub(super) fn default_keys(&self) -> &'static [&'static str] {
        match self.mac_defaults {
            Some(keys) if cfg!(target_os = "macos") => keys,
            _ => self.defaults,
        }
    }
}

/// Build a binding from a runtime keystroke. `settings.json` can rebind anything, so a command's
/// keystrokes are never `'static`; `KeyBinding::new` (static, `DummyKeyboardMapper`) therefore
/// cannot be used. `KeyBinding::load` parses against the host OS (so `secondary-r` is ⌘R on macOS
/// and Ctrl+R elsewhere) and resolves the context with the app's own keyboard mapper.
fn load_binding(
    keystroke: &str,
    action: impl Action,
    context: Option<&'static str>,
    cx: &App,
) -> Option<KeyBinding> {
    let context = context.map(|context| {
        KeyBindingContextPredicate::parse(context)
            .map(Rc::new)
            .expect("the app's key contexts are valid predicates")
    });
    KeyBinding::load(keystroke, Box::new(action), context, false, None, cx).ok()
}

macro_rules! bind {
    ($action:expr) => {
        |keystroke, context, cx| load_binding(keystroke, $action, context, cx)
    };
}

/// A navigation command of `group` (key `context`) bound to `keys` on every platform.
macro_rules! nav_command {
    ($group:expr, $context:expr, $id:literal, $label:literal, $keys:expr, $action:expr) => {
        Command {
            id: $id,
            label_key: $label,
            group: $group,
            context: $context,
            defaults: $keys,
            mac_defaults: None,
            bind: bind!($action),
            run: |window, cx| window.dispatch_action(Box::new($action), cx),
        }
    };
}

/// A connection-tree navigation command.
macro_rules! tree_command {
    ($id:literal, $label:literal, $keys:expr, $action:expr) => {
        nav_command!(
            CommandGroup::ConnectionTree,
            TREE_CONTEXT,
            $id,
            $label,
            $keys,
            $action
        )
    };
}

/// An object-list navigation command.
macro_rules! object_command {
    ($id:literal, $label:literal, $keys:expr, $action:expr) => {
        nav_command!(
            CommandGroup::ObjectList,
            OBJECT_LIST_CONTEXT,
            $id,
            $label,
            $keys,
            $action
        )
    };
}

/// A table-grid command.
macro_rules! grid_command {
    ($id:literal, $label:literal, $keys:expr, $action:expr) => {
        nav_command!(
            CommandGroup::TableGrid,
            GRID_CONTEXT,
            $id,
            $label,
            $keys,
            $action
        )
    };
}

/// A query-editor command.
macro_rules! editor_command {
    ($id:literal, $label:literal, $keys:expr, $action:expr) => {
        nav_command!(
            CommandGroup::QueryEditor,
            QUERY_EDITOR_CONTEXT,
            $id,
            $label,
            $keys,
            $action
        )
    };
}

/// Every rebindable command, in 快捷键-page order within each group.
pub(super) const COMMANDS: &[Command] = &[
    tree_command!("tree.up", "keymap.tree.up", &["up"], TreeUp),
    tree_command!("tree.down", "keymap.tree.down", &["down"], TreeDown),
    tree_command!(
        "tree.page_up",
        "keymap.tree.page_up",
        &["pageup"],
        TreePageUp
    ),
    tree_command!(
        "tree.page_down",
        "keymap.tree.page_down",
        &["pagedown"],
        TreePageDown
    ),
    tree_command!("tree.home", "keymap.tree.home", &["home"], TreeHome),
    tree_command!("tree.end", "keymap.tree.end", &["end"], TreeEnd),
    tree_command!("tree.expand", "keymap.tree.expand", &["right"], TreeExpand),
    tree_command!(
        "tree.collapse",
        "keymap.tree.collapse",
        &["left"],
        TreeCollapse
    ),
    tree_command!("tree.open", "keymap.tree.open", &["enter", "f4"], TreeOpen),
    tree_command!("tree.rename", "keymap.tree.rename", &["f2"], TreeRename),
    tree_command!(
        "tree.select_all",
        "keymap.tree.select_all",
        &["secondary-a"],
        TreeSelectAll
    ),
    tree_command!(
        "tree.focus_search",
        "keymap.tree.focus_search",
        &["secondary-f"],
        TreeFocusSearch
    ),
    object_command!("objects.up", "keymap.objects.up", &["up"], ObjectUp),
    object_command!("objects.down", "keymap.objects.down", &["down"], ObjectDown),
    object_command!("objects.left", "keymap.objects.left", &["left"], ObjectLeft),
    object_command!(
        "objects.right",
        "keymap.objects.right",
        &["right"],
        ObjectRight
    ),
    object_command!(
        "objects.page_up",
        "keymap.objects.page_up",
        &["pageup"],
        ObjectPageUp
    ),
    object_command!(
        "objects.page_down",
        "keymap.objects.page_down",
        &["pagedown"],
        ObjectPageDown
    ),
    object_command!("objects.home", "keymap.objects.home", &["home"], ObjectHome),
    object_command!("objects.end", "keymap.objects.end", &["end"], ObjectEnd),
    object_command!(
        "objects.open",
        "keymap.objects.open",
        &["enter"],
        ObjectOpen
    ),
    object_command!(
        "objects.rename",
        "keymap.objects.rename",
        &["f2"],
        ObjectRename
    ),
    object_command!(
        "objects.select_all",
        "keymap.objects.select_all",
        &["secondary-a"],
        ObjectSelectAll
    ),
    object_command!(
        "objects.focus_search",
        "keymap.objects.focus_search",
        &["secondary-f"],
        ObjectFocusSearch
    ),
    Command {
        id: "menu.open.file",
        label_key: "keymap.menu.file",
        group: CommandGroup::General,
        context: WORKSPACE_CONTEXT,
        defaults: &["alt-f"],
        mac_defaults: None,
        bind: bind!(OpenFileMenu),
        run: |window, cx| window.dispatch_action(Box::new(OpenFileMenu), cx),
    },
    Command {
        id: "menu.open.edit",
        label_key: "keymap.menu.edit",
        group: CommandGroup::General,
        context: WORKSPACE_CONTEXT,
        defaults: &["alt-e"],
        mac_defaults: None,
        bind: bind!(OpenEditMenu),
        run: |window, cx| window.dispatch_action(Box::new(OpenEditMenu), cx),
    },
    Command {
        id: "menu.open.navigate",
        label_key: "keymap.menu.navigate",
        group: CommandGroup::General,
        context: WORKSPACE_CONTEXT,
        defaults: &["alt-n"],
        mac_defaults: None,
        bind: bind!(OpenNavigateMenu),
        run: |window, cx| window.dispatch_action(Box::new(OpenNavigateMenu), cx),
    },
    Command {
        id: "menu.open.search",
        label_key: "keymap.menu.search",
        group: CommandGroup::General,
        context: WORKSPACE_CONTEXT,
        defaults: &["alt-a"],
        mac_defaults: None,
        bind: bind!(OpenSearchMenu),
        run: |window, cx| window.dispatch_action(Box::new(OpenSearchMenu), cx),
    },
    Command {
        id: "menu.open.sql_editor",
        label_key: "keymap.menu.sql_editor",
        group: CommandGroup::General,
        context: WORKSPACE_CONTEXT,
        defaults: &["alt-s"],
        mac_defaults: None,
        bind: bind!(OpenSqlEditorMenu),
        run: |window, cx| window.dispatch_action(Box::new(OpenSqlEditorMenu), cx),
    },
    Command {
        id: "menu.open.database",
        label_key: "keymap.menu.database",
        group: CommandGroup::General,
        context: WORKSPACE_CONTEXT,
        defaults: &["alt-d"],
        mac_defaults: None,
        bind: bind!(OpenDatabaseMenu),
        run: |window, cx| window.dispatch_action(Box::new(OpenDatabaseMenu), cx),
    },
    Command {
        id: "menu.open.window",
        label_key: "keymap.menu.window",
        group: CommandGroup::General,
        context: WORKSPACE_CONTEXT,
        defaults: &["alt-w"],
        mac_defaults: None,
        bind: bind!(OpenWindowMenu),
        run: |window, cx| window.dispatch_action(Box::new(OpenWindowMenu), cx),
    },
    Command {
        id: "menu.open.help",
        label_key: "keymap.menu.help",
        group: CommandGroup::General,
        context: WORKSPACE_CONTEXT,
        defaults: &["alt-h"],
        mac_defaults: None,
        bind: bind!(OpenHelpMenu),
        run: |window, cx| window.dispatch_action(Box::new(OpenHelpMenu), cx),
    },
    Command {
        id: "general.search",
        label_key: "keymap.general.search",
        group: CommandGroup::General,
        context: WORKSPACE_CONTEXT,
        defaults: &["ctrl-h"],
        mac_defaults: None,
        bind: bind!(OpenMetadataSearch),
        run: |window, cx| window.dispatch_action(Box::new(OpenMetadataSearch), cx),
    },
    Command {
        id: "general.palette",
        label_key: "keymap.general.palette",
        group: CommandGroup::General,
        context: WORKSPACE_CONTEXT,
        defaults: &["ctrl-shift-d"],
        mac_defaults: None,
        bind: bind!(OpenCommandPalette),
        run: |window, cx| window.dispatch_action(Box::new(OpenCommandPalette), cx),
    },
    Command {
        id: "general.new_query",
        label_key: "keymap.general.new_query",
        group: CommandGroup::General,
        context: WORKSPACE_CONTEXT,
        defaults: &["ctrl-q"],
        // ⌘Q quits on macOS.
        mac_defaults: Some(&["cmd-shift-n"]),
        bind: bind!(NewQueryTab),
        run: |window, cx| window.dispatch_action(Box::new(NewQueryTab), cx),
    },
    nav_command!(
        CommandGroup::General,
        PAGE_CONTEXT,
        "general.refresh_page",
        "keymap.general.refresh_page",
        &["f5"],
        RefreshPage
    ),
    nav_command!(
        CommandGroup::General,
        WORKSPACE_CONTEXT,
        "general.close_tab",
        "keymap.general.close_tab",
        &["secondary-w"],
        CloseActiveTab
    ),
    // The tab menu's 关闭其他选项卡 / 全部关闭, on the active tab.
    nav_command!(
        CommandGroup::General,
        WORKSPACE_CONTEXT,
        "general.close_other_tabs",
        "tab.close_other",
        &["secondary-alt-w"],
        CloseOtherTabs
    ),
    nav_command!(
        CommandGroup::General,
        WORKSPACE_CONTEXT,
        "general.close_all_tabs",
        "tab.close_all",
        &["secondary-shift-w"],
        CloseAllTabs
    ),
    nav_command!(
        CommandGroup::General,
        WORKSPACE_CONTEXT,
        "general.next_tab",
        "keymap.general.next_tab",
        &["ctrl-tab", "ctrl-pagedown"],
        NextTab
    ),
    nav_command!(
        CommandGroup::General,
        WORKSPACE_CONTEXT,
        "general.prev_tab",
        "keymap.general.prev_tab",
        &["ctrl-shift-tab", "ctrl-pageup"],
        PrevTab
    ),
    grid_command!(
        "grid.edit_value",
        "keymap.grid.edit_value",
        &["f2"],
        GridEditValue
    ),
    // DBeaver's keyboard-only scheme binds "Show/hide results panel" for the Value panel to
    // Ctrl+Alt+F2 (its default scheme has no binding for it).
    grid_command!(
        "grid.value_panel",
        "keymap.grid.value_panel",
        &["ctrl-alt-f2"],
        GridValuePanel
    ),
    grid_command!(
        "grid.calc_panel",
        "keymap.grid.calc_panel",
        &["ctrl-alt-f6"],
        GridCalcPanel
    ),
    grid_command!(
        "grid.grouping_panel",
        "keymap.grid.grouping_panel",
        &["ctrl-alt-f5"],
        GridGroupingPanel
    ),
    grid_command!(
        "grid.record_view",
        "keymap.grid.record_view",
        &["ctrl-alt-f7"],
        GridRecordView
    ),
    // DBeaver's find/replace overlay on the result grid (Eclipse's Find/Replace command).
    grid_command!("grid.find", "keymap.grid.find", &["ctrl-f"], GridFind),
    // DBeaver's F11 / Ctrl+F11: the selected column's filter menu and its Filter by value popup.
    grid_command!(
        "grid.column_menu",
        "keymap.grid.column_menu",
        &["f11"],
        GridColumnMenu
    ),
    grid_command!(
        "grid.filter_by_value",
        "keymap.grid.filter_by_value",
        &["ctrl-f11"],
        GridFilterByValue
    ),
    grid_command!("grid.refresh", "keymap.grid.refresh", &["f5"], GridRefresh),
    grid_command!(
        "grid.insert_row",
        "keymap.grid.insert_row",
        &["alt-insert"],
        GridInsertRow
    ),
    grid_command!(
        "grid.insert_row_before",
        "keymap.grid.insert_row_before",
        &["shift-alt-insert"],
        GridInsertRowBefore
    ),
    grid_command!(
        "grid.duplicate_row",
        "keymap.grid.duplicate_row",
        &["secondary-alt-insert"],
        GridDuplicateRow
    ),
    grid_command!(
        "grid.duplicate_row_before",
        "keymap.grid.duplicate_row_before",
        &["secondary-shift-alt-insert"],
        GridDuplicateRowBefore
    ),
    grid_command!(
        "grid.delete_row",
        "keymap.grid.delete_row",
        &["alt-delete"],
        GridDeleteRow
    ),
    grid_command!(
        "grid.copy_from_above",
        "keymap.grid.copy_from_above",
        &["secondary-d"],
        GridCopyFromAbove
    ),
    grid_command!(
        "grid.copy_from_below",
        "keymap.grid.copy_from_below",
        &["secondary-alt-d"],
        GridCopyFromBelow
    ),
    grid_command!("grid.cut", "keymap.grid.cut", &["secondary-x"], GridCut),
    grid_command!(
        "grid.reject_changes",
        "keymap.grid.reject_changes",
        &["secondary-r"],
        GridRejectChanges
    ),
    grid_command!(
        "grid.set_default",
        "keymap.grid.set_default",
        &["secondary-backspace"],
        GridSetDefault
    ),
    grid_command!(
        "grid.copy_special",
        "keymap.grid.copy_special",
        &["secondary-shift-c"],
        GridCopySpecial
    ),
    grid_command!(
        "grid.copy_special_last",
        "keymap.grid.copy_special_last",
        &["secondary-shift-alt-c"],
        GridCopySpecialLast
    ),
    grid_command!(
        "grid.paste_special",
        "keymap.grid.paste_special",
        &["secondary-shift-v"],
        GridPasteSpecial
    ),
    // DBeaver's ResultSet "Open link" (Alt+Space): expands complex cells / toggles booleans /
    // opens hyperlinks.
    grid_command!(
        "grid.navigate_link",
        "keymap.grid.navigate_link",
        &["alt-space"],
        GridNavigateLink
    ),
    grid_command!(
        "grid.page_up",
        "keymap.grid.page_up",
        &["pageup"],
        GridPageUp
    ),
    grid_command!(
        "grid.page_down",
        "keymap.grid.page_down",
        &["pagedown"],
        GridPageDown
    ),
    grid_command!(
        "grid.select_page_up",
        "keymap.grid.select_page_up",
        &["shift-pageup"],
        GridSelectPageUp
    ),
    grid_command!(
        "grid.select_page_down",
        "keymap.grid.select_page_down",
        &["shift-pagedown"],
        GridSelectPageDown
    ),
    grid_command!(
        "grid.row_start",
        "keymap.grid.row_start",
        &["home"],
        GridRowStart
    ),
    grid_command!("grid.row_end", "keymap.grid.row_end", &["end"], GridRowEnd),
    grid_command!(
        "grid.first_cell",
        "keymap.grid.first_cell",
        &["secondary-home"],
        GridFirstCell
    ),
    grid_command!(
        "grid.last_cell",
        "keymap.grid.last_cell",
        &["secondary-end"],
        GridLastCell
    ),
    grid_command!(
        "grid.next_cell",
        "keymap.grid.next_cell",
        &["tab"],
        GridNextCell
    ),
    grid_command!(
        "grid.prev_cell",
        "keymap.grid.prev_cell",
        &["shift-tab"],
        GridPrevCell
    ),
    // DBeaver's result-set row navigation (resultset/plugin.xml: row.first/previous/next/last)
    // and segment reads (fetch.page / fetch.all).
    grid_command!(
        "grid.row_first",
        "keymap.grid.row_first",
        &["secondary-alt-shift-left"],
        GridRowFirst
    ),
    grid_command!(
        "grid.row_previous",
        "keymap.grid.row_previous",
        &["secondary-alt-left"],
        GridRowPrevious
    ),
    grid_command!(
        "grid.row_next",
        "keymap.grid.row_next",
        &["secondary-alt-right"],
        GridRowNext
    ),
    grid_command!(
        "grid.row_last",
        "keymap.grid.row_last",
        &["secondary-alt-shift-right"],
        GridRowLast
    ),
    grid_command!(
        "grid.fetch_page",
        "keymap.grid.fetch_page",
        &["secondary-alt-n"],
        GridFetchPage
    ),
    grid_command!(
        "grid.fetch_all",
        "keymap.grid.fetch_all",
        &["secondary-shift-="],
        GridFetchAll
    ),
    Command {
        id: "form.save",
        label_key: "keymap.form.save",
        group: CommandGroup::TableGrid,
        context: ROW_FORM_CONTEXT,
        defaults: &["secondary-s"],
        mac_defaults: None,
        bind: bind!(SaveRowForm),
        run: |window, cx| window.dispatch_action(Box::new(SaveRowForm), cx),
    },
    Command {
        // DBeaver's object-structure save: the editor's Ctrl+S opens the SQL preview confirm
        // instead of a per-page save button (the pane has no bottom bar). Bound at the page
        // level, so it works wherever the table tab holds focus — the query/designer/row-form
        // contexts shadow it with their own Ctrl+S when they apply.
        id: "props.save",
        label_key: "keymap.props.save",
        group: CommandGroup::TableGrid,
        context: PAGE_CONTEXT,
        defaults: &["secondary-s"],
        mac_defaults: None,
        bind: bind!(SaveProps),
        run: |window, cx| window.dispatch_action(Box::new(SaveProps), cx),
    },
    editor_command!(
        "query.toggle_comment",
        "keymap.query.toggle_comment",
        &["secondary-k", "secondary-/"],
        ToggleComment
    ),
    editor_command!(
        "query.duplicate",
        "keymap.query.duplicate",
        &["secondary-d"],
        DuplicateLines
    ),
    // Navicat's line commands keep no default keys: DBeaver's editor bindings use Ctrl+T
    // (toggle result panel) and Alt+Up/Down (previous/next query).
    editor_command!(
        "query.swap_line_up",
        "keymap.query.swap_line_up",
        &[],
        SwapLineUp
    ),
    editor_command!(
        "query.move_lines_up",
        "keymap.query.move_lines_up",
        &[],
        MoveLinesUp
    ),
    editor_command!(
        "query.move_lines_down",
        "keymap.query.move_lines_down",
        &[],
        MoveLinesDown
    ),
    Command {
        id: "query.run",
        label_key: "query.run",
        group: CommandGroup::QueryEditor,
        context: QUERY_EDITOR_CONTEXT,
        defaults: &["secondary-r"],
        mac_defaults: None,
        bind: bind!(RunQuery),
        run: |window, cx| window.dispatch_action(Box::new(RunQuery), cx),
    },
    Command {
        id: "query.run_selected",
        label_key: "query.run_selected",
        group: CommandGroup::QueryEditor,
        context: QUERY_EDITOR_CONTEXT,
        defaults: &["secondary-shift-r", "secondary-enter"],
        mac_defaults: None,
        bind: bind!(RunSelectedQuery),
        run: |window, cx| window.dispatch_action(Box::new(RunSelectedQuery), cx),
    },
    Command {
        // DBeaver's 执行 SQL 脚本: the whole editor even when a selection exists (Alt+X).
        id: "query.run_script",
        label_key: "query.run_script",
        group: CommandGroup::QueryEditor,
        context: QUERY_EDITOR_CONTEXT,
        defaults: &["alt-x"],
        mac_defaults: None,
        bind: bind!(RunScript),
        run: |window, cx| window.dispatch_action(Box::new(RunScript), cx),
    },
    Command {
        // DBeaver's 解释执行计划: the statement at the caret, run through `EXPLAIN`.
        id: "query.explain",
        label_key: "query.explain",
        group: CommandGroup::QueryEditor,
        context: QUERY_EDITOR_CONTEXT,
        defaults: &["secondary-shift-e"],
        mac_defaults: None,
        bind: bind!(ExplainQuery),
        run: |window, cx| window.dispatch_action(Box::new(ExplainQuery), cx),
    },
    // DBeaver SQL editor bindings (org.jkiss.dbeaver.ui.editors.sql/plugin.xml bindings).
    editor_command!(
        "query.run_new_tab",
        "query.run_statement_new_tab",
        &["secondary-\\"],
        RunInNewTab
    ),
    editor_command!(
        "query.run_script_new_tab",
        "query.run_script_new_tab",
        &["secondary-alt-shift-x"],
        RunScriptNewTab
    ),
    editor_command!(
        "query.run_script_from_position",
        "query.run_script_from_position",
        &["alt-p"],
        RunScriptFromPosition
    ),
    editor_command!("query.run_count", "query.run_count", &[], RunCount),
    editor_command!(
        "query.run_expression",
        "query.run_expression",
        &["secondary-alt-'"],
        RunExpression
    ),
    editor_command!(
        "query.format",
        "keymap.query.format",
        &["secondary-shift-f"],
        FormatQuery
    ),
    editor_command!(
        "query.query_next",
        "keymap.query.query_next",
        &["alt-down"],
        QueryNext
    ),
    editor_command!(
        "query.query_prev",
        "keymap.query.query_prev",
        &["alt-up"],
        QueryPrev
    ),
    editor_command!(
        "query.goto_matching_bracket",
        "keymap.query.goto_matching_bracket",
        &["secondary-shift-["],
        GotoMatchingBracket
    ),
    editor_command!(
        "query.select_to_matching_bracket",
        "keymap.query.select_to_matching_bracket",
        &["secondary-shift-]"],
        SelectToMatchingBracket
    ),
    editor_command!(
        "query.toggle_result_panel",
        "keymap.query.toggle_result_panel",
        &["secondary-t"],
        ToggleResultPanel
    ),
    editor_command!(
        "query.maximize_result_panel",
        "keymap.query.maximize_result_panel",
        &["secondary-shift-t"],
        MaximizeResultPanel
    ),
    editor_command!(
        "query.toggle_word_wrap",
        "keymap.query.toggle_word_wrap",
        &["secondary-alt-shift-w"],
        ToggleWordWrap
    ),
    editor_command!(
        "query.toggle_block_comment",
        "keymap.query.toggle_block_comment",
        &["secondary-shift-/"],
        ToggleBlockComment
    ),
    editor_command!(
        "query.show_output",
        "query.panel.show_output",
        &["secondary-shift-o"],
        ShowOutput
    ),
    editor_command!(
        "query.show_execution_log",
        "query.panel.show_execution_log",
        &[],
        ShowExecutionLog
    ),
    editor_command!(
        "query.show_variables",
        "query.panel.show_variables",
        &[],
        ShowVariables
    ),
    editor_command!(
        "query.show_outline",
        "query.panel.show_outline",
        &[],
        ShowOutline
    ),
    editor_command!(
        "query.close_result_tab",
        "keymap.query.close_result_tab",
        &["secondary-shift-\\"],
        CloseResultTab
    ),
    Command {
        id: "query.save",
        label_key: "keymap.query.save",
        group: CommandGroup::QueryEditor,
        context: QUERY_EDITOR_CONTEXT,
        defaults: &["secondary-s"],
        mac_defaults: None,
        bind: bind!(SaveQuery),
        run: |window, cx| window.dispatch_action(Box::new(SaveQuery), cx),
    },
    Command {
        id: "query.show_completions",
        label_key: "keymap.query.show_completions",
        group: CommandGroup::QueryEditor,
        context: QUERY_EDITOR_CONTEXT,
        defaults: &["ctrl-space"],
        mac_defaults: None,
        bind: bind!(ShowCompletions),
        run: |window, cx| window.dispatch_action(Box::new(ShowCompletions), cx),
    },
    Command {
        id: "query.assist_templates",
        label_key: "keymap.query.assist_templates",
        group: CommandGroup::QueryEditor,
        context: QUERY_EDITOR_CONTEXT,
        defaults: &["ctrl-alt-space"],
        mac_defaults: None,
        bind: bind!(AssistTemplates),
        run: |window, cx| window.dispatch_action(Box::new(AssistTemplates), cx),
    },
    Command {
        id: "query.select_all_occurrences",
        label_key: "keymap.query.select_all_occurrences",
        group: CommandGroup::QueryEditor,
        context: QUERY_EDITOR_CONTEXT,
        defaults: &["secondary-shift-l"],
        mac_defaults: None,
        bind: bind!(SelectAllOccurrences),
        run: |window, cx| window.dispatch_action(Box::new(SelectAllOccurrences), cx),
    },
    Command {
        id: "designer.save",
        label_key: "keymap.designer.save",
        group: CommandGroup::Designer,
        context: DESIGNER_CONTEXT,
        defaults: &["secondary-s"],
        mac_defaults: None,
        bind: bind!(SaveDesign),
        run: |window, cx| window.dispatch_action(Box::new(SaveDesign), cx),
    },
    Command {
        id: "designer.undo",
        label_key: "keymap.designer.undo",
        group: CommandGroup::Designer,
        context: DESIGNER_CONTEXT,
        defaults: &["secondary-z"],
        mac_defaults: None,
        bind: bind!(UndoDesign),
        run: |window, cx| window.dispatch_action(Box::new(UndoDesign), cx),
    },
    Command {
        id: "designer.select_all",
        label_key: "keymap.designer.select_all",
        group: CommandGroup::Designer,
        context: DESIGNER_CONTEXT,
        defaults: &["secondary-a"],
        mac_defaults: None,
        bind: bind!(DesignerSelectAll),
        run: |window, cx| window.dispatch_action(Box::new(DesignerSelectAll), cx),
    },
    Command {
        id: "designer.copy",
        label_key: "keymap.designer.copy",
        group: CommandGroup::Designer,
        context: DESIGNER_CONTEXT,
        defaults: &["secondary-c"],
        mac_defaults: None,
        bind: bind!(DesignerCopy),
        run: |window, cx| window.dispatch_action(Box::new(DesignerCopy), cx),
    },
    Command {
        id: "designer.paste",
        label_key: "keymap.designer.paste",
        group: CommandGroup::Designer,
        context: DESIGNER_CONTEXT,
        defaults: &["secondary-v"],
        mac_defaults: None,
        bind: bind!(DesignerPaste),
        run: |window, cx| window.dispatch_action(Box::new(DesignerPaste), cx),
    },
    Command {
        id: "designer.find",
        label_key: "keymap.designer.find",
        group: CommandGroup::Designer,
        context: DESIGNER_CONTEXT,
        defaults: &["secondary-f"],
        mac_defaults: None,
        bind: bind!(DesignerFind),
        run: |window, cx| window.dispatch_action(Box::new(DesignerFind), cx),
    },
    Command {
        id: "designer.insert_row",
        label_key: "keymap.designer.insert_row",
        group: CommandGroup::Designer,
        context: DESIGNER_CONTEXT,
        defaults: &["insert"],
        mac_defaults: None,
        bind: bind!(DesignerInsertRow),
        run: |window, cx| window.dispatch_action(Box::new(DesignerInsertRow), cx),
    },
    Command {
        id: "designer.delete_rows",
        label_key: "keymap.designer.delete_rows",
        group: CommandGroup::Designer,
        context: DESIGNER_CONTEXT,
        defaults: &["secondary-delete"],
        mac_defaults: None,
        bind: bind!(DesignerDeleteRows),
        run: |window, cx| window.dispatch_action(Box::new(DesignerDeleteRows), cx),
    },
    Command {
        id: "designer.move_up",
        label_key: "keymap.designer.move_up",
        group: CommandGroup::Designer,
        context: DESIGNER_CONTEXT,
        defaults: &["secondary-up"],
        mac_defaults: None,
        bind: bind!(DesignerMoveUp),
        run: |window, cx| window.dispatch_action(Box::new(DesignerMoveUp), cx),
    },
    Command {
        id: "designer.move_down",
        label_key: "keymap.designer.move_down",
        group: CommandGroup::Designer,
        context: DESIGNER_CONTEXT,
        defaults: &["secondary-down"],
        mac_defaults: None,
        bind: bind!(DesignerMoveDown),
        run: |window, cx| window.dispatch_action(Box::new(DesignerMoveDown), cx),
    },
    Command {
        id: "designer.details",
        label_key: "keymap.designer.details",
        group: CommandGroup::Designer,
        context: DESIGNER_CONTEXT,
        defaults: &["f6"],
        mac_defaults: None,
        bind: bind!(DesignerDetails),
        run: |window, cx| window.dispatch_action(Box::new(DesignerDetails), cx),
    },
    Command {
        id: "backups.rename",
        label_key: "keymap.backups.rename",
        group: CommandGroup::Lists,
        context: BACKUP_LIST_CONTEXT,
        defaults: &["f2"],
        mac_defaults: None,
        bind: bind!(RenameBackupFile),
        run: |window, cx| window.dispatch_action(Box::new(RenameBackupFile), cx),
    },
    Command {
        id: "backups.copy",
        label_key: "keymap.backups.copy",
        group: CommandGroup::Lists,
        context: BACKUP_LIST_CONTEXT,
        defaults: &["secondary-c"],
        mac_defaults: None,
        bind: bind!(CopyBackupFile),
        run: |window, cx| window.dispatch_action(Box::new(CopyBackupFile), cx),
    },
    Command {
        id: "backups.paste",
        label_key: "keymap.backups.paste",
        group: CommandGroup::Lists,
        context: BACKUP_LIST_CONTEXT,
        defaults: &["secondary-v"],
        mac_defaults: None,
        bind: bind!(PasteBackupFile),
        run: |window, cx| window.dispatch_action(Box::new(PasteBackupFile), cx),
    },
    Command {
        id: "backups.select_all",
        label_key: "keymap.backups.select_all",
        group: CommandGroup::Lists,
        context: BACKUP_LIST_CONTEXT,
        defaults: &["secondary-a"],
        mac_defaults: None,
        bind: bind!(SelectAllBackups),
        run: |window, cx| window.dispatch_action(Box::new(SelectAllBackups), cx),
    },
    Command {
        id: "backups.focus_search",
        label_key: "keymap.backups.focus_search",
        group: CommandGroup::Lists,
        context: BACKUP_LIST_CONTEXT,
        defaults: &["secondary-f"],
        mac_defaults: None,
        bind: bind!(BackupFocusSearch),
        run: |window, cx| window.dispatch_action(Box::new(BackupFocusSearch), cx),
    },
    Command {
        id: "queries.rename",
        label_key: "keymap.queries.rename",
        group: CommandGroup::Lists,
        context: QUERY_LIST_CONTEXT,
        defaults: &["f2"],
        mac_defaults: None,
        bind: bind!(RenameQueryFile),
        run: |window, cx| window.dispatch_action(Box::new(RenameQueryFile), cx),
    },
    Command {
        id: "queries.copy",
        label_key: "keymap.queries.copy",
        group: CommandGroup::Lists,
        context: QUERY_LIST_CONTEXT,
        defaults: &["secondary-c"],
        mac_defaults: None,
        bind: bind!(CopyQueryFile),
        run: |window, cx| window.dispatch_action(Box::new(CopyQueryFile), cx),
    },
    Command {
        id: "queries.paste",
        label_key: "keymap.queries.paste",
        group: CommandGroup::Lists,
        context: QUERY_LIST_CONTEXT,
        defaults: &["secondary-v"],
        mac_defaults: None,
        bind: bind!(PasteQueryFile),
        run: |window, cx| window.dispatch_action(Box::new(PasteQueryFile), cx),
    },
    Command {
        id: "queries.select_all",
        label_key: "keymap.queries.select_all",
        group: CommandGroup::Lists,
        context: QUERY_LIST_CONTEXT,
        defaults: &["secondary-a"],
        mac_defaults: None,
        bind: bind!(SelectAllQueries),
        run: |window, cx| window.dispatch_action(Box::new(SelectAllQueries), cx),
    },
    Command {
        id: "queries.focus_search",
        label_key: "keymap.queries.focus_search",
        group: CommandGroup::Lists,
        context: QUERY_LIST_CONTEXT,
        defaults: &["secondary-f"],
        mac_defaults: None,
        bind: bind!(QueryFocusSearch),
        run: |window, cx| window.dispatch_action(Box::new(QueryFocusSearch), cx),
    },
    Command {
        id: "users.focus_search",
        label_key: "keymap.users.focus_search",
        group: CommandGroup::Lists,
        context: USER_LIST_CONTEXT,
        defaults: &["secondary-f"],
        mac_defaults: None,
        bind: bind!(UserFocusSearch),
        run: |window, cx| window.dispatch_action(Box::new(UserFocusSearch), cx),
    },
];

/// The command with `id`, if it exists.
pub(super) fn command(id: &str) -> Option<&'static Command> {
    COMMANDS.iter().find(|command| command.id == id)
}

/// The keystrokes `command` is bound to: the user's override, or its built-in ones.
pub(super) fn keys_for(
    command: &Command,
    overrides: &BTreeMap<String, Vec<String>>,
) -> Vec<String> {
    match overrides.get(command.id) {
        Some(keys) => keys.clone(),
        None => command
            .default_keys()
            .iter()
            .map(|key| key.to_string())
            .collect(),
    }
}

/// Store `keys` as `command`'s binding in `overrides`: equal to the built-in keys means "no
/// override", so a reset command stops being listed in `settings.json`.
pub(super) fn set_keys(
    command: &Command,
    keys: Vec<String>,
    overrides: &mut BTreeMap<String, Vec<String>>,
) {
    let defaults: Vec<String> = command
        .default_keys()
        .iter()
        .map(|key| key.to_string())
        .collect();
    if keys == defaults {
        overrides.remove(command.id);
    } else {
        overrides.insert(command.id.to_string(), keys);
    }
}

/// A keystroke in a canonical form for comparison (`secondary-r` and `ctrl-r` are the same key on
/// Windows), or `None` when it does not parse.
fn canonical(keystroke: &str, os: OperatingSystem) -> Option<String> {
    Keystroke::parse_with_os(keystroke, os).ok().map(|key| {
        let modifiers = key.modifiers;
        let mut parts = Vec::new();
        if modifiers.control {
            parts.push("ctrl");
        }
        if modifiers.alt {
            parts.push("alt");
        }
        if modifiers.shift {
            parts.push("shift");
        }
        if modifiers.platform {
            parts.push("cmd");
        }
        if modifiers.function {
            parts.push("fn");
        }
        parts.push(&key.key);
        parts.join("-")
    })
}

/// The other commands that `command` shares a keystroke with in the same key context, given
/// `overrides`. Only one of them would fire, so the 快捷键 page flags them.
pub(super) fn conflicts(
    command: &Command,
    overrides: &BTreeMap<String, Vec<String>>,
    os: OperatingSystem,
) -> Vec<&'static Command> {
    let mine: Vec<String> = keys_for(command, overrides)
        .iter()
        .filter_map(|key| canonical(key, os))
        .collect();
    if mine.is_empty() {
        return Vec::new();
    }
    COMMANDS
        .iter()
        .filter(|other| other.id != command.id && other.context == command.context)
        .filter(|other| {
            keys_for(other, overrides)
                .iter()
                .filter_map(|key| canonical(key, os))
                .any(|key| mine.contains(&key))
        })
        .collect()
}

/// The gpui key context a command binds in: none for workspace-wide commands, so they fire
/// whatever has focus.
fn binding_context(context: &'static str) -> Option<&'static str> {
    (context != WORKSPACE_CONTEXT).then_some(context)
}

/// The keystrokes [`bind_keymap`] registered, each with its key context, so the next call can
/// shadow them.
pub(super) type BoundKeys = Vec<(String, &'static str)>;

/// Bind every command to its keystrokes given `overrides`, first shadowing `previous` (what the
/// last call bound) with `NoAction`. A keystroke that does not parse is skipped rather than
/// panicking. Returns what is now bound.
pub(super) fn bind_keymap(
    cx: &mut App,
    overrides: &BTreeMap<String, Vec<String>>,
    previous: &[(String, &'static str)],
) -> BoundKeys {
    let os = cx.platform_info().os;
    let mut bindings = Vec::new();
    for (keystroke, context) in previous {
        if let Some(binding) = load_binding(keystroke, NoAction {}, binding_context(context), cx) {
            bindings.push(binding);
        }
    }
    let mut bound = Vec::new();
    for command in COMMANDS {
        for keystroke in keys_for(command, overrides) {
            if Keystroke::parse_with_os(&keystroke, os).is_err() {
                continue;
            }
            if let Some(binding) = (command.bind)(&keystroke, binding_context(command.context), cx)
            {
                bindings.push(binding);
                bound.push((keystroke, command.context));
            }
        }
    }
    cx.bind_keys(bindings);
    bound
}

#[cfg(test)]
mod tests {
    use super::*;

    const OS: OperatingSystem = OperatingSystem::Windows;

    fn keys(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn command_ids_are_unique_and_defaults_parse() {
        for (index, command) in COMMANDS.iter().enumerate() {
            assert!(
                COMMANDS[index + 1..]
                    .iter()
                    .all(|other| other.id != command.id),
                "duplicate command id {}",
                command.id
            );
            for key in command
                .defaults
                .iter()
                .chain(command.mac_defaults.unwrap_or(&[]))
            {
                assert!(
                    Keystroke::parse_with_os(key, OS).is_ok(),
                    "{}: bad default {key}",
                    command.id
                );
            }
        }
    }

    #[test]
    fn built_in_keystrokes_do_not_conflict() {
        let none = BTreeMap::new();
        for command in COMMANDS {
            let clashes: Vec<&str> = conflicts(command, &none, OS).iter().map(|c| c.id).collect();
            assert!(
                clashes.is_empty(),
                "{} clashes with {clashes:?}",
                command.id
            );
        }
    }

    #[test]
    fn spreadsheet_edit_shortcuts_match_dbeaver() {
        let defaults = |id: &str| keys_for(command(id).expect(id), &BTreeMap::new());
        assert_eq!(defaults("grid.copy_from_above"), keys(&["secondary-d"]));
        assert_eq!(defaults("grid.copy_from_below"), keys(&["secondary-alt-d"]));
        assert_eq!(
            defaults("grid.duplicate_row"),
            keys(&["secondary-alt-insert"])
        );
        assert_eq!(
            defaults("grid.duplicate_row_before"),
            keys(&["secondary-shift-alt-insert"])
        );
        assert_eq!(defaults("grid.insert_row"), keys(&["alt-insert"]));
        assert_eq!(
            defaults("grid.insert_row_before"),
            keys(&["shift-alt-insert"])
        );
        assert_eq!(defaults("grid.delete_row"), keys(&["alt-delete"]));
        assert_eq!(defaults("grid.cut"), keys(&["secondary-x"]));
        assert_eq!(defaults("grid.reject_changes"), keys(&["secondary-r"]));
        assert_eq!(defaults("grid.set_default"), keys(&["secondary-backspace"]));
        assert_eq!(defaults("grid.navigate_link"), keys(&["alt-space"]));
        assert_eq!(defaults("grid.copy_special"), keys(&["secondary-shift-c"]));
        assert_eq!(
            defaults("grid.copy_special_last"),
            keys(&["secondary-shift-alt-c"])
        );
        assert_eq!(defaults("grid.paste_special"), keys(&["secondary-shift-v"]));
    }

    #[test]
    fn an_override_replaces_the_defaults_and_resetting_removes_it() {
        let run = command("query.run").expect("query.run");
        let mut overrides = BTreeMap::new();
        set_keys(run, keys(&["f9"]), &mut overrides);
        assert_eq!(keys_for(run, &overrides), keys(&["f9"]));

        set_keys(run, keys(&["secondary-r"]), &mut overrides);
        assert!(overrides.is_empty());
        assert_eq!(keys_for(run, &overrides), keys(&["secondary-r"]));
    }

    #[test]
    fn an_empty_override_unbinds_the_command() {
        let save = command("query.save").expect("query.save");
        let mut overrides = BTreeMap::new();
        set_keys(save, Vec::new(), &mut overrides);
        assert!(keys_for(save, &overrides).is_empty());
        assert!(conflicts(save, &overrides, OS).is_empty());
    }

    #[test]
    fn the_same_key_in_one_context_is_a_conflict_but_not_across_contexts() {
        let run = command("query.run").expect("query.run");
        let save = command("query.save").expect("query.save");
        let designer_save = command("designer.save").expect("designer.save");
        let mut overrides = BTreeMap::new();
        set_keys(run, keys(&["secondary-s"]), &mut overrides);

        let clashes: Vec<&str> = conflicts(run, &overrides, OS)
            .iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(clashes, vec!["query.save"]);
        assert!(
            conflicts(save, &overrides, OS)
                .iter()
                .any(|c| c.id == "query.run")
        );
        // designer.save also uses Ctrl/⌘+S, but in the designer's context.
        assert!(conflicts(designer_save, &overrides, OS).is_empty());
    }

    /// gpui-kit 0.8 parses a runtime keystroke against the host OS, so a rebindable
    /// `secondary-…` command must resolve to Ctrl (⌘ on macOS) when it is bound.
    #[gpui::test]
    fn a_secondary_binding_resolves_to_the_platform_modifier(cx: &mut gpui::TestAppContext) {
        use gpui::AsKeystroke as _;

        cx.update(|cx| {
            let binding = load_binding("secondary-r", TreeUp, Some(TREE_CONTEXT), cx)
                .expect("secondary-r parses");
            let key = binding
                .keystrokes()
                .first()
                .expect("one keystroke")
                .as_keystroke();
            assert_eq!(key.key, "r");
            match cx.platform_info().os {
                OperatingSystem::Mac | OperatingSystem::Ios => assert!(key.modifiers.platform),
                _ => assert!(key.modifiers.control),
            }
        });
    }

    /// A keystroke that does not parse is skipped, not bound, and never panics.
    #[gpui::test]
    fn an_unparseable_binding_is_skipped(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            assert!(load_binding("ctrl-a-b", TreeUp, Some(TREE_CONTEXT), cx).is_none());
        });
    }
}
