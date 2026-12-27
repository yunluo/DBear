//! The DBeaver-style application menu bar.
//!
//! DBeaver Community 26.0.2's workbench menu bar is the Eclipse menu bar extended by
//! `org.jkiss.dbeaver.ui.app.standalone/plugin.xml`, `org.jkiss.dbeaver.core/plugin.xml`,
//! `org.jkiss.dbeaver.ui.editors.sql/plugin.xml`, `org.jkiss.dbeaver.ui.editors.data/plugin.xml`
//! and `org.jkiss.dbeaver.ui.search/plugin.xml`. Its eight top-level menus, in order, are:
//! File, Edit, Navigate, Search, SQL Editor, Database, Window, Help.
//!
//! The bar is drawn by the app (the custom titlebar replaces the native frame); each open menu is
//! a gpui-kit `PopupMenu` anchored under its title button, so the kit owns hover, arrow-key
//! navigation, submenus and dismissal. Items are built when a menu opens, which keeps the
//! enabled/checked state in step with the active tab, the connection selection and an open
//! transaction.

use super::*;
use gpui::Focusable as _;
use gpui_kit::component::Icon;

/// One top-level menu of the DBeaver workbench menu bar.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum AppMenu {
    File,
    Edit,
    Navigate,
    Search,
    SqlEditor,
    Database,
    Window,
    Help,
}

impl AppMenu {
    /// The menus in DBeaver's workbench order.
    pub(super) const ALL: [AppMenu; 8] = [
        AppMenu::File,
        AppMenu::Edit,
        AppMenu::Navigate,
        AppMenu::Search,
        AppMenu::SqlEditor,
        AppMenu::Database,
        AppMenu::Window,
        AppMenu::Help,
    ];

    fn index(self) -> usize {
        self as usize
    }

    /// The i18n key of the title shown in the menu bar.
    fn label_key(self) -> &'static str {
        match self {
            AppMenu::File => "menu.file",
            AppMenu::Edit => "menu.edit",
            AppMenu::Navigate => "menu.navigate",
            AppMenu::Search => "menu.search",
            AppMenu::SqlEditor => "menu.sql_editor",
            AppMenu::Database => "menu.database",
            AppMenu::Window => "menu.window",
            AppMenu::Help => "menu.help",
        }
    }
}

/// What one build of the edit-menu data section needs to know about the active grid.
struct GridMenuState {
    grid: Entity<GridView>,
    editable: bool,
    key_value: bool,
    has_selection: bool,
    dirty: bool,
}

impl AppView {
    /// The menu strip under the titlebar. The `on_children_prepainted` hook records every title
    /// button's bottom-left corner so the popup can open directly beneath the right one.
    pub(super) fn render_menu_bar(&mut self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let anchors = self.app_menu_anchors.clone();
        let open = self.app_menu;
        let mut bar = div()
            .flex()
            .flex_row()
            .items_center()
            .w_full()
            .h(px(24.0))
            .flex_none()
            .px_1()
            .gap_0p5()
            .on_children_prepainted(move |bounds, _window, _cx| {
                let mut list = anchors.borrow_mut();
                list.clear();
                list.extend(bounds.iter().map(|b| Point::new(b.left(), b.bottom())));
            });
        for menu in AppMenu::ALL {
            bar = bar.child(self.render_menu_title(menu, open == Some(menu), cx));
        }
        bar
    }

    fn render_menu_title(
        &self,
        menu: AppMenu,
        open: bool,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        div()
            .id(SharedString::from(format!("app-menu-{}", menu.index())))
            .flex()
            .items_center()
            .h(px(20.0))
            .px(px(8.0))
            .flex_none()
            .cursor_pointer()
            .text_size(px(12.5))
            .text_color(rgb(theme.text))
            .when(open, move |style| style.bg(rgb(theme.button_hover_bg)))
            .when(!open, move |style| {
                style.hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _event, window, cx| {
                    // Stop propagation so the titlebar drag handler never sees the press.
                    window.prevent_default();
                    cx.stop_propagation();
                    if this.app_menu == Some(menu) {
                        this.close_app_menu(cx);
                    } else {
                        this.open_app_menu(menu, window, cx);
                    }
                }),
            )
            .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                if *hovered && this.app_menu.is_some() && this.app_menu != Some(menu) {
                    this.open_app_menu(menu, window, cx);
                }
            }))
            .child(t!(menu.label_key()).to_string())
    }

    pub(super) fn close_app_menu(&mut self, cx: &mut Context<'_, Self>) {
        self.app_menu = None;
        self.app_menu_sub = None;
        self.app_menu_view = None;
        cx.notify();
    }

    /// Build and open `menu`'s popup under its title button. The popup is built once per opening
    /// (not per frame), matching DBeaver where a menu reflects the state at open time.
    fn open_app_menu(&mut self, menu: AppMenu, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.app_menu_sub = None;
        self.app_menu_view = None;
        let items = self.app_menu_items(menu, window, cx);
        let view = PopupMenu::build(window, cx, move |popup, _, _| {
            let mut popup = popup
                .min_w(px(190.0))
                .max_w(px(480.0))
                .max_h(px(620.0))
                .scrollable(true);
            for item in items {
                popup = popup.item(item);
            }
            popup
        });
        view.focus_handle(cx).focus(window, cx);
        let sub = cx.subscribe(&view, |this, _, _: &DismissEvent, cx| {
            this.app_menu = None;
            this.app_menu_view = None;
            this.app_menu_sub = None;
            cx.notify();
        });
        self.app_menu = Some(menu);
        self.app_menu_view = Some(view);
        self.app_menu_sub = Some(sub);
        cx.notify();
    }

    /// Alt+letter mnemonic: open `menu` (or close it when it is already open).
    pub(super) fn open_menu_from_shortcut(
        &mut self,
        menu: AppMenu,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.app_menu == Some(menu) {
            self.close_app_menu(cx);
        } else {
            self.open_app_menu(menu, window, cx);
        }
    }

    /// The anchor for the open menu: its title button's bottom-left corner.
    pub(super) fn app_menu_position(&self) -> Point<Pixels> {
        self.app_menu
            .and_then(|menu| self.app_menu_anchors.borrow().get(menu.index()).copied())
            .unwrap_or_else(|| Point::new(px(8.0), px(48.0)))
    }

    /// Every item of one top-level menu.
    fn app_menu_items(
        &self,
        menu: AppMenu,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Vec<PopupMenuItem> {
        match menu {
            AppMenu::File => self.file_menu_items(window, cx),
            AppMenu::Edit => self.edit_menu_items(window, cx),
            AppMenu::Navigate => self.navigate_menu_items(window, cx),
            AppMenu::Search => self.search_menu_items(cx),
            AppMenu::SqlEditor => self.sql_editor_menu_items(window, cx),
            AppMenu::Database => self.database_menu_items(window, cx),
            AppMenu::Window => self.window_menu_items(window, cx),
            AppMenu::Help => self.help_menu_items(cx),
        }
    }

    // ---- item builders --------------------------------------------------------------------

    /// A plain menu row with an optional leading icon and right-aligned shortcut label.
    pub(super) fn app_item(
        &self,
        label: impl Into<String>,
        icon: Option<&'static str>,
        shortcut: Option<String>,
        enabled: bool,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> PopupMenuItem {
        let label = label.into();
        let a11y = label.clone();
        let muted = self.theme.text_muted;
        // The leading slot is always present so icon rows and plain rows share one label column.
        PopupMenuItem::element(move |_, _| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .w_full()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(16.0))
                        .h(px(16.0))
                        .flex_none()
                        .when_some(icon, |slot, path| {
                            slot.child(
                                img(path)
                                    .w(px(15.0))
                                    .h(px(15.0))
                                    .flex_none()
                                    .opacity(if enabled { 1.0 } else { 0.45 }),
                            )
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(label.clone()),
                )
                .when_some(shortcut.clone(), |row, text| {
                    row.child(
                        div()
                            .flex_none()
                            .text_size(px(11.0))
                            .text_color(rgb(muted))
                            .child(text),
                    )
                })
        })
        .accessibility_label(a11y)
        .disabled(!enabled)
        .on_click(on_click)
    }

    /// A checkable menu row (DBeaver radio/checkbox menu items): the check gutter stays the same
    /// width whether checked or not, so neighboring labels align.
    pub(super) fn app_check_item(
        &self,
        label: impl Into<String>,
        checked: bool,
        enabled: bool,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> PopupMenuItem {
        let label = label.into();
        let a11y = label.clone();
        let check_color = self.theme.brand;
        PopupMenuItem::element(move |_, _| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .w_full()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(16.0))
                        .h(px(16.0))
                        .flex_none()
                        .when(checked, |slot| {
                            slot.child(
                                svg()
                                    .path("icons/check.svg")
                                    .w(px(14.0))
                                    .h(px(14.0))
                                    .flex_none()
                                    .text_color(rgb(check_color)),
                            )
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(label.clone()),
                )
        })
        .accessibility_label(a11y)
        .disabled(!enabled)
        .on_click(on_click)
    }

    /// A submenu row built from already-constructed child items.
    fn app_submenu(
        &self,
        label: impl Into<SharedString>,
        icon: Option<&'static str>,
        items: Vec<PopupMenuItem>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> PopupMenuItem {
        let menu = PopupMenu::build(window, cx, move |menu, _, _| {
            let mut menu = menu
                .min_w(px(160.0))
                .max_w(px(420.0))
                .max_h(px(560.0))
                .scrollable(true);
            for item in items {
                menu = menu.item(item);
            }
            menu
        });
        let item = PopupMenuItem::submenu(label, menu);
        match icon {
            Some(path) => item.icon(Icon::default().path(path)),
            None => item,
        }
    }

    fn app_separator() -> PopupMenuItem {
        PopupMenuItem::separator()
    }

    /// A grid action row (no window needed), or a disabled row when `enabled` is false.
    fn grid_item(
        &self,
        grid: &Entity<GridView>,
        label: String,
        icon: Option<&'static str>,
        shortcut: Option<String>,
        enabled: bool,
        action: impl Fn(&mut GridView, &mut Context<'_, GridView>) + 'static,
    ) -> PopupMenuItem {
        if enabled {
            self.app_item(
                label,
                icon,
                shortcut,
                true,
                Self::grid_menu_action(grid, action),
            )
        } else {
            self.app_item(label, icon, shortcut, false, |_, _, _| {})
                .disabled(true)
        }
    }

    /// A grid action row whose handler also receives the window.
    fn grid_window_item(
        &self,
        grid: &Entity<GridView>,
        label: String,
        icon: Option<&'static str>,
        shortcut: Option<String>,
        enabled: bool,
        action: impl Fn(&mut GridView, &mut Window, &mut Context<'_, GridView>) + 'static,
    ) -> PopupMenuItem {
        if enabled {
            self.app_item(
                label,
                icon,
                shortcut,
                true,
                Self::grid_window_menu_action(grid, action),
            )
        } else {
            self.app_item(label, icon, shortcut, false, |_, _, _| {})
                .disabled(true)
        }
    }

    // ---- File -----------------------------------------------------------------------------

    fn file_menu_items(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Vec<PopupMenuItem> {
        let os = cx.platform_info().os;
        let grid = self.active_grid_grid(cx);
        let active_query = self.active_query.and_then(|i| self.queries.get(i));
        let grid_state = grid.as_ref().map(|grid| {
            let grid = grid.read(cx);
            let table_grid = grid.state.sql.is_none()
                && grid.state.key_status.is_none()
                && !grid.state.table.is_empty();
            let dirty = grid.has_pending_edits() || !grid.state.document_edits.is_empty();
            let editable = grid.state.editable;
            (
                table_grid,
                dirty,
                editable,
                !grid.state.all_columns.is_empty() && grid.state.sql.is_none(),
            )
        });
        let can_save = active_query.is_some()
            || self.active_design.is_some()
            || grid_state.is_some_and(|(_, dirty, editable, _)| editable && dirty);
        let can_import = grid_state.is_some_and(|(table, _, editable, _)| table && editable);
        let can_export = grid_state.is_some_and(|(_, _, _, exportable)| exportable)
            || active_query.is_some_and(|tab| tab.has_result_grid());
        let can_properties = grid_state.is_some_and(|(table, _, _, _)| table);
        let can_save_as =
            active_query.is_some_and(|tab| tab.routine.is_none() && tab.view.is_none());
        let tabs = self.ordered_tabs(cx);
        let current = self.current_tab(cx);
        let mut recent = Vec::new();
        for target in tabs {
            let title = self.tab_menu_title(target, cx);
            recent.push(self.app_check_item(
                title,
                current == Some(target),
                true,
                cx.listener(move |this, _event, _window, cx| this.show_tab(Some(target), cx)),
            ));
        }
        if recent.is_empty() {
            recent.push(PopupMenuItem::new(t!("menu.file.no_recent").to_string()).disabled(true));
        }
        let dirty_saved_queries = self
            .queries
            .iter()
            .any(|tab| tab.is_dirty() && tab.saved_path.as_ref().is_some_and(|path| path.exists()));
        let grid_dirty = grid_state.is_some_and(|(_, dirty, editable, _)| dirty && editable);
        let can_save_all = dirty_saved_queries || grid_dirty;
        let mut items = Vec::new();

        // DBeaver's File menu opens with Recent editors, then the new/open rows.
        items.push(self.app_submenu(
            t!("menu.file.recent_editors").to_string(),
            Some("icons/queries.svg"),
            recent,
            window,
            cx,
        ));

        let mut new_items = Vec::new();
        new_items.push(self.app_item(
            t!("main.new_connection").to_string(),
            Some("icons/new_connection.svg"),
            None,
            true,
            cx.listener(|this, _event, _window, cx| this.start_new_connection(cx)),
        ));
        new_items.push(self.app_item(
            t!("main.new_query").to_string(),
            Some("icons/new_query.svg"),
            self.command_shortcut_label("general.new_query", os),
            true,
            cx.listener(|this, _event, _window, cx| this.open_new_query(cx)),
        ));
        items.push(self.app_submenu(
            t!("menu.file.new").to_string(),
            Some("icons/new_query.svg"),
            new_items,
            window,
            cx,
        ));

        items.push(Self::app_separator());
        items.push(self.app_item(
            t!("menu.file.save").to_string(),
            Some("icons/save.svg"),
            if active_query.is_some() {
                self.command_shortcut_label("query.save", os)
            } else {
                None
            },
            can_save,
            cx.listener(|this, _event, window, cx| this.menu_save_active(window, cx)),
        ));
        items.push(self.app_item(
            t!("menu.file.save_as").to_string(),
            None,
            None,
            can_save_as,
            cx.listener(|this, _event, window, cx| this.menu_save_active_as(window, cx)),
        ));
        items.push(self.app_item(
            t!("menu.file.save_all").to_string(),
            None,
            None,
            can_save_all,
            cx.listener(|this, _event, _window, cx| this.menu_save_all(cx)),
        ));
        items.push(self.app_item(
            t!("menu.file.close").to_string(),
            None,
            self.command_shortcut_label("general.close_tab", os),
            self.current_tab(cx).is_some(),
            cx.listener(|this, _event, _window, cx| this.close_active_tab(cx)),
        ));
        items.push(self.app_item(
            t!("menu.refresh").to_string(),
            Some("icons/refresh.svg"),
            self.command_shortcut_label("general.refresh_page", os),
            true,
            cx.listener(|this, _event, _window, cx| this.refresh_current_page(cx)),
        ));

        items.push(Self::app_separator());
        items.push(self.app_item(
            t!("grid.import").to_string(),
            Some("icons/import.svg"),
            None,
            can_import,
            cx.listener(|this, _event, _window, cx| this.menu_import_active(cx)),
        ));
        items.push(self.app_item(
            t!("grid.export").to_string(),
            Some("icons/export.svg"),
            None,
            can_export,
            cx.listener(|this, _event, _window, cx| this.menu_export_active(cx)),
        ));
        items.push(Self::app_separator());
        items.push(self.app_item(
            t!("menu.file.properties").to_string(),
            None,
            None,
            can_properties,
            cx.listener(|this, _event, _window, cx| this.menu_open_properties(cx)),
        ));

        items.push(Self::app_separator());
        items.push(self.app_item(
            t!("menu.file.exit").to_string(),
            None,
            None,
            true,
            cx.listener(|this, _event, window, cx| this.request_quit(window, cx)),
        ));
        items
    }

    // ---- Edit -----------------------------------------------------------------------------

    fn edit_menu_items(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Vec<PopupMenuItem> {
        let os = cx.platform_info().os;
        let grid = self.active_grid_menu_state(cx);
        let query_index = self.active_query.filter(|&index| {
            self.queries
                .get(index)
                .is_some_and(|tab| tab.routine.is_none() && tab.view.is_none())
        });
        let mut items = Vec::new();

        match &grid {
            Some(state) => {
                let grid_entity = state.grid.clone();
                items.push(self.grid_item(
                    &grid_entity,
                    t!("menu.edit.undo").to_string(),
                    Some("icons/undo.svg"),
                    Some(shortcut_label("secondary-z", os)),
                    state.editable,
                    |grid, cx| grid.undo_edit(cx),
                ));
                items.push(self.grid_item(
                    &grid_entity,
                    t!("menu.edit.redo").to_string(),
                    Some("icons/undo.svg"),
                    Some(shortcut_label("secondary-y", os)),
                    state.editable,
                    |grid, cx| grid.redo_edit(cx),
                ));
                items.push(Self::app_separator());
                items.push(self.grid_item(
                    &grid_entity,
                    t!("menu.edit.cut").to_string(),
                    None,
                    Some(shortcut_label("secondary-x", os)),
                    state.editable && state.has_selection,
                    |grid, cx| grid.cut_selection(cx),
                ));
                items.push(self.grid_item(
                    &grid_entity,
                    t!("menu.edit.copy").to_string(),
                    None,
                    Some(shortcut_label("secondary-c", os)),
                    state.has_selection,
                    |grid, cx| grid.copy_selection(cx),
                ));
                items.push(self.grid_item(
                    &grid_entity,
                    t!("grid.copy_special.menu").to_string(),
                    None,
                    self.command_shortcut_label("grid.copy_special", os),
                    state.has_selection,
                    |grid, cx| grid.open_copy_special_dialog(cx),
                ));
                items.push(self.grid_item(
                    &grid_entity,
                    t!("menu.edit.paste").to_string(),
                    None,
                    Some(shortcut_label("secondary-v", os)),
                    state.editable,
                    |grid, cx| grid.paste_clipboard(cx),
                ));
                items.push(self.grid_item(
                    &grid_entity,
                    t!("grid.paste_special.menu").to_string(),
                    None,
                    self.command_shortcut_label("grid.paste_special", os),
                    state.editable,
                    |grid, cx| grid.open_paste_special_dialog(cx),
                ));
                items.push(self.grid_item(
                    &grid_entity,
                    t!("menu.edit.delete").to_string(),
                    None,
                    Some(shortcut_label("delete", os)),
                    state.editable && state.has_selection,
                    |grid, cx| grid.stage_delete_rows(cx),
                ));
                items.push(self.grid_item(
                    &grid_entity,
                    t!("menu.edit.select_all").to_string(),
                    None,
                    Some(shortcut_label("secondary-a", os)),
                    true,
                    |grid, cx| grid.select_all_cells(cx),
                ));
                items.push(Self::app_separator());
                items.push(self.grid_window_item(
                    &grid_entity,
                    t!("menu.edit.find_replace").to_string(),
                    Some("icons/search.svg"),
                    self.command_shortcut_label("grid.find", os),
                    true,
                    |grid, window, cx| grid.open_find(window, cx),
                ));
            }
            None => {
                for (label, shortcut) in [
                    (
                        t!("menu.edit.undo").to_string(),
                        Some(shortcut_label("secondary-z", os)),
                    ),
                    (
                        t!("menu.edit.redo").to_string(),
                        Some(shortcut_label("secondary-y", os)),
                    ),
                ] {
                    items.push(
                        self.app_item(label, None, shortcut, false, |_, _, _| {})
                            .disabled(true),
                    );
                }
            }
        }

        // Format submenu: SQL editor line commands (DBeaver's Edit → Format).
        if let Some(index) = query_index {
            let mut format = Vec::new();
            format.push(self.app_item(
                t!("menu.edit.format.toggle_comment").to_string(),
                None,
                self.command_shortcut_label("query.toggle_comment", os),
                true,
                cx.listener(move |this, _event, window, cx| {
                    let hash = this.query_uses_hash_comments(index);
                    this.edit_query_lines(index, window, cx, move |text, selection| {
                        Some(line_edit::toggle_comment(text, selection, hash))
                    });
                }),
            ));
            format.push(self.app_item(
                t!("keymap.query.toggle_block_comment").to_string(),
                None,
                self.command_shortcut_label("query.toggle_block_comment", os),
                true,
                cx.listener(move |this, _event, window, cx| {
                    this.edit_query_lines(index, window, cx, |text, selection| {
                        Some(line_edit::toggle_block_comment(text, selection))
                    });
                }),
            ));
            format.push(self.app_item(
                t!("menu.format_sql").to_string(),
                Some("icons/format_sql.svg"),
                self.command_shortcut_label("query.format", os),
                true,
                cx.listener(|this, _event, window, cx| this.format_query(window, cx)),
            ));
            format.push(Self::app_separator());
            format.push(self.app_item(
                t!("menu.edit.format.duplicate_line").to_string(),
                None,
                self.command_shortcut_label("query.duplicate", os),
                true,
                cx.listener(move |this, _event, window, cx| {
                    this.edit_query_lines(index, window, cx, |text, selection| {
                        Some(line_edit::duplicate(text, selection))
                    });
                }),
            ));
            format.push(self.app_item(
                t!("menu.edit.format.move_up").to_string(),
                None,
                self.command_shortcut_label("query.move_lines_up", os),
                true,
                cx.listener(move |this, _event, window, cx| {
                    this.edit_query_lines(index, window, cx, |text, selection| {
                        line_edit::move_lines(text, selection, true)
                    });
                }),
            ));
            format.push(self.app_item(
                t!("menu.edit.format.move_down").to_string(),
                None,
                self.command_shortcut_label("query.move_lines_down", os),
                true,
                cx.listener(move |this, _event, window, cx| {
                    this.edit_query_lines(index, window, cx, |text, selection| {
                        line_edit::move_lines(text, selection, false)
                    });
                }),
            ));
            items.push(Self::app_separator());
            items.push(self.app_submenu(
                t!("menu.edit.format").to_string(),
                Some("icons/format_sql.svg"),
                format,
                window,
                cx,
            ));
        }

        // Data editor rows (DBeaver's `menu:edit?after=data`): only while a grid is active.
        if let Some(state) = grid {
            let grid = state.grid;
            let editable = state.editable;
            let has_selection = state.has_selection;
            let key_value = state.key_value;
            items.push(Self::app_separator());
            items.push(self.grid_window_item(
                &grid,
                t!("menu.edit.edit_value").to_string(),
                None,
                self.command_shortcut_label("grid.edit_value", os),
                has_selection,
                |grid, window, cx| grid.open_value_editor(window, cx),
            ));
            items.push(self.grid_window_item(
                &grid,
                t!("menu.edit.add_row").to_string(),
                None,
                self.command_shortcut_label("grid.insert_row", os),
                editable && !key_value,
                |grid, window, cx| grid.add_insert_row(window, cx),
            ));
            items.push(self.grid_window_item(
                &grid,
                t!("menu.edit.duplicate_row").to_string(),
                None,
                self.command_shortcut_label("grid.duplicate_row", os),
                editable && !key_value,
                |grid, window, cx| grid.duplicate_row(window, cx),
            ));
            items.push(self.grid_item(
                &grid,
                t!("grid.copy_from_above").to_string(),
                None,
                self.command_shortcut_label("grid.copy_from_above", os),
                editable && has_selection && !key_value,
                |grid, cx| grid.copy_row_values(true, cx),
            ));
            items.push(self.grid_item(
                &grid,
                t!("grid.copy_from_below").to_string(),
                None,
                self.command_shortcut_label("grid.copy_from_below", os),
                editable && has_selection && !key_value,
                |grid, cx| grid.copy_row_values(false, cx),
            ));
            items.push(self.grid_item(
                &grid,
                t!("menu.edit.delete_row").to_string(),
                None,
                self.command_shortcut_label("grid.delete_row", os),
                editable && has_selection && !key_value,
                |grid, cx| grid.stage_delete_rows(cx),
            ));
            items.push(Self::app_separator());
            items.push(self.grid_item(
                &grid,
                t!("menu.edit.apply_changes").to_string(),
                Some("icons/save.svg"),
                None,
                state.dirty,
                |grid, cx| grid.save_grid(cx),
            ));
            items.push(self.grid_item(
                &grid,
                t!("menu.edit.reject_changes").to_string(),
                None,
                self.command_shortcut_label("grid.reject_changes", os),
                state.dirty,
                |grid, cx| grid.reject_changes(cx),
            ));
            items.push(self.grid_item(
                &grid,
                t!("menu.edit.generate_script").to_string(),
                None,
                None,
                state.dirty,
                |grid, cx| grid.toggle_show_sql(cx),
            ));
        }
        items
    }

    // ---- Navigate -------------------------------------------------------------------------

    fn navigate_menu_items(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Vec<PopupMenuItem> {
        let os = cx.platform_info().os;
        let grid = self.active_grid_grid(cx);
        let mut items = Vec::new();
        items.push(self.app_item(
            t!("menu.navigate.goto_object").to_string(),
            Some("icons/search.svg"),
            None,
            true,
            cx.listener(|this, _event, _window, cx| this.start_metadata_search(cx)),
        ));
        items.push(Self::app_separator());
        let mut data = Vec::new();
        if let Some(grid) = grid {
            data.push(self.grid_item(
                &grid,
                t!("menu.navigate.navigate_link").to_string(),
                Some("icons/link.svg"),
                self.command_shortcut_label("grid.navigate_link", os),
                true,
                |grid, cx| grid.navigate_link_cell(cx),
            ));
            data.push(self.grid_window_item(
                &grid,
                t!("menu.navigate.focus_filter").to_string(),
                Some("icons/filter.svg"),
                None,
                true,
                |grid, window, cx| {
                    let handle = grid.filter_expression_input.read(cx).focus_handle();
                    window.focus(&handle, cx);
                },
            ));
            data.push(Self::app_separator());
            data.push(self.grid_item(
                &grid,
                t!("menu.navigate.first_row").to_string(),
                Some("icons/resultset_first.svg"),
                self.command_shortcut_label("grid.row_first", os),
                true,
                |grid, cx| grid.grid_row_nav(grid_fetch::RowNav::First, cx),
            ));
            data.push(self.grid_item(
                &grid,
                t!("menu.navigate.prev_row").to_string(),
                Some("icons/resultset_previous.svg"),
                self.command_shortcut_label("grid.row_previous", os),
                true,
                |grid, cx| grid.grid_row_nav(grid_fetch::RowNav::Previous, cx),
            ));
            data.push(self.grid_item(
                &grid,
                t!("menu.navigate.next_row").to_string(),
                Some("icons/resultset_next.svg"),
                self.command_shortcut_label("grid.row_next", os),
                true,
                |grid, cx| grid.grid_row_nav(grid_fetch::RowNav::Next, cx),
            ));
            data.push(self.grid_item(
                &grid,
                t!("menu.navigate.last_row").to_string(),
                Some("icons/resultset_last.svg"),
                self.command_shortcut_label("grid.row_last", os),
                true,
                |grid, cx| grid.grid_row_nav(grid_fetch::RowNav::Last, cx),
            ));
            data.push(Self::app_separator());
            data.push(self.grid_item(
                &grid,
                t!("menu.navigate.next_page").to_string(),
                Some("icons/resultset_fetch_page.svg"),
                self.command_shortcut_label("grid.fetch_page", os),
                true,
                |grid, cx| grid.fetch_next_page(cx),
            ));
            data.push(self.grid_item(
                &grid,
                t!("menu.navigate.fetch_all").to_string(),
                Some("icons/resultset_fetch_all.svg"),
                self.command_shortcut_label("grid.fetch_all", os),
                true,
                |grid, cx| grid.read_all_data(cx),
            ));
            data.push(self.grid_item(
                &grid,
                t!("menu.navigate.row_count").to_string(),
                Some("icons/compile.svg"),
                None,
                true,
                |grid, cx| grid.calculate_row_count(cx),
            ));
        } else {
            data.push(
                PopupMenuItem::new(t!("menu.navigate.no_data_editor").to_string()).disabled(true),
            );
        }
        items.push(self.app_submenu(
            t!("menu.navigate.data").to_string(),
            Some("icons/table.svg"),
            data,
            window,
            cx,
        ));
        // DBeaver's SQLEditorContributor adds the SQL editor navigation commands to the
        // Navigate menu: previous/next query and the matching-bracket pair.
        if let Some(query_index) = self.active_query
            && self
                .queries
                .get(query_index)
                .is_some_and(|tab| tab.routine.is_none() && tab.view.is_none())
        {
            items.push(Self::app_separator());
            items.push(self.app_item(
                t!("menu.navigate.query_next").to_string(),
                Some("icons/arrow-down.svg"),
                self.command_shortcut_label("query.query_next", os),
                true,
                cx.listener(move |this, _event, window, cx| {
                    this.jump_query_statement(query_index, true, window, cx);
                }),
            ));
            items.push(self.app_item(
                t!("menu.navigate.query_prev").to_string(),
                Some("icons/arrow-up.svg"),
                self.command_shortcut_label("query.query_prev", os),
                true,
                cx.listener(move |this, _event, window, cx| {
                    this.jump_query_statement(query_index, false, window, cx);
                }),
            ));
            items.push(Self::app_separator());
            items.push(self.app_item(
                t!("menu.navigate.goto_matching_bracket").to_string(),
                Some("icons/locate.svg"),
                self.command_shortcut_label("query.goto_matching_bracket", os),
                true,
                cx.listener(move |this, _event, window, cx| {
                    this.jump_matching_bracket(query_index, false, window, cx);
                }),
            ));
            items.push(self.app_item(
                t!("menu.navigate.select_to_matching_bracket").to_string(),
                Some("icons/locate.svg"),
                self.command_shortcut_label("query.select_to_matching_bracket", os),
                true,
                cx.listener(move |this, _event, window, cx| {
                    this.jump_matching_bracket(query_index, true, window, cx);
                }),
            ));
        }
        items
    }

    // ---- Search ---------------------------------------------------------------------------

    fn search_menu_items(&self, cx: &mut Context<'_, Self>) -> Vec<PopupMenuItem> {
        let os = cx.platform_info().os;
        vec![
            self.app_item(
                t!("menu.search.palette").to_string(),
                Some("icons/locate.svg"),
                self.command_shortcut_label("general.palette", os),
                true,
                cx.listener(|this, _event, _window, cx| this.open_command_palette(cx)),
            ),
            Self::app_separator(),
            self.app_item(
                t!("menu.search.search").to_string(),
                Some("icons/search.svg"),
                self.command_shortcut_label("general.search", os),
                true,
                cx.listener(|this, _event, _window, cx| this.start_metadata_search(cx)),
            ),
            Self::app_separator(),
            self.app_item(
                t!("menu.search.metadata").to_string(),
                Some("icons/database.svg"),
                None,
                true,
                cx.listener(|this, _event, _window, cx| this.start_metadata_search(cx)),
            ),
        ]
    }

    // ---- SQL Editor -----------------------------------------------------------------------

    fn sql_editor_menu_items(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Vec<PopupMenuItem> {
        let os = cx.platform_info().os;
        let query = self.active_query.and_then(|i| self.queries.get(i));
        let is_sql = query.is_some_and(|tab| tab.routine.is_none() && tab.view.is_none());
        let running = query.is_some_and(|tab| tab.running);
        let has_connection = query.is_some_and(|tab| {
            tab.batch.is_some()
                || tab
                    .connection_index
                    .and_then(|index| self.connection_arc(index))
                    .is_some()
        });
        let run_enabled = is_sql && has_connection && !running;
        let mut items = Vec::new();

        items.push(self.app_item(
            t!("menu.sql_editor.open").to_string(),
            Some("icons/script.svg"),
            None,
            true,
            cx.listener(|this, _event, _window, cx| this.open_new_query(cx)),
        ));
        items.push(self.app_item(
            t!("menu.sql_editor.recent").to_string(),
            Some("icons/sql_script_recent.svg"),
            None,
            !self.query_files.is_empty(),
            cx.listener(|this, _event, _window, cx| {
                if let Some(index) = this.query_files.len().checked_sub(1) {
                    this.open_saved_query(index, cx);
                }
            }),
        ));
        items.push(self.app_item(
            t!("menu.sql_editor.create").to_string(),
            Some("icons/sql_script_create.svg"),
            None,
            true,
            cx.listener(|this, _event, _window, cx| this.open_new_query(cx)),
        ));
        items.push(self.app_item(
            t!("menu.sql_editor.console").to_string(),
            Some("icons/sql_console.svg"),
            None,
            true,
            cx.listener(|this, _event, _window, cx| this.open_new_query(cx)),
        ));

        if is_sql {
            items.push(Self::app_separator());
            items.push(self.app_item(
                t!("query.run_statement").to_string(),
                Some("icons/sql_exec.svg"),
                self.command_shortcut_label("query.run_selected", os),
                run_enabled,
                cx.listener(|this, _event, _window, cx| {
                    this.run_query(RunScope::SelectionOrStatement, cx)
                }),
            ));
            items.push(self.app_item(
                t!("query.run_statement_new_tab").to_string(),
                Some("icons/sql_exec_new.svg"),
                self.command_shortcut_label("query.run_new_tab", os),
                run_enabled,
                cx.listener(|this, _event, _window, cx| {
                    this.run_query_new_tab(RunScope::SelectionOrStatement, cx)
                }),
            ));
            items.push(self.app_item(
                t!("query.run_script").to_string(),
                Some("icons/sql_script_exec.svg"),
                self.command_shortcut_label("query.run_script", os),
                run_enabled,
                cx.listener(|this, _event, _window, cx| this.run_query(RunScope::All, cx)),
            ));
            items.push(self.app_item(
                t!("query.run_script_new_tab").to_string(),
                Some("icons/sql_script_exec_new.svg"),
                self.command_shortcut_label("query.run_script_new_tab", os),
                run_enabled,
                cx.listener(|this, _event, _window, cx| this.run_script_new_tab(cx)),
            ));
            items.push(self.app_item(
                t!("query.run_script_from_position").to_string(),
                Some("icons/sql_script_exec.svg"),
                self.command_shortcut_label("query.run_script_from_position", os),
                run_enabled,
                cx.listener(|this, _event, _window, cx| this.run_script_from_position(cx)),
            ));
            items.push(self.app_item(
                t!("menu.sql_editor.cancel_query").to_string(),
                Some("icons/sql_cancel.svg"),
                None,
                running,
                cx.listener(|this, _event, _window, cx| this.stop_query(cx)),
            ));
            items.push(self.app_item(
                t!("query.run_count").to_string(),
                Some("icons/compile.svg"),
                self.command_shortcut_label("query.run_count", os),
                run_enabled,
                cx.listener(|this, _event, _window, cx| this.run_query_count(cx)),
            ));
            items.push(self.app_item(
                t!("query.run_expression").to_string(),
                Some("icons/sql_exec.svg"),
                self.command_shortcut_label("query.run_expression", os),
                run_enabled,
                cx.listener(|this, _event, _window, cx| this.run_query_expression(cx)),
            ));
            items.push(Self::app_separator());
            items.push(self.app_item(
                t!("query.explain").to_string(),
                Some("icons/sql_plan.svg"),
                self.command_shortcut_label("query.explain", os),
                run_enabled,
                cx.listener(|this, _event, _window, cx| this.explain_query(cx)),
            ));
            items.push(Self::app_separator());
            items.push(self.app_item(
                t!("menu.sql_editor.save_file").to_string(),
                Some("icons/save.svg"),
                self.command_shortcut_label("query.save", os),
                true,
                cx.listener(|this, _event, window, cx| this.begin_save_query(window, cx)),
            ));
            items.push(self.app_item(
                t!("menu.sql_editor.assist_templates").to_string(),
                Some("icons/script.svg"),
                self.command_shortcut_label("query.assist_templates", os),
                true,
                cx.listener(|this, _event, window, cx| {
                    if let Some(index) = this.active_query
                        && let Some(editor) = this.ensure_query_editor(index, cx)
                    {
                        editor.update(cx, |editor, cx| {
                            editor.show_template_completions(window, cx);
                        });
                    }
                }),
            ));
            items.push(self.app_submenu(
                t!("menu.sql_editor.layout").to_string(),
                Some("icons/maximize.svg"),
                vec![
                    self.app_item(
                        t!("query.context.toggle_result_panel").to_string(),
                        Some("icons/panel-right.svg"),
                        self.command_shortcut_label("query.toggle_result_panel", os),
                        true,
                        cx.listener(|this, _event, _window, cx| {
                            if let Some(index) = this.active_query {
                                this.toggle_query_result_panel(index, cx);
                            }
                        }),
                    ),
                    self.app_item(
                        t!("menu.sql_editor.maximize_result").to_string(),
                        Some("icons/maximize.svg"),
                        self.command_shortcut_label("query.maximize_result_panel", os),
                        true,
                        cx.listener(|this, _event, _window, cx| {
                            if let Some(index) = this.active_query {
                                this.toggle_query_result_maximize(index, cx);
                            }
                        }),
                    ),
                ],
                window,
                cx,
            ));
            items.push(self.app_submenu(
                t!("query.context.panels").to_string(),
                Some("icons/page_output.svg"),
                vec![
                    self.app_item(
                        t!("query.panel.output").to_string(),
                        Some("icons/page_output.svg"),
                        self.command_shortcut_label("query.show_output", os),
                        true,
                        cx.listener(|this, _event, _window, cx| {
                            if let Some(index) = this.active_query {
                                this.toggle_sql_extra_panel(index, SqlExtraPanel::Output, cx);
                            }
                        }),
                    ),
                    self.app_item(
                        t!("query.panel.execution_log").to_string(),
                        Some("icons/page_error.svg"),
                        self.command_shortcut_label("query.show_execution_log", os),
                        true,
                        cx.listener(|this, _event, _window, cx| {
                            if let Some(index) = this.active_query {
                                this.toggle_sql_extra_panel(index, SqlExtraPanel::ExecutionLog, cx);
                            }
                        }),
                    ),
                    self.app_item(
                        t!("query.panel.variables").to_string(),
                        Some("icons/variable.svg"),
                        self.command_shortcut_label("query.show_variables", os),
                        true,
                        cx.listener(|this, _event, _window, cx| {
                            if let Some(index) = this.active_query {
                                this.toggle_sql_extra_panel(index, SqlExtraPanel::Variables, cx);
                            }
                        }),
                    ),
                    self.app_item(
                        t!("query.panel.outline").to_string(),
                        Some("icons/toggle_outline.svg"),
                        self.command_shortcut_label("query.show_outline", os),
                        true,
                        cx.listener(|this, _event, _window, cx| {
                            if let Some(index) = this.active_query {
                                this.toggle_sql_extra_panel(index, SqlExtraPanel::Outline, cx);
                            }
                        }),
                    ),
                ],
                window,
                cx,
            ));
        }

        // Context submenu (DBeaver's SQL Editor → Context): switch the active connection / schema
        // for this query tab straight from the menu, plus refresh the page.
        if let Some(index) = self.active_query {
            let tab = self.queries.get(index);
            let connection_index = tab.and_then(|tab| tab.connection_index);
            let database = tab.and_then(|tab| tab.database.clone());
            let schema = tab.and_then(|tab| tab.schema.clone());
            let schema_supported = connection_index
                .is_some_and(|index| self.driver_supports(index, DriverCapability::Schemas));
            let mut context = Vec::new();
            let mut connections = Vec::new();
            let selected_connection = connection_index.map(|value| value.to_string());
            for (value, label) in self.query_connection_options() {
                let checked = selected_connection.as_deref() == Some(value.as_str());
                connections.push(self.app_check_item(
                    label,
                    checked,
                    true,
                    cx.listener(move |this, _event, _window, cx| {
                        this.query_connection_selected(&value, cx)
                    }),
                ));
            }
            context.push(self.app_submenu(
                t!("menu.sql_editor.context.connection").to_string(),
                Some("icons/connection.svg"),
                connections,
                window,
                cx,
            ));
            if schema_supported {
                if let (Some(connection), Some(database)) = (connection_index, database.clone()) {
                    let mut schemas = Vec::new();
                    for name in self.query_schema_options(connection, &database) {
                        let checked = schema.as_deref() == Some(name.as_str());
                        let value = name.clone();
                        schemas.push(self.app_check_item(
                            name,
                            checked,
                            true,
                            cx.listener(move |this, _event, _window, cx| {
                                this.query_schema_selected(&value, cx)
                            }),
                        ));
                    }
                    if schemas.is_empty() {
                        schemas.push(
                            PopupMenuItem::new(t!("common.empty").to_string()).disabled(true),
                        );
                    }
                    context.push(self.app_submenu(
                        t!("menu.sql_editor.context.schema").to_string(),
                        Some("icons/database.svg"),
                        schemas,
                        window,
                        cx,
                    ));
                }
            } else if let Some(connection) = connection_index {
                let mut databases = Vec::new();
                for (value, label) in self.query_database_options(connection) {
                    let checked = database.as_deref() == Some(value.as_str());
                    databases.push(self.app_check_item(
                        label,
                        checked,
                        true,
                        cx.listener(move |this, _event, _window, cx| {
                            this.query_database_selected(&value, cx)
                        }),
                    ));
                }
                if databases.is_empty() {
                    databases
                        .push(PopupMenuItem::new(t!("common.empty").to_string()).disabled(true));
                }
                context.push(self.app_submenu(
                    t!("menu.sql_editor.context.database").to_string(),
                    Some("icons/database.svg"),
                    databases,
                    window,
                    cx,
                ));
            }
            context.push(Self::app_separator());
            context.push(self.app_item(
                t!("menu.sql_editor.context.refresh").to_string(),
                Some("icons/refresh.svg"),
                None,
                connection_index.is_some(),
                cx.listener(|this, _event, _window, cx| this.refresh_current_page(cx)),
            ));
            items.push(Self::app_separator());
            items.push(self.app_submenu(
                t!("menu.sql_editor.context").to_string(),
                Some("icons/connection.svg"),
                context,
                window,
                cx,
            ));
        }
        items
    }

    // ---- Database -------------------------------------------------------------------------

    fn database_menu_items(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Vec<PopupMenuItem> {
        let selected_connections = self.toolbar_connection_indexes(cx);
        let can_connect = selected_connections.iter().any(|&index| {
            matches!(
                self.connections.get(index).map(|node| &node.status),
                Some(ConnectionStatus::Disconnected)
            )
        });
        let can_reconnect = selected_connections.iter().any(|&index| {
            matches!(
                self.connections.get(index).map(|node| &node.status),
                Some(ConnectionStatus::Connected(_))
            )
        });
        let can_disconnect = selected_connections.iter().any(|&index| {
            matches!(
                self.connections.get(index).map(|node| &node.status),
                Some(ConnectionStatus::Connected(_)) | Some(ConnectionStatus::Connecting)
            )
        });
        let has_live = !selected_connections.is_empty();
        let readonly = selected_connections
            .first()
            .and_then(|&index| {
                self.connections
                    .get(index)
                    .map(|node| node.profile.settings.read_only)
            })
            .unwrap_or(false);
        let (tx_supported, tx_manual, tx_open, tx_busy) = match self.active_query {
            Some(index) => self.tx_state(index),
            None => self.tx_state_without_query(cx),
        };
        let query_running = self
            .active_query
            .and_then(|index| self.queries.get(index))
            .is_some_and(|query| query.running);
        let tx_ready = tx_open && !tx_busy && !query_running;
        let tx_mode_enabled = tx_supported && !tx_open;

        let mut items = Vec::new();
        items.push(self.app_item(
            t!("menu.database.new_connection").to_string(),
            Some("icons/new_connection.svg"),
            None,
            true,
            cx.listener(|this, _event, _window, cx| this.start_new_connection(cx)),
        ));
        items.push(Self::app_separator());
        items.push(self.app_item(
            t!("main.connect").to_string(),
            Some("icons/connection.svg"),
            None,
            can_connect,
            cx.listener(|this, _event, _window, cx| this.toolbar_connect(cx)),
        ));
        items.push(self.app_item(
            t!("main.reconnect").to_string(),
            Some("icons/refresh.svg"),
            None,
            can_reconnect,
            cx.listener(|this, _event, _window, cx| this.toolbar_reconnect(cx)),
        ));
        items.push(self.app_item(
            t!("main.disconnect").to_string(),
            Some("icons/cross.svg"),
            None,
            can_disconnect,
            cx.listener(|this, _event, _window, cx| this.toolbar_disconnect(cx)),
        ));
        items.push(
            self.app_item(
                t!("menu.disconnect_all").to_string(),
                None,
                None,
                self.connections
                    .iter()
                    .any(|node| matches!(node.status, ConnectionStatus::Connected(_))),
                cx.listener(|this, _event, _window, cx| this.disconnect_all_connections(cx)),
            ),
        );
        items.push(self.app_item(
            t!("menu.database.disconnect_others").to_string(),
            None,
            None,
            has_live
                && self.connections.iter().enumerate().any(|(index, node)| {
                    !selected_connections.contains(&index)
                        && matches!(node.status, ConnectionStatus::Connected(_))
                }),
            cx.listener(|this, _event, _window, cx| this.disconnect_other_connections(cx)),
        ));
        items.push(Self::app_separator());
        items.push(self.app_item(
            t!("tx.commit").to_string(),
            Some("icons/sql_commit.svg"),
            None,
            tx_ready,
            cx.listener(|this, _event, _window, cx| this.tx_commit(cx)),
        ));
        items.push(self.app_item(
            t!("tx.rollback").to_string(),
            Some("icons/sql_rollback.svg"),
            None,
            tx_ready,
            cx.listener(|this, _event, _window, cx| this.tx_rollback(cx)),
        ));
        let mut txn_mode = Vec::new();
        txn_mode.push(self.app_check_item(
            t!("tx.mode_auto").to_string(),
            !tx_manual,
            tx_mode_enabled,
            cx.listener(|this, _event, _window, cx| {
                if this.menu_tx_manual(cx) {
                    this.tx_toggle_mode(cx);
                }
            }),
        ));
        txn_mode.push(self.app_check_item(
            t!("tx.mode_manual").to_string(),
            tx_manual,
            tx_mode_enabled,
            cx.listener(|this, _event, _window, cx| {
                if !this.menu_tx_manual(cx) {
                    this.tx_toggle_mode(cx);
                }
            }),
        ));
        items.push(self.app_submenu(
            t!("menu.database.transaction_mode").to_string(),
            Some("icons/txn_auto.svg"),
            txn_mode,
            window,
            cx,
        ));
        items.push(self.app_item(
            t!("menu.database.transaction_log").to_string(),
            Some("icons/txn_log.svg"),
            None,
            true,
            cx.listener(|this, _event, _window, cx| this.select_main_tab(MainTab::History, cx)),
        ));
        items.push(self.app_check_item(
            t!("menu.database.readonly").to_string(),
            readonly,
            has_live,
            cx.listener(|this, _event, _window, cx| this.toggle_connection_readonly(cx)),
        ));
        items
    }

    // ---- Window ---------------------------------------------------------------------------

    fn window_menu_items(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Vec<PopupMenuItem> {
        let os = cx.platform_info().os;
        let mut items = Vec::new();
        items.push(self.app_check_item(
            t!("menu.window.database_navigator").to_string(),
            self.sidebar_open,
            true,
            cx.listener(|this, _event, _window, cx| {
                this.sidebar_open = !this.sidebar_open;
                cx.notify();
            }),
        ));
        items.push(self.app_check_item(
            t!("menu.window.info_pane").to_string(),
            self.info_open,
            true,
            cx.listener(|this, _event, _window, cx| {
                let open = !this.info_open;
                this.set_info_open(open, cx);
            }),
        ));
        items.push(Self::app_separator());
        let mut navigation = Vec::new();
        navigation.push(self.app_item(
            t!("menu.next_tab").to_string(),
            None,
            self.command_shortcut_label("general.next_tab", os),
            true,
            cx.listener(|this, _event, _window, cx| this.cycle_tab(1, cx)),
        ));
        navigation.push(self.app_item(
            t!("menu.prev_tab").to_string(),
            None,
            self.command_shortcut_label("general.prev_tab", os),
            true,
            cx.listener(|this, _event, _window, cx| this.cycle_tab(-1, cx)),
        ));
        navigation.push(Self::app_separator());
        navigation.push(self.app_item(
            t!("tab.close").to_string(),
            None,
            self.command_shortcut_label("general.close_tab", os),
            self.current_tab(cx).is_some(),
            cx.listener(|this, _event, _window, cx| this.close_active_tab(cx)),
        ));
        navigation.push(self.app_item(
            t!("tab.close_all").to_string(),
            None,
            self.command_shortcut_label("general.close_all_tabs", os),
            !self.ordered_tabs(cx).is_empty(),
            cx.listener(|this, _event, _window, cx| this.close_all_tabs(cx)),
        ));
        items.push(self.app_submenu(
            t!("menu.window.navigation").to_string(),
            Some("icons/tab-next.svg"),
            navigation,
            window,
            cx,
        ));
        items.push(Self::app_separator());
        items.push(self.app_item(
            t!("menu.window.preferences").to_string(),
            Some("icons/settings.svg"),
            None,
            true,
            cx.listener(|this, _event, _window, cx| this.open_options(cx)),
        ));
        items
    }

    // ---- Help -----------------------------------------------------------------------------

    fn help_menu_items(&self, cx: &mut Context<'_, Self>) -> Vec<PopupMenuItem> {
        vec![
            self.app_item(
                t!("menu.help.check_update").to_string(),
                Some("icons/update.svg"),
                None,
                true,
                cx.listener(|this, _event, _window, cx| this.check_for_updates(cx)),
            ),
            Self::app_separator(),
            self.app_item(
                t!("menu.about").to_string(),
                None,
                None,
                true,
                cx.listener(|this, _event, _window, cx| this.open_about(cx)),
            ),
            self.app_item(
                t!("menu.help.help").to_string(),
                Some("icons/info.svg"),
                None,
                true,
                |_, _, cx| cx.open_url(super::toolbar::REPO_URL),
            ),
        ]
    }

    // ---- menu helpers needing AppView state ------------------------------------------------

    fn active_grid_grid(&self, _cx: &App) -> Option<Entity<GridView>> {
        self.active_grid
            .and_then(|index| self.grids.get(index))
            .cloned()
    }

    fn active_grid_menu_state(&self, cx: &App) -> Option<GridMenuState> {
        let grid = self.active_grid_grid(cx)?;
        let state = grid.read(cx);
        let key_value = state.is_key_page();
        let editable = state.state.editable && !key_value;
        let has_selection = state.state.selection.is_some();
        let dirty = state.has_pending_edits() || !state.state.document_edits.is_empty();
        Some(GridMenuState {
            grid,
            editable,
            key_value,
            has_selection,
            dirty,
        })
    }

    /// The title of one open tab for the 最近编辑器 submenu.
    fn tab_menu_title(&self, target: TabTarget, cx: &App) -> String {
        let bare = |name: &str| name.rsplit('.').next().unwrap_or(name).to_string();
        match target {
            TabTarget::Query(index) => {
                let Some(tab) = self.queries.get(index) else {
                    return String::new();
                };
                if let Some(name) = &tab.name {
                    return name.clone();
                }
                if let Some(of) = &tab.routine {
                    return bare(&of.name);
                }
                if let Some(of) = &tab.view {
                    return bare(&of.name);
                }
                if let Some(batch) = &tab.batch {
                    return format!("{} · {}", t!("query.batch.title"), batch.group_name);
                }
                format!("{} - {}", t!("query.untitled"), t!("common.query"))
            }
            TabTarget::Grid(index) => self
                .grids
                .get(index)
                .map(|grid| bare(&grid.read(cx).state.table))
                .unwrap_or_default(),
            TabTarget::Design(index) => self
                .designs
                .get(index)
                .map(|design| {
                    let design = design.read(cx);
                    if design.is_new && design.table.is_empty() {
                        t!("object.new_table").to_string()
                    } else {
                        bare(&design.table)
                    }
                })
                .unwrap_or_default(),
        }
    }

    /// Save the active tab's document (query file, designer table, routine/view or data grid).
    fn menu_save_active(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if let Some(index) = self.active_query {
            let (is_routine, is_view) = self
                .queries
                .get(index)
                .map(|tab| (tab.routine.is_some(), tab.view.is_some()))
                .unwrap_or((false, false));
            if is_routine {
                self.save_routine(cx);
            } else if is_view {
                self.save_view(cx);
            } else {
                self.begin_save_query(window, cx);
            }
            return;
        }
        if let Some(index) = self.active_design
            && let Some(design) = self.designs.get(index).cloned()
        {
            cx.defer(move |cx| {
                design.update(cx, |design, cx| design.save(cx));
            });
            return;
        }
        if let Some(grid) = self.active_grid_grid(cx) {
            cx.defer(move |cx| {
                grid.update(cx, |grid, cx| grid.save_grid(cx));
            });
        }
    }

    fn menu_save_all(&mut self, cx: &mut Context<'_, Self>) {
        let candidates: Vec<(usize, std::path::PathBuf)> = self
            .queries
            .iter()
            .enumerate()
            .filter_map(|(index, tab)| {
                let path = tab.saved_path.clone()?;
                (tab.is_dirty() && path.exists()).then_some((index, path))
            })
            .collect();
        for (index, path) in candidates {
            self.save_query_in_place(index, path, cx);
        }
        if let Some(grid) = self.active_grid_grid(cx) {
            let dirty = {
                let grid = grid.read(cx);
                grid.state.editable
                    && (grid.has_pending_edits() || !grid.state.document_edits.is_empty())
            };
            if dirty {
                cx.defer(move |cx| {
                    grid.update(cx, |grid, cx| grid.save_grid(cx));
                });
            }
        }
    }

    fn menu_save_active_as(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(index) = self.active_query else {
            return;
        };
        if let Some(tab) = self.queries.get_mut(index) {
            tab.saved_path = None;
        }
        self.begin_save_query(window, cx);
    }

    fn menu_import_active(&mut self, cx: &mut Context<'_, Self>) {
        let Some(grid) = self.active_grid_grid(cx) else {
            return;
        };
        cx.defer(move |cx| {
            grid.update(cx, |grid, cx| grid.open_grid_import(cx));
        });
    }

    fn menu_export_active(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(index) = self.active_query
            && self
                .queries
                .get(index)
                .is_some_and(|tab| tab.has_result_grid())
        {
            self.open_query_export_choice(index, cx);
            return;
        }
        let Some(grid) = self.active_grid_grid(cx) else {
            return;
        };
        cx.defer(move |cx| {
            grid.update(cx, |grid, cx| grid.open_grid_export(cx));
        });
    }

    fn menu_open_properties(&mut self, cx: &mut Context<'_, Self>) {
        let Some(grid) = self.active_grid_grid(cx) else {
            return;
        };
        let grid_id = grid.read(cx).state.id;
        self.set_grid_sub_tab(grid_id, GridSubTab::Properties, cx);
    }

    /// Whether the active context is in manual-commit mode.
    fn menu_tx_manual(&self, cx: &App) -> bool {
        match self.active_query {
            Some(index) => self.tx_state(index).1,
            None => self.tx_state_without_query(cx).1,
        }
    }

    pub(super) fn toggle_connection_readonly(&mut self, cx: &mut Context<'_, Self>) {
        let Some(index) = self.toolbar_connection_indexes(cx).into_iter().next() else {
            return;
        };
        if self.connection_has_unsaved(index, cx) {
            self.unsaved_confirm = Some(PendingAction::ToggleReadOnly { index });
            cx.notify();
            return;
        }
        self.toggle_connection_readonly_now(index, cx);
    }

    /// Flip read-only and reset the live session (the deferred half once unsaved changes are
    /// confirmed discarded).
    pub(super) fn toggle_connection_readonly_now(
        &mut self,
        index: usize,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(node) = self.connections.get_mut(index) else {
            return;
        };
        node.profile.settings.read_only = !node.profile.settings.read_only;
        self.persist_profiles(cx);
        let connected = matches!(
            self.connections.get(index).map(|node| &node.status),
            Some(ConnectionStatus::Connected(_))
        );
        if connected {
            self.toast(
                ToastKind::Info,
                t!("connection.session_reset").to_string(),
                cx,
            );
            self.disconnect(index, cx);
            self.connect(index, cx);
        }
        cx.notify();
    }

    fn disconnect_other_connections(&mut self, cx: &mut Context<'_, Self>) {
        let selected = self.toolbar_connection_indexes(cx);
        let indexes: Vec<usize> = self
            .connections
            .iter()
            .enumerate()
            .filter(|(index, node)| {
                !selected.contains(index)
                    && matches!(
                        node.status,
                        ConnectionStatus::Connected(_) | ConnectionStatus::Connecting
                    )
            })
            .map(|(index, _)| index)
            .collect();
        if indexes.is_empty() {
            return;
        }
        if indexes
            .iter()
            .any(|&index| self.connection_has_unsaved(index, cx))
        {
            self.unsaved_confirm = Some(PendingAction::DisconnectMany { indexes });
            cx.notify();
            return;
        }
        self.disconnect_many(indexes, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn top_level_menus_follow_dbeavers_workbench_order() {
        let keys: Vec<&str> = AppMenu::ALL.iter().map(|menu| menu.label_key()).collect();
        assert_eq!(
            keys,
            vec![
                "menu.file",
                "menu.edit",
                "menu.navigate",
                "menu.search",
                "menu.sql_editor",
                "menu.database",
                "menu.window",
                "menu.help",
            ]
        );
        for (index, menu) in AppMenu::ALL.iter().enumerate() {
            assert_eq!(menu.index(), index);
        }
    }
}
