use super::*;
use gpui::Focusable as _;

/// Width of one titlebar icon button (theme / repository / settings).
const TITLEBAR_ICON_BUTTON: f32 = 34.0;
/// Width of the theme dropdown panel, used to right-align it under its button.
const THEME_MENU_WIDTH: f32 = 168.0;
/// The project's public repository, opened by the 关于 page's repository link.
pub(super) const REPO_URL: &str = "https://gitee.com/yunluo/dbear";

/// The visual state of one main-toolbar button: `active` fills it with the brand tint, `enabled`
/// greys it out, and `caret` appends the dropdown chevron.
#[derive(Clone, Copy)]
pub(super) struct MainButtonState {
    pub(super) active: bool,
    pub(super) enabled: bool,
    pub(super) caret: bool,
}

impl AppView {
    /// The window titlebar: the draggable app identity on the left and, on the right, the theme
    /// picker and the settings button, followed by the min/max/close controls.
    ///
    /// The old File/View/Tools/Help menu bar used to sit below this; it was removed and its only
    /// working item (Tools → Options) now lives on the settings button.
    pub(super) fn render_titlebar(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        let anchor = self.theme_menu_anchor.clone();
        let actions = div()
            .flex()
            .flex_row()
            .items_center()
            .h_full()
            // The theme button is this row's first child; remember its bounds so the dropdown
            // can be anchored under its right edge.
            .on_children_prepainted(move |bounds, _window, _cx| {
                if let Some(bounds) = bounds.first() {
                    *anchor.borrow_mut() = Point::new(bounds.left(), bounds.bottom());
                }
            })
            .child(self.titlebar_theme_button(theme, cx))
            .child(titlebar_icon_button(
                "titlebar-settings",
                "icons/gear.svg",
                theme,
                cx.listener(|this, _event, _window, cx| this.open_options(cx)),
            ));
        let weak = cx.weak_entity();

        ui::title_bar(theme)
            .child(ui::bar_title(t!("app.title").to_string(), theme))
            .child(ui::action_cluster(actions))
            .on_close_window(move |_event, window, cx| {
                if let Some(app) = weak.upgrade() {
                    app.update(cx, |app, cx| app.request_quit(window, cx));
                } else {
                    window.remove_window();
                }
            })
    }

    /// The titlebar theme button; its icon mirrors the current setting (monitor / sun / moon).
    fn titlebar_theme_button(&self, theme: Theme, cx: &mut Context<'_, Self>) -> impl IntoElement {
        div()
            .id("titlebar-theme")
            .flex()
            .items_center()
            .justify_center()
            .w(px(TITLEBAR_ICON_BUTTON))
            .h_full()
            .cursor_pointer()
            .hover(move |style| style.bg(rgb(theme.button_hover_bg)))
            .when(self.theme_menu_open, move |style| {
                style.bg(rgb(theme.button_hover_bg))
            })
            .on_click(cx.listener(|this, _event, _window, cx| {
                this.theme_menu_open = !this.theme_menu_open;
                this.connect_menu_open = false;
                cx.notify();
            }))
            .child(
                svg()
                    .path(theme_setting_icon(self.theme_setting))
                    .w(px(16.0))
                    .h(px(16.0))
                    .flex_none()
                    .text_color(rgb(theme.text_muted)),
            )
    }

    /// The theme dropdown: 跟随系统 / 亮色模式 / 暗黑模式, with a check on the active setting.
    pub(super) fn render_theme_menu(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        let anchor = *self.theme_menu_anchor.borrow();
        // Right-align the panel under its button, clamped so it never leaves the window.
        let left = (anchor.x - (px(THEME_MENU_WIDTH) - px(TITLEBAR_ICON_BUTTON))).max(px(4.0));

        let items = div()
            .flex()
            .flex_col()
            .w(px(THEME_MENU_WIDTH))
            .p_0p5()
            .child(self.theme_menu_item(
                "theme-menu-system",
                ThemeSetting::System,
                "icons/monitor.svg",
                t!("theme.follow_system").to_string(),
                cx,
            ))
            .child(self.theme_menu_item(
                "theme-menu-light",
                ThemeSetting::Light,
                "icons/sun.svg",
                t!("theme.light_mode").to_string(),
                cx,
            ))
            .child(self.theme_menu_item(
                "theme-menu-dark",
                ThemeSetting::Dark,
                "icons/moon.svg",
                t!("theme.dark_mode").to_string(),
                cx,
            ));

        ui::popup_panel(theme)
            .left(left)
            .top(anchor.y + px(4.0))
            .on_mouse_down_out(cx.listener(|this, _event, _window, cx| {
                this.theme_menu_open = false;
                cx.notify();
            }))
            .child(items)
    }

    /// One row of the theme dropdown: icon, label, and a check mark that stays invisible when the
    /// row is not the active setting, so rows never shift.
    fn theme_menu_item(
        &self,
        id: &'static str,
        setting: ThemeSetting,
        icon: &'static str,
        label: String,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let selected = self.theme_setting == setting;
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .w_full()
            .h(px(28.0))
            .px_2()
            .rounded_sm()
            .text_size(px(12.5))
            .cursor_pointer()
            .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
            .on_click(cx.listener(move |this, _event, _window, cx| {
                this.theme_menu_open = false;
                this.set_theme(setting, cx);
                cx.notify();
            }))
            .child(
                svg()
                    .path(icon)
                    .w(px(15.0))
                    .h(px(15.0))
                    .flex_none()
                    .text_color(rgb(theme.text_muted)),
            )
            .child(div().flex_1().child(label))
            .child(
                svg()
                    .path("icons/check.svg")
                    .w(px(14.0))
                    .h(px(14.0))
                    .flex_none()
                    .text_color(rgb(theme.brand))
                    .opacity(if selected { 1.0 } else { 0.0 }),
            )
    }

    pub(super) fn render_main_toolbar(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        let anchor = self.connect_menu_anchor.clone();
        let separator_height = self.main_toolbar_separator_height();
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

        // DBeaver's transaction group mirrors the active query tab's manual-commit session. With
        // no query tab active it falls back to the context connection's manual default, so the
        // toggle also works from a data-grid or object tab.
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
        let mode_label = if tx_manual {
            t!("tx.mode_manual").to_string()
        } else {
            t!("tx.mode_auto").to_string()
        };
        let (connection_label, database_label) = self.toolbar_scope_labels(cx);

        // The connection/schema selectors follow the active SQL editor: DBeaver's DataSource
        // Selector only lets editors that adapt IDataSourceContainerUpdate switch.
        let query_scope = self
            .active_query
            .and_then(|index| self.queries.get(index))
            .filter(|tab| tab.batch.is_none());
        let scope_connection = query_scope.and_then(|tab| tab.connection_index);
        let scope_supports_schemas = scope_connection
            .is_some_and(|index| self.driver_supports(index, DriverCapability::Schemas));
        let can_pick_connection = query_scope.is_some();
        let can_pick_second = query_scope.is_some()
            && scope_connection.is_some()
            && if scope_supports_schemas {
                query_scope.is_some_and(|tab| tab.database.is_some())
            } else {
                true
            };
        let scope_kind = if scope_supports_schemas {
            ScopePopupKind::Schema
        } else {
            ScopePopupKind::Database
        };
        let scope_tooltip = if scope_supports_schemas {
            t!("main.scope_schema_tip").to_string()
        } else {
            t!("main.scope_database_tip").to_string()
        };

        let readonly_connection = selected_connections.first().copied();
        let readonly_name = readonly_connection
            .and_then(|index| self.connections.get(index))
            .map(|node| node.profile.name.clone());
        let readonly_on = readonly_connection
            .and_then(|index| self.connections.get(index))
            .is_some_and(|node| node.profile.settings.read_only);
        let readonly_icon = if readonly_on {
            "icons/sql_readonly.svg"
        } else {
            "icons/tree_unlocked.svg"
        };
        let readonly_tooltip = match (&readonly_name, readonly_on) {
            (Some(name), true) => t!("main.readonly_make_writable", name = name).to_string(),
            (Some(name), false) => t!("main.readonly_make_readonly", name = name).to_string(),
            (None, _) => t!("main.readonly_connection").to_string(),
        };

        let mut bar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_0p5()
            .px_1()
            .h(px(self.main_toolbar_height()))
            .flex_none()
            .bg(rgb(theme.toolbar_bg))
            .border_b_1()
            .border_color(rgb(theme.border))
            // The first child is the New Connection button; remember where it sits so its engine
            // dropdown can be anchored under it.
            .on_children_prepainted(move |bounds, _window, _cx| {
                if let Some(bounds) = bounds.first() {
                    *anchor.borrow_mut() = Point::new(bounds.left(), bounds.bottom());
                }
            })
            .child(self.main_icon_button(
                "main-connect",
                "icons/new_connection.svg",
                t!("main.new_connection").to_string(),
                true,
                self.connect_menu_open,
                true,
                cx.listener(|this, _event, _window, cx| {
                    this.connect_menu_open = !this.connect_menu_open;
                    this.theme_menu_open = false;
                    this.import_submenu = false;
                    // A toolbar-initiated New Connection is never filed under a group.
                    this.connect_menu_group = None;
                    this.pending_group = None;
                    cx.notify();
                }),
            ))
            .child(main_separator(theme, separator_height))
            .child(self.main_icon_button(
                "main-connect-selected",
                "icons/connection.svg",
                t!("main.connect").to_string(),
                can_connect,
                false,
                false,
                cx.listener(|this, _event, _window, cx| this.toolbar_connect(cx)),
            ))
            .child(self.main_icon_button(
                "main-reconnect",
                "icons/refresh.svg",
                t!("main.reconnect").to_string(),
                can_reconnect,
                false,
                false,
                cx.listener(|this, _event, _window, cx| this.toolbar_reconnect(cx)),
            ))
            .child(self.main_icon_button(
                "main-disconnect",
                "icons/cross.svg",
                t!("main.disconnect").to_string(),
                can_disconnect,
                false,
                false,
                cx.listener(|this, _event, _window, cx| this.toolbar_disconnect(cx)),
            ))
            .child(main_separator(theme, separator_height))
            .child(self.main_button(
                "main-query",
                "icons/script.svg",
                "SQL".to_string(),
                MainButtonState {
                    active: false,
                    enabled: true,
                    caret: true,
                },
                cx.listener(|this, _event, _window, cx| this.open_new_query(cx)),
            ))
            .child(main_separator(theme, separator_height))
            .child(self.main_button(
                "main-commit",
                "icons/sql_commit.svg",
                t!("tx.commit").to_string(),
                MainButtonState {
                    active: false,
                    enabled: tx_ready,
                    caret: true,
                },
                cx.listener(|this, _event, _window, cx| this.tx_commit(cx)),
            ))
            .child(self.main_button(
                "main-rollback",
                "icons/sql_rollback.svg",
                t!("tx.rollback").to_string(),
                MainButtonState {
                    active: false,
                    enabled: tx_ready,
                    caret: true,
                },
                cx.listener(|this, _event, _window, cx| this.tx_rollback(cx)),
            ))
            .child(self.main_icon_button(
                "main-tx-mode",
                "icons/txn_auto.svg",
                mode_label,
                tx_mode_enabled,
                tx_manual,
                true,
                cx.listener(|this, _event, _window, cx| this.tx_toggle_mode(cx)),
            ))
            .child(self.toolbar_tx_monitor_box(cx))
            .child(self.main_icon_button(
                "main-tx-log",
                "icons/txn_log.svg",
                t!("menu.database.transaction_log").to_string(),
                true,
                false,
                true,
                cx.listener(|this, _event, _window, cx| this.select_main_tab(MainTab::History, cx)),
            ))
            .child(self.main_icon_button(
                "main-readonly",
                readonly_icon,
                readonly_tooltip,
                readonly_connection.is_some(),
                readonly_on,
                false,
                cx.listener(|this, _event, _window, cx| this.toggle_connection_readonly(cx)),
            ))
            .child(main_separator(theme, separator_height))
            .child(Self::anchored_toolbar_item(
                self.toolbar_connection_anchor.clone(),
                self.toolbar_scope_selector(
                    "main-scope-connection",
                    "icons/connection.svg",
                    connection_label,
                    t!("main.scope_connection_tip").to_string(),
                    can_pick_connection,
                    cx.listener(|this, _event, window, cx| {
                        this.open_scope_popup(ScopePopupKind::Connection, window, cx)
                    }),
                ),
            ))
            .child(Self::anchored_toolbar_item(
                self.toolbar_schema_anchor.clone(),
                self.toolbar_scope_selector(
                    "main-scope-database",
                    "icons/database.svg",
                    database_label,
                    scope_tooltip,
                    can_pick_second,
                    cx.listener(move |this, _event, window, cx| {
                        this.open_scope_popup(scope_kind, window, cx)
                    }),
                ),
            ))
            .child(main_separator(theme, separator_height));

        // The management pages (用户/查询/备份/同步/历史) ride at the end of the DBeaver-style
        // database toolbar as compact icon buttons; 对象浏览 lives in the navigator tree.
        for (tab, icon, label_key) in MAIN_TABS {
            let label = t!(label_key).to_string();
            bar = bar.child(self.render_main_tab(tab, icon, label, cx));
        }
        bar.child(self.main_icon_button(
            "main-search",
            "icons/search.svg",
            t!("search.title").to_string(),
            true,
            false,
            false,
            cx.listener(|this, _event, _window, cx| this.start_metadata_search(cx)),
        ))
    }

    /// The connection indices targeted by the toolbar's Connect/Reconnect/Disconnect buttons:
    /// the tree's selected connections, falling back to the active tab's connection.
    pub(super) fn toolbar_connection_indexes(&self, cx: &App) -> Vec<usize> {
        let selected = self.tree_selection_connection_indexes();
        if !selected.is_empty() {
            return selected;
        }
        if let Some(design) = self.active_design.and_then(|index| self.designs.get(index))
            && let Some(connection) = self.connection_index_of(&design.read(cx).connection)
        {
            return vec![connection];
        }
        if let Some(connection) = self
            .active_query
            .and_then(|index| self.queries.get(index))
            .and_then(|query| query.connection_index)
        {
            return vec![connection];
        }
        if let Some(grid) = self.active_grid.and_then(|index| self.grids.get(index))
            && let Some(connection) = self.connection_index_of(&grid.read(cx).state.connection)
        {
            return vec![connection];
        }
        if let Some(pane) = self.object_pane.as_ref() {
            return vec![pane.read(cx).connection_index];
        }
        Vec::new()
    }

    /// The active editor's connection and database (schema@database when a schema applies) for the
    /// toolbar's connection/schema selector fields.
    fn toolbar_scope_labels(&self, cx: &App) -> (Option<String>, Option<String>) {
        let mut connection_index = None;
        let mut database = None;
        let mut schema = None;
        if let Some(design) = self.active_design.and_then(|index| self.designs.get(index)) {
            let design = design.read(cx);
            connection_index = self.connection_index_of(&design.connection);
            database = Some(design.database.clone());
        } else if let Some(query) = self.active_query.and_then(|index| self.queries.get(index)) {
            connection_index = query.connection_index;
            database = query.database.clone();
            schema = query.schema.clone();
        } else if let Some(grid) = self.active_grid.and_then(|index| self.grids.get(index)) {
            let state = &grid.read(cx).state;
            connection_index = self.connection_index_of(&state.connection);
            database = Some(state.database.clone());
        }
        if connection_index.is_none() && database.is_none() {
            if let Some(pane) = self.object_pane.as_ref() {
                let pane = pane.read(cx);
                connection_index = Some(pane.connection_index);
                database = self.database_name(pane.connection_index, pane.database_index);
                schema = pane.schema.clone();
            }
        }
        if connection_index.is_none() && database.is_none() {
            connection_index = self.tree_selection_connection_indexes().first().copied();
        }
        let connection_label = connection_index
            .and_then(|index| self.connections.get(index))
            .map(|node| node.profile.name.clone());
        let database_label = match (schema.as_deref(), database.as_deref()) {
            (Some(schema), Some(database)) if !schema.is_empty() && !database.is_empty() => {
                Some(format!("{schema}@{database}"))
            }
            (Some(schema), None) if !schema.is_empty() => Some(schema.to_string()),
            (_, Some(database)) if !database.is_empty() => Some(database.to_string()),
            _ => None,
        };
        (connection_label, database_label)
    }

    pub(super) fn toolbar_connect(&mut self, cx: &mut Context<'_, Self>) {
        for index in self.toolbar_connection_indexes(cx) {
            if matches!(
                self.connections.get(index).map(|node| &node.status),
                Some(ConnectionStatus::Disconnected)
            ) {
                self.connect_interactive(index, cx);
            }
        }
    }

    pub(super) fn toolbar_disconnect(&mut self, cx: &mut Context<'_, Self>) {
        let indexes: Vec<usize> = self
            .toolbar_connection_indexes(cx)
            .into_iter()
            .filter(|&index| {
                matches!(
                    self.connections.get(index).map(|node| &node.status),
                    Some(ConnectionStatus::Connected(_)) | Some(ConnectionStatus::Connecting)
                )
            })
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

    pub(super) fn toolbar_reconnect(&mut self, cx: &mut Context<'_, Self>) {
        for index in self.toolbar_connection_indexes(cx) {
            match self.connections.get(index).map(|node| &node.status) {
                Some(ConnectionStatus::Connected(_)) => {
                    if self.connection_has_unsaved(index, cx) {
                        self.unsaved_confirm = Some(PendingAction::Disconnect { index });
                        cx.notify();
                        continue;
                    }
                    self.disconnect(index, cx);
                    self.connect_interactive(index, cx);
                }
                Some(ConnectionStatus::Disconnected) => self.connect_interactive(index, cx),
                _ => {}
            }
        }
    }

    /// Wrap a toolbar control so prepaint records its bottom-left corner, for anchoring a popup
    /// under it (the connection/schema selectors).
    fn anchored_toolbar_item(
        anchor: Rc<RefCell<Point<Pixels>>>,
        child: impl IntoElement,
    ) -> impl IntoElement {
        div()
            .flex()
            .flex_none()
            .on_children_prepainted(move |bounds, _window, _cx| {
                if let Some(first) = bounds.first() {
                    *anchor.borrow_mut() = Point::new(first.left(), first.bottom());
                }
            })
            .child(child)
    }

    /// The transaction monitor box (DBeaver's `TransactionMonitorToolbar.MonitorPanel`): a
    /// bordered, state-coloured box reading N/A / Auto / None / the modifying-statement count,
    /// whose tooltip carries statement totals and uptime, and whose click opens the query history.
    fn toolbar_tx_monitor_box(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let state = self.toolbar_tx_monitor(cx);
        let theme = self.theme;
        let height = self.main_toolbar_button_height();
        div()
            .id("main-tx-monitor")
            .flex()
            .items_center()
            .justify_center()
            .h(px(height))
            .w(px(80.0))
            .flex_none()
            .border_1()
            .border_color(rgb(theme.border))
            .bg(rgb(state.background))
            .text_size(px(12.0))
            .text_color(rgb(state.text_color))
            .cursor_pointer()
            .hover(move |style| style.border_color(rgb(theme.button_default_border)))
            .tooltip(ui::text_tooltip(state.tooltip))
            .on_click(
                cx.listener(|this, _event, _window, cx| this.select_main_tab(MainTab::History, cx)),
            )
            .child(state.text)
    }

    fn toolbar_tx_monitor(&self, cx: &App) -> ToolbarTxMonitor {
        let theme = self.theme;
        let has_context = match self.active_query {
            Some(index) => self.queries.get(index).is_some_and(|tab| {
                tab.batch.is_none()
                    && tab
                        .connection_index
                        .and_then(|connection| self.connection_arc(connection))
                        .is_some()
            }),
            None => {
                if self.active_grid.is_some() {
                    true
                } else {
                    self.active_design
                        .and_then(|index| self.designs.get(index))
                        .and_then(|design| {
                            let design = design.read(cx);
                            self.connection_index_of(&design.connection)
                                .and_then(|connection| self.connection_arc(connection))
                        })
                        .is_some()
                }
            }
        };
        if !has_context {
            return ToolbarTxMonitor {
                text: t!("tx.monitor.not_available").to_string(),
                tooltip: t!("tx.monitor.not_connected").to_string(),
                background: theme.input_bg,
                text_color: theme.text,
            };
        }
        let (tx_supported, tx_manual, _tx_open, _tx_busy) = match self.active_query {
            Some(index) => self.tx_state(index),
            None => self.tx_state_without_query(cx),
        };
        if !tx_supported || !tx_manual {
            return ToolbarTxMonitor {
                text: t!("tx.monitor.auto").to_string(),
                tooltip: t!("tx.monitor.autocommit_tip").to_string(),
                background: theme.input_bg,
                text_color: theme.text,
            };
        }
        let (execute_count, update_count, started) = self
            .active_query
            .and_then(|index| self.queries.get(index))
            .and_then(|tab| tab.tx.as_ref())
            .map(|tx| (tx.execute_count, tx.update_count, tx.started))
            .unwrap_or((0, 0, None));
        let text = if update_count > 0 {
            update_count.to_string()
        } else {
            t!("tx.monitor.none").to_string()
        };
        let mut tooltip = format!(
            "{}\n{}",
            t!("tx.monitor.total_statements", count = execute_count),
            t!("tx.monitor.modifying_statements", count = update_count)
        );
        if let Some(started) = started {
            let uptime = started.elapsed().as_secs() + 1;
            tooltip.push('\n');
            tooltip.push_str(&t!("tx.monitor.uptime", seconds = uptime));
        }
        // DBeaver's monitor shades from the current transaction colour (warning) to the
        // committed colour (success) as the modifying-statement count grows; blend into the
        // input background so the 12px text keeps its theme contrast.
        let committed = blend_u32(theme.input_bg, theme.success, 0.45);
        let pending = blend_u32(theme.input_bg, theme.warning, 0.55);
        let background = if update_count > 0 {
            let ratio = (update_count as f32 / 400.0).min(1.0);
            blend_u32(committed, pending, ratio)
        } else {
            blend_u32(theme.input_bg, theme.warning, 0.35)
        };
        ToolbarTxMonitor {
            text,
            tooltip,
            background,
            text_color: theme.text,
        }
    }

    /// The connection / schema selector box: icon, truncated label and a dropdown caret, styled
    /// like DBeaver's DataSource Selector (`dbeaver-connection-selector`).
    fn toolbar_scope_selector(
        &self,
        id: &'static str,
        icon: &'static str,
        text: Option<String>,
        tooltip: String,
        interactive: bool,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        let theme = self.theme;
        let height = self.main_toolbar_button_height();
        let empty = text.is_none();
        let label = text.unwrap_or_else(|| t!("main.scope_empty").to_string());
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .h(px(height))
            .px_1p5()
            .flex_none()
            .max_w(px(210.0))
            .rounded_sm()
            .tooltip(ui::text_tooltip(tooltip))
            .when(interactive, |el| {
                el.cursor_pointer()
                    .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                    .on_click(on_click)
            })
            .child(
                img(icon)
                    .w(px(15.0))
                    .h(px(15.0))
                    .flex_none()
                    .opacity(if empty { 0.5 } else { 1.0 }),
            )
            .child(
                div()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(12.0))
                    .text_color(rgb(if empty { theme.text_muted } else { theme.text }))
                    .child(label),
            )
            .child(
                svg()
                    .path("icons/chevron-down.svg")
                    .w(px(10.0))
                    .h(px(10.0))
                    .flex_none()
                    .text_color(rgb(if interactive {
                        theme.text_muted
                    } else {
                        theme.text_muted
                    })),
            )
    }

    /// Open the connection / schema / database picker under the corresponding toolbar selector.
    pub(super) fn open_scope_popup(
        &mut self,
        kind: ScopePopupKind,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(index) = self.active_query else {
            return;
        };
        let Some(tab) = self.queries.get(index) else {
            return;
        };
        if tab.batch.is_some() {
            return;
        }
        let mut items = Vec::new();
        match kind {
            ScopePopupKind::Connection => {
                let selected = tab.connection_index.map(|value| value.to_string());
                for (value, label) in self.query_connection_options() {
                    let checked = selected.as_deref() == Some(value.as_str());
                    items.push(self.app_check_item(
                        label,
                        checked,
                        true,
                        cx.listener(move |this, _event, _window, cx| {
                            this.query_connection_selected(&value, cx)
                        }),
                    ));
                }
            }
            ScopePopupKind::Database => {
                let Some(connection) = tab.connection_index else {
                    return;
                };
                let selected = tab.database.clone();
                for (value, label) in self.query_database_options(connection) {
                    let checked = selected.as_deref() == Some(value.as_str());
                    items.push(self.app_check_item(
                        label,
                        checked,
                        true,
                        cx.listener(move |this, _event, _window, cx| {
                            this.query_database_selected(&value, cx)
                        }),
                    ));
                }
            }
            ScopePopupKind::Schema => {
                let (Some(connection), Some(database)) =
                    (tab.connection_index, tab.database.clone())
                else {
                    return;
                };
                let selected = tab.schema.clone();
                for name in self.query_schema_options(connection, &database) {
                    let checked = selected.as_deref() == Some(name.as_str());
                    let value = name.clone();
                    items.push(self.app_check_item(
                        name,
                        checked,
                        true,
                        cx.listener(move |this, _event, _window, cx| {
                            this.query_schema_selected(&value, cx)
                        }),
                    ));
                }
            }
        }
        if items.is_empty() {
            items.push(PopupMenuItem::new(t!("common.empty").to_string()).disabled(true));
        }
        let anchor = match kind {
            ScopePopupKind::Connection => *self.toolbar_connection_anchor.borrow(),
            ScopePopupKind::Schema | ScopePopupKind::Database => {
                *self.toolbar_schema_anchor.borrow()
            }
        };
        let position = Point::new(anchor.x, anchor.y + px(2.0));
        self.toolbar_scope_popup_sub = None;
        self.toolbar_scope_popup_view = None;
        let view = PopupMenu::build(window, cx, move |menu, _, _| {
            let mut menu = menu
                .min_w(px(190.0))
                .max_w(px(380.0))
                .max_h(px(420.0))
                .scrollable(true);
            for item in items {
                menu = menu.item(item);
            }
            menu
        });
        view.focus_handle(cx).focus(window, cx);
        let sub = cx.subscribe(&view, |this, _, _: &DismissEvent, cx| {
            this.toolbar_scope_popup_view = None;
            this.toolbar_scope_popup_sub = None;
            this.toolbar_scope_popup_position = None;
            cx.notify();
        });
        self.toolbar_scope_popup_view = Some(view);
        self.toolbar_scope_popup_sub = Some(sub);
        self.toolbar_scope_popup_position = Some(position);
        cx.notify();
    }

    /// The New Connection engine dropdown. Registered drivers come from the registry, ordered by
    /// their descriptor's `order` so the menu stays stable and engine-driven.
    pub(super) fn render_connect_menu(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        let anchor = *self.connect_menu_anchor.borrow();

        let mut entries: Vec<(u16, DriverId, String, &'static str)> = self
            .registry
            .drivers_sorted()
            .into_iter()
            .map(|driver| {
                let descriptor = driver.descriptor();
                (
                    descriptor.order,
                    descriptor.id.clone(),
                    descriptor.display_name,
                    descriptor.icon,
                )
            })
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.2.cmp(&b.2)));

        let mut items = div().flex().flex_col().w(px(170.0)).p_0p5();
        let target_group = self.connect_menu_group;
        for (_, id, label, icon) in entries {
            let driver = id.clone();
            items = items.child(self.menu_row_icon(
                id.as_str().to_string(),
                icon,
                label,
                cx.listener(move |this, _event, window, cx| {
                    this.connect_menu_open = false;
                    this.connect_menu_group = None;
                    this.pending_group = target_group;
                    this.open_new_form(driver.clone(), window, cx);
                }),
            ));
        }

        items = self.connect_menu_transfer_items(items, cx);

        ui::popup_panel(theme)
            .left(anchor.x)
            .top(anchor.y + px(2.0))
            .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                // The 导入连接 flyout overflows past this panel, so a click on it also reads as
                // "outside" here; keep the menu alive when the click is on the flyout.
                let on_flyout = this.import_zone.borrow().contains(&event.position);
                if on_flyout {
                    return;
                }
                this.connect_menu_open = false;
                this.import_submenu = false;
                cx.notify();
            }))
            .child(items)
    }

    /// The New Connection dropdown's trailing group: 导入连接 (a submenu) and 导出连接.
    fn connect_menu_transfer_items(&self, mut items: Div, cx: &mut Context<'_, Self>) -> Div {
        let theme = self.theme;
        items = items
            .child(div().h(px(1.0)).my_1().bg(rgb(theme.border)))
            .child(self.import_connections_submenu_item(cx))
            .child(self.menu_row(
                "connect-export-connections",
                t!("connection.export_connection").to_string(),
                cx.listener(|this, _event, _window, cx| {
                    this.connect_menu_open = false;
                    this.import_submenu = false;
                    this.open_export_connections_window(cx);
                }),
            ));
        items
    }

    pub(super) fn render_main_tab(
        &self,
        tab: MainTab,
        icon: &'static str,
        label: String,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let active = self.main_tab == tab;
        let enabled = matches!(
            tab,
            MainTab::Tables
                | MainTab::Views
                | MainTab::Functions
                | MainTab::Users
                | MainTab::Queries
                | MainTab::Backups
                // The history is a log of this session's own statements, so it applies to every
                // engine and needs no connection; the monitor page picks among connected
                // instances itself and the AI assistant needs no connection either.
                | MainTab::History
                | MainTab::Monitor
                | MainTab::Ai
        ) && self.main_tab_usable(tab, cx);
        let tooltip = if enabled {
            label.clone()
        } else {
            // Explain why a greyed-out tab cannot be used instead of leaving it a silent dead
            // control.
            t!("main.tab_unavailable").to_string()
        };
        self.main_icon_button(
            SharedString::from(format!("main-tab-{}", tab as usize)),
            icon,
            tooltip,
            enabled,
            active,
            false,
            cx.listener(move |this, _event, _window, cx| {
                if enabled {
                    this.select_main_tab(tab, cx);
                }
            }),
        )
    }

    /// Whether a main tab applies to the connection it would read from. Users/Functions are
    /// disabled on engines without accounts or stored routines (SQLite).
    pub(super) fn main_tab_usable(&self, tab: MainTab, cx: &App) -> bool {
        match tab {
            MainTab::Users => self
                .users_connection_index(cx)
                .map(|index| self.driver_supports(index, DriverCapability::Users))
                .unwrap_or(false),
            MainTab::Functions => self
                .object_pane
                .as_ref()
                .map(|pane| pane.read(cx).connection_index)
                .map(|index| self.driver_supports(index, DriverCapability::Routines))
                .unwrap_or(false),
            MainTab::Backups => {
                let index = self
                    .backup_scope(cx)
                    .map(|(index, _, _)| index)
                    .or_else(|| {
                        let selected = self.tree_pane.read(cx).selected.clone()?;
                        parse_tree_scope(&selected)
                            .map(|(index, _, _)| index)
                            .or_else(|| parse_scope_id(&selected).map(|(index, _)| index))
                            .or_else(|| {
                                selected
                                    .strip_prefix("conn-")
                                    .and_then(|rest| rest.split('-').next())
                                    .and_then(|value| value.parse().ok())
                            })
                    });
                index.is_none_or(|index| self.driver_supports_backup(index))
            }
            _ => true,
        }
    }

    pub(super) fn main_button(
        &self,
        id: impl Into<SharedString>,
        icon: &'static str,
        label: String,
        state: MainButtonState,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let MainButtonState {
            active,
            enabled,
            caret,
        } = state;
        let text_color = if active {
            theme.brand
        } else if enabled {
            theme.text
        } else {
            theme.text_muted
        };

        // DBeaver-style toolbar button: a slim horizontal icon+label strip, not Navicat's tall
        // icon-over-text tile.
        let tooltip_label = label.clone();
        div()
            .id(id.into())
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_1p5()
            .flex_none()
            .h(px(self.main_toolbar_button_height()))
            .rounded_sm()
            .when(enabled, |style| style.cursor_pointer())
            .text_color(rgb(text_color))
            .when(active, move |style| style.bg(rgb(theme.brand_muted)))
            .when(!active && enabled, move |style| {
                style.hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
            })
            .when(!enabled, |style| style.opacity(0.45))
            .when(enabled, |this| this.on_click(on_click))
            .tooltip(ui::text_tooltip(tooltip_label))
            .child(img(icon).w(px(16.0)).h(px(16.0)).flex_none())
            .child(div().text_size(px(12.0)).whitespace_nowrap().child(label))
            .when(caret, move |row| {
                row.child(
                    svg()
                        .path("icons/chevron-down.svg")
                        .w(px(10.0))
                        .h(px(10.0))
                        .flex_none()
                        .text_color(rgb(text_color)),
                )
            })
    }

    /// A compact icon-only DBeaver-style toolbar button, with an optional dropdown caret.
    fn main_icon_button(
        &self,
        id: impl Into<SharedString>,
        icon: &'static str,
        tooltip: String,
        enabled: bool,
        active: bool,
        caret: bool,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let height = self.main_toolbar_button_height();
        let width = if caret { height + 8.0 } else { height + 2.0 };
        let text_color = if active {
            theme.brand
        } else if enabled {
            theme.text
        } else {
            theme.text_muted
        };
        div()
            .id(id.into())
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap_0p5()
            .w(px(width))
            .h(px(height))
            .flex_none()
            .rounded_sm()
            .when(enabled, |style| style.cursor_pointer())
            .text_color(rgb(text_color))
            .when(active, move |style| style.bg(rgb(theme.brand_muted)))
            .when(enabled && !active, move |style| {
                style.hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
            })
            .when(!enabled, |style| style.opacity(0.45))
            .when(enabled, |this| this.on_click(on_click))
            .tooltip(ui::text_tooltip(tooltip))
            .child(img(icon).w(px(16.0)).h(px(16.0)).flex_none())
            .when(caret, move |row| {
                row.child(
                    svg()
                        .path("icons/chevron-down.svg")
                        .w(px(10.0))
                        .h(px(10.0))
                        .flex_none()
                        .text_color(rgb(text_color)),
                )
            })
    }

    /// The `(connection_index, database_index)` implied by the connection tree's current
    /// selection, if it points at a database row or one of its children. Falls back to the open
    /// object pane's coordinates so the tree still follows the main tabs when the selection is a
    /// connection row.
    pub(super) fn tree_selection_scope(&self, cx: &App) -> Option<(usize, usize)> {
        if let Some(pair) = self
            .tree_pane
            .read(cx)
            .selected
            .as_deref()
            .and_then(parse_scope_id)
        {
            return Some(pair);
        }
        self.object_pane.as_ref().map(|pane| {
            let pane = pane.read(cx);
            (pane.connection_index, pane.database_index)
        })
    }

    /// The schema the tree's current selection belongs to, if it names one. Table/query/backup
    /// leaves inherit the pane's schema when that pane is already on the same database, so
    /// switching main tabs does not widen a schema-qualified engine back to every schema.
    fn tree_selection_schema(
        &self,
        connection_index: usize,
        database_index: usize,
        cx: &App,
    ) -> Option<String> {
        let selected = self.tree_pane.read(cx).selected.clone()?;
        if let Some(rest) = selected.strip_prefix("schema-") {
            let mut parts = rest.splitn(3, '-');
            let connection = parts.next()?.parse::<usize>().ok()?;
            let database = parts.next()?.parse::<usize>().ok()?;
            let schema = parts.next()?;
            if connection == connection_index && database == database_index {
                return (!schema.is_empty()).then(|| schema.to_string());
            }
        }
        if let Some(rest) = selected.strip_prefix("cat-") {
            let mut parts = rest.splitn(3, '-');
            let connection = parts.next()?.parse::<usize>().ok()?;
            let database = parts.next()?.parse::<usize>().ok()?;
            let tail = parts.next()?;
            if connection == connection_index && database == database_index {
                let schema = tail.rsplit_once('-').map(|(scope, _)| scope).unwrap_or("");
                return (!schema.is_empty()).then(|| schema.to_string());
            }
        }
        // Object leaves carry no schema in their id; keep the pane's scope when it matches.
        self.object_pane.as_ref().and_then(|pane| {
            let pane = pane.read(cx);
            (pane.connection_index == connection_index && pane.database_index == database_index)
                .then(|| pane.schema.clone())
                .flatten()
        })
    }

    /// Move the connection tree's cursor onto `category`'s node under the currently selected
    /// database, so switching main tabs also moves the tree highlight.
    ///
    /// A database, schema or category selection belongs to the user: a main-tab switch must not
    /// steal it (doing so also cleared the Queries/Backups scope, leaving those tabs empty until
    /// the database was clicked again). Only a connection or leaf selection is moved.
    fn select_tree_category(&mut self, category: Category, cx: &mut Context<'_, Self>) {
        let selected = self.tree_pane.read(cx).selected.clone();
        if selected.as_deref().is_some_and(|id| {
            id.starts_with("db-") || id.starts_with("schema-") || id.starts_with("cat-")
        }) {
            return;
        }
        let Some((connection_index, database_index)) = self.tree_selection_scope(cx) else {
            return;
        };
        // Match the tree's own id shape (`cat-<ci>-<di>-<scope>-<id>`, scope empty here).
        let id = format!("cat-{connection_index}-{database_index}--{}", category.id());
        // The category is a single, non-selectable row: drop any connection/group multi-selection.
        self.tree_selection.clear();
        self.tree_pane.update(cx, |pane, cx| {
            pane.selected = Some(id);
            pane.selected_table = None;
            cx.notify();
        });
    }

    /// Clear the object list's per-database state (selection, search), shared by every main-tab
    /// switch so Users/Backups do not leave a stale list behind. The schema scope is kept: a
    /// schema-qualified engine must not silently widen back to every schema.
    fn clear_object_list_state(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(pane) = self.object_pane.as_ref() {
            pane.update(cx, |pane, cx| {
                pane.selected = None;
                pane.selected_routine = None;
                cx.notify();
            });
        }
        self.objects_selection.clear();
        self.objects_row_rects.clear();
        self.clear_object_search_unless_kept(cx);
        self.clear_info_routine();
    }

    pub(super) fn select_main_tab(&mut self, tab: MainTab, cx: &mut Context<'_, Self>) {
        if !self.main_tab_usable(tab, cx) {
            return;
        }
        self.main_tab = tab;
        // A management tab replaces any open 管理/系统信息 catalog page.
        self.catalog_page = None;
        // Clicking a main tab clears that list's own search even while 保留对象搜索 is on (the
        // setting keeps searches across database/connection switches, not a re-entry into the tab).
        self.clear_main_tab_search(tab, cx);
        // The New Connection menu is page-scoped.
        self.connect_menu_open = false;
        if tab == MainTab::Users {
            self.refresh_users(cx);
            self.active_grid = None;
            self.active_query = None;
            self.active_design = None;
            self.saved_query_selected = None;
            self.query_selection.clear();
            self.clear_object_list_state(cx);
            cx.notify();
            return;
        }
        if tab == MainTab::Backups {
            self.select_tree_category(Category::Backups, cx);
            self.refresh_backups(cx);
            self.active_grid = None;
            self.active_query = None;
            self.active_design = None;
            self.saved_query_selected = None;
            self.query_selection.clear();
            self.clear_object_list_state(cx);
            cx.notify();
            return;
        }
        if tab == MainTab::History {
            // The history is a page of its own: the open query and table tabs stay in the tab
            // strip, but the content area shows the log.
            self.active_grid = None;
            self.active_query = None;
            self.active_design = None;
            cx.notify();
            return;
        }
        if tab == MainTab::Monitor {
            self.active_grid = None;
            self.active_query = None;
            self.active_design = None;
            self.saved_query_selected = None;
            self.query_selection.clear();
            self.monitor_enter(cx);
            cx.notify();
            return;
        }
        if tab == MainTab::Ai {
            self.active_grid = None;
            self.active_query = None;
            self.active_design = None;
            self.saved_query_selected = None;
            self.query_selection.clear();
            self.ensure_ai_chat_controls(cx);
            cx.notify();
            return;
        }
        let category = match tab {
            MainTab::Tables => Category::Tables,
            MainTab::Views => Category::Views,
            MainTab::Functions => Category::Functions,
            MainTab::Queries => Category::Queries,
            _ => return,
        };
        // A main tab shows the objects of the database/schema selected in the tree, not whatever
        // database the content pane happened to show last. Without this, opening a table in one
        // database and then clicking 表 left the other database's list on screen while the tree
        // highlighted the selected one.
        if let Some((connection_index, database_index)) = self.tree_selection_scope(cx) {
            let schema = self.tree_selection_schema(connection_index, database_index, cx);
            self.show_object_category(connection_index, database_index, schema, category, cx);
        } else if let Some(pane) = self.object_pane.as_ref() {
            pane.update(cx, |pane, cx| {
                pane.category = category;
                // Keep the pane's schema: a schema engine must keep showing only the schema the
                // user opened (resetting it to `None` would list every schema's objects).
                pane.selected = None;
                pane.selected_routine = None;
                cx.notify();
            });
        }
        // The previous category's multi-selection keys do not apply to the new one.
        self.objects_selection.clear();
        self.objects_row_rects.clear();
        if category == Category::Functions
            && let Some(pane) = self.object_pane.as_ref()
        {
            let (connection_index, database_index) = {
                let pane = pane.read(cx);
                (pane.connection_index, pane.database_index)
            };
            self.ensure_routines_loaded(connection_index, database_index, cx);
        }
        self.clear_object_search_unless_kept(cx);
        // The object list's highlight is gone, so its routine detail should not linger either.
        self.clear_info_routine();
        self.active_grid = None;
        self.active_query = None;
        self.active_design = None;
        self.saved_query_selected = None;
        self.query_selection.clear();
        self.select_tree_category(category, cx);
        if tab == MainTab::Queries {
            self.refresh_query_files(cx);
        }
        cx.notify();
    }
}

/// Parse a connection-tree selection id (`db-` / `tbl-` / `cat-` / `qry-`) into its
/// `(connection_index, database_index)` pair.
fn parse_scope_id(id: &str) -> Option<(usize, usize)> {
    let rest = ["db-", "tbl-", "cat-", "qry-", "bak-"]
        .into_iter()
        .find_map(|prefix| id.strip_prefix(prefix))?;
    let mut parts = rest.splitn(3, '-');
    let connection_index = parts.next()?.parse().ok()?;
    let database_index = parts.next()?.parse().ok()?;
    Some((connection_index, database_index))
}

/// The icon for a theme setting, shared by the titlebar button and the dropdown rows.
fn theme_setting_icon(setting: ThemeSetting) -> &'static str {
    match setting {
        ThemeSetting::System => "icons/monitor.svg",
        ThemeSetting::Light => "icons/sun.svg",
        ThemeSetting::Dark => "icons/moon.svg",
    }
}

/// One titlebar icon button (GitHub, settings). `on_click` is the full handler so a call site can
/// pass either a plain closure or a `cx.listener`.
fn titlebar_icon_button(
    id: &'static str,
    icon: &'static str,
    theme: Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .w(px(TITLEBAR_ICON_BUTTON))
        .h_full()
        .cursor_pointer()
        .hover(move |style| style.bg(rgb(theme.button_hover_bg)))
        .on_click(on_click)
        .child(
            svg()
                .path(icon)
                .w(px(16.0))
                .h(px(16.0))
                .flex_none()
                .text_color(rgb(theme.text_muted)),
        )
}

/// Open `url` in the OS default browser. Only `http(s)` is accepted: the OS URL handler would
/// otherwise run other protocol handlers (`file:`, `ms-*`) if a caller ever passes one.
pub(super) fn open_in_browser(url: &str) {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return;
    }
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("rundll32")
            .arg("url.dll,FileProtocolHandler")
            .arg(url)
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(url).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", unix)))]
    {
        let _ = url;
    }
}

/// Which selector popup the main toolbar opens.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ScopePopupKind {
    Connection,
    Database,
    Schema,
}

/// One render of the toolbar transaction-monitor box.
struct ToolbarTxMonitor {
    text: String,
    tooltip: String,
    background: u32,
    text_color: u32,
}

/// Blend two RGB colours channel-wise (`ratio` 0 -> `from`, 1 -> `to`), for the transaction
/// monitor's update-count gradient.
fn blend_u32(from: u32, to: u32, ratio: f32) -> u32 {
    let ratio = ratio.clamp(0.0, 1.0);
    let mix = |shift: u32| -> u32 {
        let a = ((from >> shift) & 0xff) as f32;
        let b = ((to >> shift) & 0xff) as f32;
        (a + (b - a) * ratio).clamp(0.0, 255.0) as u32
    };
    (mix(16) << 16) | (mix(8) << 8) | mix(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blend_u32_hits_both_ends_and_midpoint() {
        assert_eq!(blend_u32(0x102030, 0xA0B0C0, 0.0), 0x102030);
        assert_eq!(blend_u32(0x102030, 0xA0B0C0, 1.0), 0xA0B0C0);
        let mid = blend_u32(0x000000, 0xFFFFFF, 0.5);
        assert_eq!(mid, 0x7F7F7F);
        // Ratios outside 0..1 stay clamped to the endpoints instead of wrapping channels.
        assert_eq!(blend_u32(0x112233, 0x445566, -1.0), 0x112233);
        assert_eq!(blend_u32(0x112233, 0x445566, 2.0), 0x445566);
    }
}
