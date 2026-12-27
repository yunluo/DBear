use super::props_edit::PropsEditSection;
use super::query::GenSqlKind;
use super::*;
use gpui::{ElementId, Focusable as _};
use gpui_kit::base::SelectableText;
use gpui_kit::component::Icon;

/// The ordered rows of a context menu before they are handed to the kit's `PopupMenu`. Keeping a
/// `child`/builder shape lets the target match below read like the old hand-drawn `div` chain.
pub(super) struct MenuItemList(Vec<PopupMenuItem>);

impl MenuItemList {
    pub(super) fn new() -> Self {
        Self(Vec::new())
    }

    pub(super) fn child(mut self, item: PopupMenuItem) -> Self {
        self.0.push(item);
        self
    }
}

impl IntoIterator for MenuItemList {
    type Item = PopupMenuItem;
    type IntoIter = std::vec::IntoIter<PopupMenuItem>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl AppView {
    pub(super) fn render_selectable_text(
        &self,
        id: &'static str,
        text: &str,
        color: u32,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let (start, end) = self.db_sql_selection_range();
        let mut styled = StyledText::new(text.to_string());
        if start < end {
            styled = styled.with_highlights(vec![(
                start..end,
                HighlightStyle {
                    background_color: Some(rgb(theme.tree_selected_bg).into()),
                    ..Default::default()
                },
            )]);
        }
        *self.db_sql_layout.borrow_mut() = styled.layout().clone();
        *self.db_sql_text.borrow_mut() = text.to_string();

        div()
            .id(id)
            .track_focus(&self.db_sql_focus)
            .cursor_text()
            .w_full()
            .overflow_hidden()
            .text_size(px(12.0))
            .text_color(rgb(color))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.db_sql_focus, cx);
                    let index = this.db_sql_index_for_position(event.position);
                    this.db_sql_anchor = index;
                    this.db_sql_cursor = index;
                    this.db_sql_selecting = true;
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                if this.db_sql_selecting {
                    if event.pressed_button != Some(MouseButton::Left) {
                        this.db_sql_selecting = false;
                    } else {
                        this.db_sql_cursor = this.db_sql_index_for_position(event.position);
                    }
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseUpEvent, _window, cx| {
                    if this.db_sql_selecting {
                        this.db_sql_selecting = false;
                        cx.notify();
                    }
                }),
            )
            .on_key_down(cx.listener(|this, event, _window, cx| this.db_sql_key(event, cx)))
            .child(styled)
    }

    /// A selectable error message, used wherever a driver/validation failure is shown.
    ///
    /// Built on `gpui_base::SelectableText`, the plain-text primitive that participates in the
    /// window-scoped text selection the dialog already installs. Unlike a focus-tracking text
    /// element it adds nothing to the dialog's layout or focus, so neighbouring controls (the
    /// schema dialog's name input) keep their own state.
    pub(super) fn render_db_error(&self, error: &Option<String>) -> AnyElement {
        match error {
            Some(message) => div()
                .w_full()
                .text_size(px(12.0))
                .text_color(rgb(self.theme.danger))
                .child(SelectableText::new("db-error", message.clone()))
                .into_any_element(),
            None => div().into_any_element(),
        }
    }
}

/// The localized text of a driver error. Drivers return `Error::AuthenticationRequired` (and
/// similar structured variants) instead of authoring a UI sentence; raw server messages pass
/// through unchanged.
pub(super) fn error_text(error: &Error) -> String {
    match error {
        Error::AuthenticationRequired => t!("error.authentication_required").to_string(),
        _ => error.to_string(),
    }
}

impl AppView {
    pub(super) fn dialog_button(
        &self,
        id: &'static str,
        label: String,
        primary: bool,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        ui::dialog_button(id, label, primary, self.theme, on_click)
    }

    pub(super) fn win_button(
        &self,
        id: impl Into<SharedString>,
        label: String,
        kind: ButtonKind,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        ui::button(id, label, kind, self.theme, on_click)
    }

    pub(super) fn toolbar_item(
        &self,
        id: impl Into<SharedString>,
        icon: &'static str,
        label: String,
        enabled: bool,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        ui::toolbar_item(id, icon, label, enabled, self.theme, on_click)
    }

    /// The context menu's items, in order. Every context menu is a kit `PopupMenu` built when it
    /// opens, so rows, separators and submenus are its items instead of hand-drawn divs.
    fn context_menu_items(
        &self,
        target: &ContextTarget,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> MenuItemList {
        let mut items = MenuItemList::new();

        match target {
            ContextTarget::Connection(index) => {
                let index = *index;
                let status = self.connections.get(index).map(|node| &node.status);
                let connected = matches!(status, Some(ConnectionStatus::Connected(_)));
                let connecting = matches!(status, Some(ConnectionStatus::Connecting));
                // A connecting connection has no live session yet, but it still has an attempt in
                // flight, so it can be closed to cancel it. Only a connected one is "open"; an
                // untouched one is neither.
                let closeable = matches!(
                    status,
                    Some(ConnectionStatus::Connected(_)) | Some(ConnectionStatus::Connecting)
                );

                // Show only the action that applies: an open (or opening) connection offers just
                // 关闭连接, an untouched one just 打开连接.
                if !connected && !connecting {
                    items = items.child(self.context_item(
                        "ctx-connect",
                        t!("connection.connect").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.connect_interactive(index, cx);
                        }),
                    ));
                }

                if closeable {
                    items = items.child(self.context_item(
                        "ctx-disconnect",
                        t!("connection.disconnect").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.request_disconnect(index, cx);
                        }),
                    ));
                }

                items = items
                    .child(self.context_item(
                        "ctx-edit",
                        t!("connection.edit").to_string(),
                        cx.listener(move |this, _event, window, cx| {
                            this.context_menu = None;
                            this.open_edit_form(index, window, cx);
                        }),
                    ))
                    .child(self.context_item(
                        "ctx-delete",
                        t!("connection.delete_connection").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.delete_confirm = Some(DeleteConfirm::Connection { index });
                            cx.notify();
                        }),
                    ))
                    .child(self.context_item(
                        "ctx-copy",
                        t!("connection.copy").to_string(),
                        cx.listener(move |this, _event, window, cx| {
                            this.context_menu = None;
                            this.open_copy_form(index, window, cx);
                        }),
                    ))
                    .child(self.context_item(
                        "ctx-remark",
                        t!("connection.set_remark").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.open_connection_remark(index, cx);
                        }),
                    ))
                    .child(self.color_submenu_item(index, window, cx))
                    .child(PopupMenuItem::separator())
                    .child(self.manage_group_submenu_item(index, window, cx));

                // Creating a database and refreshing the list both need a live connection, but stay
                // visible (greyed out) when disconnected. Engines without database management
                // (SQLite) do not show the create item at all; a document store's dialog asks for
                // the first collection it is created with.
                if self.driver_supports(index, DriverCapability::DatabaseManagement) {
                    items = if connected {
                        items.child(self.context_item(
                            "ctx-new-database",
                            t!("database.new").to_string(),
                            cx.listener(move |this, _event, window, cx| {
                                this.context_menu = None;
                                this.open_new_database(index, window, cx);
                            }),
                        ))
                    } else {
                        items.child(self.context_item_disabled(
                            "ctx-new-database",
                            t!("database.new").to_string(),
                        ))
                    };
                }

                items = items.child(self.context_item(
                    "ctx-new-query",
                    t!("main.new_query").to_string(),
                    cx.listener(move |this, _event, _window, cx| {
                        this.context_menu = None;
                        this.open_new_query_for_connection(index, cx);
                    }),
                ));
                if connected {
                    items = items.child(self.context_item(
                        "ctx-monitor",
                        t!("connection.monitor").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.open_monitor_for_connection(index, cx);
                        }),
                    ));
                }

                items = items.child(PopupMenuItem::separator());
                items =
                    if connected {
                        items.child(self.context_item(
                            "ctx-refresh",
                            t!("connection.refresh").to_string(),
                            cx.listener(move |this, _event, _window, cx| {
                                this.context_menu = None;
                                this.refresh_databases(index, cx);
                            }),
                        ))
                    } else {
                        items.child(self.context_item_disabled(
                            "ctx-refresh",
                            t!("connection.refresh").to_string(),
                        ))
                    };
            }
            ContextTarget::Group { id } => {
                let id = *id;
                let menu_position = position;
                items = items
                    .child(self.context_item(
                        "group-new-query",
                        t!("main.new_query").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.open_new_query_for_group(id, cx);
                        }),
                    ))
                    .child(self.context_item(
                        "group-new-connection",
                        t!("group.new_connection").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.new_connection_in_group(id, menu_position, cx);
                        }),
                    ))
                    .child(PopupMenuItem::separator())
                    .child(self.context_item(
                        "group-rename",
                        t!("group.rename").to_string(),
                        cx.listener(move |this, _event, window, cx| {
                            this.context_menu = None;
                            this.begin_group_rename(id, window, cx);
                        }),
                    ))
                    .child(self.context_item(
                        "group-delete",
                        t!("group.delete").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.delete_confirm = Some(DeleteConfirm::Group { id });
                            cx.notify();
                        }),
                    ))
                    .child(PopupMenuItem::separator())
                    .child(self.context_item(
                        "group-refresh",
                        t!("connection.refresh").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.refresh_tree(cx);
                        }),
                    ));
            }
            ContextTarget::TreeSelection => {
                let indexes = self.tree_selection_connection_indexes();
                let any_open = indexes.iter().any(|index| {
                    matches!(
                        self.connections.get(*index).map(|node| &node.status),
                        Some(ConnectionStatus::Connected(_)) | Some(ConnectionStatus::Connecting)
                    )
                });
                let any_closed = indexes.iter().any(|index| {
                    matches!(
                        self.connections.get(*index).map(|node| &node.status),
                        Some(ConnectionStatus::Disconnected)
                    )
                });
                let deletable = !indexes.is_empty() || !self.tree_selection_group_ids().is_empty();
                items = items.child(if any_closed {
                    self.context_item(
                        "tree-sel-connect",
                        t!("connection.connect").to_string(),
                        cx.listener(|this, _event, _window, cx| {
                            this.context_menu = None;
                            this.connect_tree_selection(cx);
                        }),
                    )
                } else {
                    self.context_item_disabled(
                        "tree-sel-connect",
                        t!("connection.connect").to_string(),
                    )
                });
                items = items.child(if any_open {
                    self.context_item(
                        "tree-sel-disconnect",
                        t!("connection.disconnect").to_string(),
                        cx.listener(|this, _event, _window, cx| {
                            this.context_menu = None;
                            this.request_disconnect_tree_selection(cx);
                        }),
                    )
                } else {
                    self.context_item_disabled(
                        "tree-sel-disconnect",
                        t!("connection.disconnect").to_string(),
                    )
                });
                items = items.child(self.import_connections_menu_item(window, cx));
                items = items.child(if deletable {
                    self.context_item(
                        "tree-sel-delete",
                        t!("connection.delete_connection").to_string(),
                        cx.listener(|this, _event, _window, cx| {
                            this.context_menu = None;
                            let connections = this.tree_selection_connection_profile_ids();
                            let groups = this.tree_selection_group_ids();
                            this.delete_confirm = Some(DeleteConfirm::TreeSelection {
                                connections,
                                groups,
                            });
                            cx.notify();
                        }),
                    )
                } else {
                    self.context_item_disabled(
                        "tree-sel-delete",
                        t!("connection.delete_connection").to_string(),
                    )
                });
                items = items
                    .child(PopupMenuItem::separator())
                    .child(self.context_item(
                        "tree-sel-refresh",
                        t!("connection.refresh").to_string(),
                        cx.listener(|this, _event, _window, cx| {
                            this.context_menu = None;
                            this.refresh_tree(cx);
                        }),
                    ));
            }
            ContextTarget::TreeBlank => {
                items = items
                    .child(self.context_item(
                        "tree-new-group",
                        t!("group.new").to_string(),
                        cx.listener(move |this, _event, window, cx| {
                            this.context_menu = None;
                            this.add_group(window, cx);
                        }),
                    ))
                    .child(PopupMenuItem::separator())
                    .child(self.import_connections_menu_item(window, cx))
                    .child(self.context_item(
                        "tree-export-connections",
                        t!("connection.export_connection").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.import_submenu = false;
                            this.open_export_connections_window(cx);
                        }),
                    ))
                    .child(PopupMenuItem::separator())
                    .child(self.context_item(
                        "tree-refresh",
                        t!("connection.refresh").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.refresh_tree(cx);
                        }),
                    ));
            }
            ContextTarget::Database {
                connection_index,
                database_index,
            } => {
                let ci = *connection_index;
                let di = *database_index;
                let key_value = self.driver_supports(ci, DriverCapability::KeyValue);
                let documents = self.driver_supports(ci, DriverCapability::Documents);
                let schema_engine = self.driver_supports(ci, DriverCapability::Schemas);
                let opened = self
                    .connections
                    .get(ci)
                    .and_then(|node| match &node.databases {
                        Loadable::Loaded(databases) => databases.get(di),
                        _ => None,
                    })
                    .map(|database| database.opened)
                    .unwrap_or(false);

                if opened {
                    items = items.child(self.context_item(
                        "db-close",
                        t!("database.close").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.close_database(ci, di, cx);
                        }),
                    ));
                } else {
                    items = items.child(self.context_item(
                        "db-open",
                        t!("database.open").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.open_database(ci, di, cx);
                        }),
                    ));
                }

                if documents {
                    // A document store's database level creates collections, not tables:
                    // 新建集合 is the action that applies here (the connection-level 新建数据库
                    // asks for the database and its first collection together), and 删除数据库
                    // stays available (MongoDB drops one).
                    items = items.child(self.context_item(
                        "db-new-collection",
                        t!("object.new_collection").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.open_new_collection(ci, di, cx);
                        }),
                    ));
                }

                if self.driver_supports(ci, DriverCapability::DatabaseManagement) {
                    if !documents {
                        items = items
                            .child(self.context_item(
                                "db-edit",
                                t!("database.edit").to_string(),
                                cx.listener(move |this, _event, window, cx| {
                                    this.context_menu = None;
                                    this.open_edit_database(ci, di, window, cx);
                                }),
                            ))
                            .child(self.context_item(
                                "db-new",
                                t!("database.new").to_string(),
                                cx.listener(move |this, _event, window, cx| {
                                    this.context_menu = None;
                                    this.open_new_database(ci, window, cx);
                                }),
                            ));
                    }
                    items = items.child(self.context_item(
                        "db-delete",
                        t!("database.delete").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.open_delete_database(ci, di, cx);
                        }),
                    ));
                }
                items = items
                    .child(self.context_item(
                        "db-remark",
                        t!("database.set_remark").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.open_database_remark(ci, di, cx);
                        }),
                    ))
                    .child(PopupMenuItem::separator())
                    .child(self.context_item(
                        "db-new-query",
                        t!("main.new_query").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.open_new_query_for_database(ci, di, cx);
                        }),
                    ));
                if key_value {
                    items = items
                        .child(self.context_item(
                            "db-new-key",
                            t!("redis.key.new").to_string(),
                            cx.listener(move |this, _event, _window, cx| {
                                this.context_menu = None;
                                this.start_new_key_dialog(ci, di, None, cx);
                            }),
                        ))
                        .child(self.context_item(
                            "db-refresh",
                            t!("database.refresh").to_string(),
                            cx.listener(move |this, _event, _window, cx| {
                                this.context_menu = None;
                                this.refresh_databases(ci, cx);
                            }),
                        ));
                } else {
                    if !documents {
                        items = items.child(self.context_item(
                            "db-run-sql",
                            t!("database.run_sql_file").to_string(),
                            cx.listener(move |this, _event, _window, cx| {
                                this.context_menu = None;
                                this.open_run_sql_file(ci, di, None, cx);
                            }),
                        ));
                        if self.driver_dialect(ci) == DriverDialect::Postgres {
                            items = items.child(self.context_item(
                                "db-optimize",
                                t!("database.optimize").to_string(),
                                cx.listener(move |this, _event, _window, cx| {
                                    this.context_menu = None;
                                    this.open_optimize_database(ci, di, cx);
                                }),
                            ));
                        }
                        // A schema-qualified engine dumps one schema at a time, so 转储 SQL 文件
                        // lives on the schema row (the schema menu) instead of the database row.
                        if !schema_engine {
                            items = items.child(
                                self.dump_sql_submenu_item(ci, di, None, None, false, window, cx),
                            );
                        }
                    }
                    items = items.child(self.context_item(
                        "db-refresh",
                        t!("database.refresh").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.refresh_databases(ci, cx);
                        }),
                    ));
                }
                if self.driver_supports(ci, DriverCapability::Schemas) {
                    items = items
                        .child(PopupMenuItem::separator())
                        .child(self.context_item(
                            "db-new-schema",
                            t!("database.new_schema").to_string(),
                            cx.listener(move |this, _event, window, cx| {
                                this.context_menu = None;
                                this.open_new_schema(ci, di, window, cx);
                            }),
                        ));
                }
            }
            ContextTarget::KeyNamespace {
                connection_index,
                database_index,
                namespace,
            } => {
                let ci = *connection_index;
                let di = *database_index;
                let namespace = namespace.clone();
                items = items
                    .child(self.context_item(
                        "key-namespace-new-key",
                        t!("redis.key.new").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.start_new_key_dialog(ci, di, Some(namespace.clone()), cx);
                        }),
                    ))
                    .child(self.context_item(
                        "key-namespace-refresh",
                        t!("common.refresh").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.refresh_tree(cx);
                        }),
                    ));
            }
            ContextTarget::Schema {
                connection_index,
                database_index,
                schema,
            } => {
                let ci = *connection_index;
                let di = *database_index;
                let schema = schema.clone();
                let new_query_schema = schema.clone();
                let open_schema_name = schema.clone();
                let close_schema_name = schema.clone();
                // Show only the action that applies: an already-open schema can be closed, a closed
                // one can be opened (mirrors the database row's menu).
                let opened = self
                    .connections
                    .get(ci)
                    .and_then(|node| match &node.databases {
                        Loadable::Loaded(databases) => databases.get(di),
                        _ => None,
                    })
                    .is_some_and(|database| database.opened_schemas.contains(&schema));
                if opened {
                    items = items.child(self.context_item(
                        "schema-close",
                        t!("database.close_schema").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.close_schema(ci, di, close_schema_name.clone(), cx);
                        }),
                    ));
                } else {
                    items = items.child(self.context_item(
                        "schema-open",
                        t!("database.open_schema").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.open_schema(ci, di, open_schema_name.clone(), cx);
                        }),
                    ));
                }
                items = items
                    .child(PopupMenuItem::separator())
                    .child(self.context_item(
                        "schema-new",
                        t!("database.new_schema").to_string(),
                        cx.listener(move |this, _event, window, cx| {
                            this.context_menu = None;
                            this.open_new_schema(ci, di, window, cx);
                        }),
                    ))
                    .child(self.context_item(
                        "schema-new-query",
                        t!("main.new_query").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.open_new_query_for_schema(ci, di, new_query_schema.clone(), cx);
                        }),
                    ))
                    .child(self.context_item(
                        "schema-run-sql",
                        t!("database.run_sql_file").to_string(),
                        cx.listener({
                            let schema = schema.clone();
                            move |this, _event, _window, cx| {
                                this.context_menu = None;
                                this.open_run_sql_file(ci, di, Some(schema.clone()), cx);
                            }
                        }),
                    ))
                    .child(self.dump_sql_submenu_item(
                        ci,
                        di,
                        None,
                        Some(schema.clone()),
                        false,
                        window,
                        cx,
                    ))
                    .child(PopupMenuItem::separator())
                    .child(self.context_item(
                        "schema-delete",
                        t!("database.delete_schema").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.confirm_delete_schema(ci, di, schema.clone(), cx);
                        }),
                    ));
            }
            ContextTarget::Table {
                connection_index,
                database_index,
                name,
                is_view,
                pane,
            } => {
                let ci = *connection_index;
                let di = *database_index;
                let is_view = *is_view;
                let pane = *pane;
                let open_name = name.clone();
                let design_name = name.clone();
                let drop_name = name.clone();
                let empty_name = name.clone();
                let truncate_name = name.clone();
                let rename_name = name.clone();
                let export_name = name.clone();
                let import_target = name.clone();
                let info_name = name.clone();
                let key_value = self.driver_supports(ci, DriverCapability::KeyValue);
                let documents = self.driver_supports(ci, DriverCapability::Documents);

                items = items.child(
                    self.context_item(
                        "table-open",
                        t!(if is_view {
                            "view.open"
                        } else if key_value {
                            "redis.key.open"
                        } else if documents {
                            "object.open_collection"
                        } else {
                            "object.open_table"
                        })
                        .to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            let Some(database) = this.database_name(ci, di) else {
                                return;
                            };
                            this.select_table(ci, database, open_name.clone(), is_view, cx);
                        }),
                    ),
                );

                // A view is designed with the view designer, exported from its data and dropped
                // with `DROP VIEW`; it has no rows of its own, so the table-only operations
                // (Empty/Truncate/Rename/Import) are not offered.
                if is_view {
                    let view_design_name = design_name.clone();
                    let view_export_name = export_name.clone();
                    let view_drop_name = drop_name.clone();
                    items = items
                        .child(self.context_item(
                            "view-design",
                            t!("view.design").to_string(),
                            cx.listener(move |this, _event, _window, cx| {
                                this.context_menu = None;
                                let Some(database) = this.database_name(ci, di) else {
                                    return;
                                };
                                this.open_view(ci, database, view_design_name.clone(), cx);
                            }),
                        ))
                        .child(PopupMenuItem::separator())
                        .child(self.context_item(
                            "view-export",
                            t!("object.export_wizard").to_string(),
                            cx.listener(move |this, _event, _window, cx| {
                                this.context_menu = None;
                                this.open_export_wizard(
                                    ci,
                                    di,
                                    std::slice::from_ref(&view_export_name),
                                    cx,
                                );
                            }),
                        ))
                        .child(PopupMenuItem::separator())
                        .child(self.context_item(
                            "view-drop",
                            t!("view.delete").to_string(),
                            cx.listener(move |this, _event, _window, cx| {
                                this.context_menu = None;
                                this.confirm_delete_view(ci, di, view_drop_name.clone(), cx);
                            }),
                        ));
                } else if documents {
                    // A document store designs a collection (name + validator), not a SQL table.
                    items = items.child(self.context_item(
                        "table-design",
                        t!("object.design_collection").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.open_design_collection(ci, di, design_name.clone(), cx);
                        }),
                    ));
                } else if self.driver_supports_table_designer(ci) {
                    items = items.child(self.context_item(
                        "table-design",
                        t!("object.design_table").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            let Some(database) = this.database_name(ci, di) else {
                                return;
                            };
                            this.open_design_table(ci, database, design_name.clone(), is_view, cx);
                        }),
                    ));
                }

                if !is_view && key_value {
                    // A Redis key has no rows to empty/truncate and no SQL import/export: offer
                    // TTL, delete and rename, matching the key list's own toolbar.
                    let ttl_name = name.clone();
                    items = items
                        .child(PopupMenuItem::separator())
                        .child(self.context_item(
                            "key-ttl",
                            t!("redis.tools.key_apply_ttl").to_string(),
                            cx.listener(move |this, _event, _window, cx| {
                                this.context_menu = None;
                                this.start_key_ttl_dialog(ci, di, ttl_name.clone(), cx);
                            }),
                        ))
                        .child(PopupMenuItem::separator())
                        .child(self.context_item(
                            "table-drop",
                            t!("redis.key.delete").to_string(),
                            cx.listener(move |this, _event, _window, cx| {
                                this.context_menu = None;
                                let selected = this.objects_selection.contains(&drop_name);
                                let mut names = if selected {
                                    this.objects_selection.items()
                                } else {
                                    Vec::new()
                                };
                                if names.is_empty() {
                                    names.push(drop_name.clone());
                                }
                                this.delete_confirm = Some(DeleteConfirm::Tables {
                                    connection_index: ci,
                                    database_index: di,
                                    names,
                                });
                                cx.notify();
                            }),
                        ))
                        .child(self.context_item(
                            "table-rename",
                            t!("redis.key.rename").to_string(),
                            cx.listener(move |this, _event, window, cx| {
                                this.context_menu = None;
                                this.begin_rename_table(
                                    pane,
                                    ci,
                                    di,
                                    rename_name.clone(),
                                    is_view,
                                    window,
                                    cx,
                                );
                                this.notify_rename_pane(pane, cx);
                                cx.notify();
                            }),
                        ));
                } else if !is_view {
                    items = items
                        .child(PopupMenuItem::separator())
                        .child(self.context_item(
                            "table-export",
                            t!("object.export_wizard").to_string(),
                            cx.listener(move |this, _event, _window, cx| {
                                this.context_menu = None;
                                this.open_export_wizard(
                                    ci,
                                    di,
                                    std::slice::from_ref(&export_name),
                                    cx,
                                );
                            }),
                        ))
                        .child(self.context_item(
                            "table-import",
                            t!("object.import_wizard").to_string(),
                            cx.listener(move |this, _event, _window, cx| {
                                this.context_menu = None;
                                this.open_import_wizard(ci, di, Some(import_target.clone()), cx);
                            }),
                        ))
                        .child(PopupMenuItem::separator())
                        .child(
                            self.context_item(
                                "table-drop",
                                t!(if documents {
                                    "object.delete_collection"
                                } else {
                                    "object.delete_table"
                                })
                                .to_string(),
                                cx.listener(move |this, _event, _window, cx| {
                                    this.context_menu = None;
                                    // Drop every selected table, not just the right-clicked one (when
                                    // the clicked row is part of the object-list multi-selection).
                                    let selected = pane == RowPane::Objects
                                        && this.objects_selection.contains(&drop_name);
                                    let mut names = if selected {
                                        this.objects_selection.items()
                                    } else {
                                        Vec::new()
                                    };
                                    if names.is_empty() {
                                        names.push(drop_name.clone());
                                    }
                                    this.delete_confirm = Some(DeleteConfirm::Tables {
                                        connection_index: ci,
                                        database_index: di,
                                        names,
                                    });
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(
                            self.context_item(
                                "table-empty",
                                t!(if documents {
                                    "object.empty_collection"
                                } else {
                                    "object.empty_table"
                                })
                                .to_string(),
                                cx.listener(move |this, _event, _window, cx| {
                                    this.context_menu = None;
                                    let selected = pane == RowPane::Objects
                                        && this.objects_selection.contains(&empty_name);
                                    let mut names = if selected {
                                        this.objects_selection.items()
                                    } else {
                                        Vec::new()
                                    };
                                    if names.is_empty() {
                                        names.push(empty_name.clone());
                                    }
                                    this.delete_confirm = Some(if names.len() == 1 {
                                        DeleteConfirm::Table {
                                            connection_index: ci,
                                            database_index: di,
                                            name: names.remove(0),
                                            operation: TableOperation::Empty,
                                        }
                                    } else {
                                        DeleteConfirm::TablesOperation {
                                            connection_index: ci,
                                            database_index: di,
                                            names,
                                            operation: TableOperation::Empty,
                                        }
                                    });
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(
                            self.context_item(
                                "table-truncate",
                                t!(if documents {
                                    "object.truncate_collection"
                                } else {
                                    "object.truncate_table"
                                })
                                .to_string(),
                                cx.listener(move |this, _event, _window, cx| {
                                    this.context_menu = None;
                                    let selected = pane == RowPane::Objects
                                        && this.objects_selection.contains(&truncate_name);
                                    let mut names = if selected {
                                        this.objects_selection.items()
                                    } else {
                                        Vec::new()
                                    };
                                    if names.is_empty() {
                                        names.push(truncate_name.clone());
                                    }
                                    this.delete_confirm = Some(if names.len() == 1 {
                                        DeleteConfirm::Table {
                                            connection_index: ci,
                                            database_index: di,
                                            name: names.remove(0),
                                            operation: TableOperation::Truncate,
                                        }
                                    } else {
                                        DeleteConfirm::TablesOperation {
                                            connection_index: ci,
                                            database_index: di,
                                            names,
                                            operation: TableOperation::Truncate,
                                        }
                                    });
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(PopupMenuItem::separator())
                        .child(
                            self.context_item(
                                "table-rename",
                                t!(if documents {
                                    "object.rename_collection"
                                } else {
                                    "object.rename_table"
                                })
                                .to_string(),
                                cx.listener(move |this, _event, window, cx| {
                                    this.context_menu = None;
                                    this.begin_rename_table(
                                        pane,
                                        ci,
                                        di,
                                        rename_name.clone(),
                                        is_view,
                                        window,
                                        cx,
                                    );
                                    this.notify_rename_pane(pane, cx);
                                    cx.notify();
                                }),
                            ),
                        );
                }
                // A SQL table/view dumps its own script: the database menu's 转储 SQL 文件 narrowed
                // to the right-clicked object. A document store speaks no SQL and a Redis key has
                // neither a DDL nor a data script, so neither offers it.
                if !key_value && !documents {
                    // DBeaver's Generate SQL: SELECT / INSERT / UPDATE / DELETE / DDL into a fresh
                    // query tab. A view has no rows of its own, so the write forms are skipped.
                    let mut entries = vec![(String::from("SELECT"), GenSqlKind::Select)];
                    if !is_view {
                        entries.push((String::from("INSERT"), GenSqlKind::Insert));
                        entries.push((String::from("UPDATE"), GenSqlKind::Update));
                        entries.push((String::from("DELETE"), GenSqlKind::Delete));
                    }
                    entries.push((String::from("DDL"), GenSqlKind::Ddl));
                    items = items
                        .child(self.generate_sql_submenu_item(
                            ci,
                            di,
                            name.clone(),
                            entries,
                            window,
                            cx,
                        ))
                        .child(PopupMenuItem::separator())
                        .child(self.dump_sql_submenu_item(
                            ci,
                            di,
                            Some(name.clone()),
                            None,
                            is_view,
                            window,
                            cx,
                        ));
                }
                items = items
                    .child(PopupMenuItem::separator())
                    .child(self.context_item(
                        "table-refresh",
                        t!("connection.refresh").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            let category = if is_view {
                                Category::Views
                            } else {
                                Category::Tables
                            };
                            this.refresh_object_category(category, ci, di, cx);
                        }),
                    ));
                // 对象信息 opens the right-hand details pane for this table/view/collection. A
                // Redis key has no catalog entry to describe (no status and no DDL), so it is not
                // offered there.
                if !key_value {
                    items = items.child(self.context_item(
                        "table-info",
                        t!("object.object_info").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.open_table_info(ci, di, info_name.clone(), cx);
                        }),
                    ));
                    // 设置备注 pins a local overlay note beside the tree row (like the
                    // connection/database remarks); it never touches the database's own comment.
                    let remark_name = name.clone();
                    items = items
                        .child(PopupMenuItem::separator())
                        .child(self.context_item(
                            "table-remark",
                            t!("table.set_remark").to_string(),
                            cx.listener(move |this, _event, _window, cx| {
                                this.context_menu = None;
                                this.open_table_remark(ci, di, &remark_name, cx);
                            }),
                        ));
                }
                // 添加书签 pins the table/view into the sidebar's bottom resources pane.
                {
                    let bookmark_name = name.clone();
                    items = items
                        .child(PopupMenuItem::separator())
                        .child(self.context_item(
                            "table-add-bookmark",
                            t!("resources.add_bookmark").to_string(),
                            cx.listener(move |this, _event, _window, cx| {
                                this.context_menu = None;
                                let Some(database) = this.database_name(ci, di) else {
                                    return;
                                };
                                this.add_bookmark_from_table(
                                    ci,
                                    database,
                                    bookmark_name.clone(),
                                    is_view,
                                    cx,
                                );
                            }),
                        ));
                }
            }
            ContextTarget::TableCategory {
                connection_index,
                database_index,
                schema,
            } => {
                let ci = *connection_index;
                let di = *database_index;
                let _ = schema;
                let new_database = self.database_name(ci, di);
                let documents = self.driver_supports(ci, DriverCapability::Documents);
                if documents {
                    items = items
                        .child(self.context_item(
                            "tablecat-new",
                            t!("object.new_collection").to_string(),
                            cx.listener(move |this, _event, _window, cx| {
                                this.context_menu = None;
                                this.open_new_collection(ci, di, cx);
                            }),
                        ))
                        .child(PopupMenuItem::separator());
                } else if self.driver_supports_table_designer(ci) {
                    items = items
                        .child(self.context_item(
                            "tablecat-new",
                            t!("object.new_table").to_string(),
                            cx.listener(move |this, _event, _window, cx| {
                                this.context_menu = None;
                                let Some(database) = new_database.clone() else {
                                    return;
                                };
                                this.open_new_table(ci, database, cx);
                            }),
                        ))
                        .child(PopupMenuItem::separator());
                }
                items = items
                    .child(self.context_item(
                        "tablecat-import",
                        t!("object.import_wizard").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.open_import_wizard(ci, di, None, cx);
                        }),
                    ))
                    .child(self.context_item(
                        "tablecat-export",
                        t!("object.export_wizard").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.open_export_wizard(ci, di, &[], cx);
                        }),
                    ))
                    .child(PopupMenuItem::separator())
                    .child(self.context_item(
                        "tablecat-refresh",
                        t!("connection.refresh").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.refresh_object_category(Category::Tables, ci, di, cx);
                        }),
                    ));
            }
            ContextTarget::ObjectCategory {
                connection_index,
                database_index,
                category,
            } => {
                let ci = *connection_index;
                let di = *database_index;
                let category = *category;
                items = items.child(self.context_item(
                    "objcat-refresh",
                    t!("connection.refresh").to_string(),
                    cx.listener(move |this, _event, _window, cx| {
                        this.context_menu = None;
                        match category {
                            Category::Queries => this.refresh_query_files_feedback(cx),
                            Category::Backups => this.refresh_selected_backup(cx),
                            other => this.refresh_object_category(other, ci, di, cx),
                        }
                    }),
                ));
            }
            ContextTarget::Routine {
                connection_index,
                database_index,
                name,
                kind,
            } => {
                let ci = *connection_index;
                let di = *database_index;
                let kind = *kind;
                let design_name = name.clone();
                let run_name = name.clone();
                let drop_name = name.clone();
                items = items
                    .child(self.context_item(
                        "routine-design",
                        t!("routine.design").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            let Some(database) = this.database_name(ci, di) else {
                                return;
                            };
                            this.open_routine_by_name(ci, database, design_name.clone(), kind, cx);
                        }),
                    ))
                    .child(self.context_item(
                        "routine-run",
                        t!("routine.run").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            let Some(database) = this.database_name(ci, di) else {
                                return;
                            };
                            this.run_routine_by_name(ci, database, kind, run_name.clone(), cx);
                        }),
                    ))
                    .child(PopupMenuItem::separator())
                    .child(self.context_item(
                        "routine-delete",
                        t!("routine.delete").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.confirm_delete_routine(ci, di, drop_name.clone(), kind, cx);
                        }),
                    ))
                    .child(PopupMenuItem::separator())
                    .child(self.context_item(
                        "routine-refresh",
                        t!("connection.refresh").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.refresh_object_category(Category::Functions, ci, di, cx);
                        }),
                    ));
            }
            ContextTarget::NewRoutine {
                connection_index,
                database_index,
            } => {
                let ci = *connection_index;
                let di = *database_index;
                items = items
                    .child(self.context_item(
                        "new-function",
                        t!("routine.new_function").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            let Some(database) = this.database_name(ci, di) else {
                                return;
                            };
                            this.open_new_routine(ci, database, RoutineKind::Function, cx);
                        }),
                    ))
                    .child(self.context_item(
                        "new-procedure",
                        t!("routine.new_procedure").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            let Some(database) = this.database_name(ci, di) else {
                                return;
                            };
                            this.open_new_routine(ci, database, RoutineKind::Procedure, cx);
                        }),
                    ));
            }
            ContextTarget::BackupFile { index } => {
                let index = *index;
                items = items
                    .child(self.context_item(
                        "backup-ctx-restore",
                        t!("backup.restore").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.open_restore_backup(index, cx);
                        }),
                    ))
                    .child(self.context_item(
                        "backup-ctx-new",
                        t!("backup.new").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.open_new_backup(cx);
                        }),
                    ))
                    .child(self.context_item(
                        "backup-ctx-delete",
                        t!("backup.delete").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.backup_selected = Some(BackupSelection::File(index));
                            this.confirm_delete_backup(cx);
                        }),
                    ))
                    .child(PopupMenuItem::separator())
                    .child(self.context_item(
                        "backup-ctx-extract",
                        t!("backup.extract_sql").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.open_extract_sql(index, cx);
                        }),
                    ))
                    .child(PopupMenuItem::separator())
                    .child(self.context_item(
                        "backup-ctx-copy",
                        t!("backup.copy").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.copy_backup_file(index);
                            cx.notify();
                        }),
                    ))
                    .child(self.context_item(
                        "backup-ctx-rename",
                        t!("backup.rename").to_string(),
                        cx.listener(move |this, _event, window, cx| {
                            this.context_menu = None;
                            this.begin_backup_rename(BackupSelection::File(index), window, cx);
                        }),
                    ))
                    .child(PopupMenuItem::separator())
                    .child(self.context_item(
                        "backup-ctx-reveal",
                        t!("backup.reveal").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.reveal_backup(index);
                            cx.notify();
                        }),
                    ))
                    .child(PopupMenuItem::separator())
                    .child(self.context_item(
                        "backup-ctx-refresh",
                        t!("connection.refresh").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.refresh_selected_backup(cx);
                        }),
                    ))
                    .child(self.context_item(
                        "backup-ctx-info",
                        t!("backup.object_info").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.open_backup_info(index, cx);
                        }),
                    ));
            }
            ContextTarget::BackupConfig { index } => {
                let index = *index;
                items = items
                    .child(self.context_item(
                        "backup-config-ctx-delete",
                        t!("backup.delete").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.backup_selected = Some(BackupSelection::Config(index));
                            this.confirm_delete_backup(cx);
                        }),
                    ))
                    .child(self.context_item(
                        "backup-config-ctx-rename",
                        t!("backup.rename").to_string(),
                        cx.listener(move |this, _event, window, cx| {
                            this.context_menu = None;
                            this.begin_backup_rename(BackupSelection::Config(index), window, cx);
                        }),
                    ))
                    .child(PopupMenuItem::separator())
                    .child(self.context_item(
                        "backup-config-ctx-refresh",
                        t!("connection.refresh").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.refresh_selected_backup(cx);
                        }),
                    ))
                    .child(self.context_item(
                        "backup-config-ctx-info",
                        t!("backup.object_info").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.backup_selected = Some(BackupSelection::Config(index));
                            this.set_info_open(true, cx);
                        }),
                    ));
            }
            ContextTarget::QueryFile { index } => {
                let index = *index;
                items = items
                    .child(self.context_item(
                        "queryfile-ctx-open",
                        t!("query.open_query").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.open_saved_query(index, cx);
                        }),
                    ))
                    .child(self.context_item(
                        "queryfile-ctx-delete",
                        t!("query.delete_query").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.select_query_one(index);
                            this.confirm_delete_saved_query(index, cx);
                        }),
                    ))
                    .child(PopupMenuItem::separator())
                    .child(self.context_item(
                        "queryfile-ctx-copy",
                        t!("backup.copy").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.copy_query_file(index);
                            cx.notify();
                        }),
                    ))
                    .child(self.context_item(
                        "queryfile-ctx-rename",
                        t!("backup.rename").to_string(),
                        cx.listener(move |this, _event, window, cx| {
                            this.context_menu = None;
                            this.begin_rename_query(index, window, cx);
                        }),
                    ))
                    .child(PopupMenuItem::separator())
                    .child(self.context_item(
                        "queryfile-ctx-reveal",
                        t!("backup.reveal").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.reveal_query(index);
                            cx.notify();
                        }),
                    ))
                    .child(PopupMenuItem::separator())
                    .child(self.context_item(
                        "queryfile-ctx-refresh",
                        t!("connection.refresh").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.refresh_selected_query(cx);
                        }),
                    ))
                    .child(self.context_item(
                        "queryfile-ctx-info",
                        t!("backup.object_info").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.open_query_info(index, cx);
                        }),
                    ));
            }
            ContextTarget::BackupList => {
                items = items
                    .child(self.context_item(
                        "backuplist-ctx-new",
                        t!("backup.new").to_string(),
                        cx.listener(|this, _event, _window, cx| {
                            this.context_menu = None;
                            this.open_new_backup(cx);
                        }),
                    ))
                    .child(PopupMenuItem::separator())
                    .child(self.context_item(
                        "backuplist-ctx-reveal",
                        t!("backup.reveal").to_string(),
                        cx.listener(|this, _event, _window, cx| {
                            this.context_menu = None;
                            this.reveal_backup_folder(cx);
                        }),
                    ))
                    .child(PopupMenuItem::separator())
                    .child(self.context_item(
                        "backuplist-ctx-refresh",
                        t!("connection.refresh").to_string(),
                        cx.listener(|this, _event, _window, cx| {
                            this.context_menu = None;
                            this.refresh_selected_backup(cx);
                        }),
                    ));
            }
            ContextTarget::UserList => {
                items = items.child(self.context_item(
                    "userlist-ctx-refresh",
                    t!("connection.refresh").to_string(),
                    cx.listener(|this, _event, _window, cx| {
                        this.context_menu = None;
                        this.refresh_users_feedback(cx);
                    }),
                ));
            }
            ContextTarget::QueryList => {
                items = items
                    .child(self.context_item(
                        "querylist-ctx-new",
                        t!("main.new_query").to_string(),
                        cx.listener(|this, _event, _window, cx| {
                            this.context_menu = None;
                            this.open_new_query(cx);
                        }),
                    ))
                    .child(PopupMenuItem::separator())
                    .child(self.context_item(
                        "querylist-ctx-reveal",
                        t!("backup.reveal").to_string(),
                        cx.listener(|this, _event, _window, cx| {
                            this.context_menu = None;
                            this.reveal_query_folder(cx);
                        }),
                    ))
                    .child(PopupMenuItem::separator())
                    .child(self.context_item(
                        "querylist-ctx-refresh",
                        t!("connection.refresh").to_string(),
                        cx.listener(|this, _event, _window, cx| {
                            this.context_menu = None;
                            this.refresh_selected_query(cx);
                        }),
                    ));
            }
            ContextTarget::FindAllConfig { grid_id } => {
                let grid_id = *grid_id;
                let interactive = self.grid_find_all_interactive;
                let grid = self
                    .grids
                    .iter()
                    .find(|grid| grid.read(cx).state.id == grid_id)
                    .cloned();
                items = items
                    .child(
                        PopupMenuItem::new(t!("grid.find.config_filter_while_typing").to_string())
                            .checked(interactive)
                            .on_click(cx.listener(|this, _event, _window, cx| {
                                this.context_menu = None;
                                this.grid_find_all_interactive = true;
                                this.schedule_settings_save(cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        PopupMenuItem::new(t!("grid.find.config_filter_explicit").to_string())
                            .checked(!interactive)
                            .on_click(cx.listener(move |this, _event, _window, cx| {
                                this.context_menu = None;
                                this.grid_find_all_interactive = false;
                                this.schedule_settings_save(cx);
                                // DBeaver's setEnableInteractiveFilter(false) unchecks the Find
                                // All button but keeps an applied quick filter until close.
                                if let Some(grid) = grid.clone() {
                                    grid.update(cx, |grid, cx| {
                                        grid.find_all_active = false;
                                        cx.notify();
                                    });
                                }
                                cx.notify();
                            })),
                    );
            }
            // The value viewer's 显示为 menu (DBeaver's ContentTypeSwitchAction): the applicable
            // representations (a radio list; the current one is checked), then the editor
            // settings DBeaver's AbstractTextPanelEditor.contributeSettings adds.
            ContextTarget::GridValueViewAs { grid_id } => {
                let grid_id = *grid_id;
                let grid = self
                    .grids
                    .iter()
                    .find(|grid| grid.read(cx).state.id == grid_id)
                    .cloned();
                if let Some(grid) = grid {
                    // Read the editor settings off `self`: the menu is built during AppView's
                    // own render, where reading the AppView entity back would panic.
                    let (_, wrap, auto_format, minify) = self.value_viewer_settings();
                    if let Some(model) =
                        grid.read(cx).value_view_as_model(wrap, auto_format, minify)
                    {
                        for (view, _) in model.applicable {
                            let item = PopupMenuItem::new(t!(view.label_key()).to_string())
                                .checked(view == model.current);
                            items = items.child(if view == model.current {
                                item
                            } else {
                                item.on_click(Self::grid_menu_action(&grid, move |grid, cx| {
                                    grid.set_value_view(view, cx)
                                }))
                            });
                        }
                        if model.text_editor {
                            items = items.child(PopupMenuItem::separator());
                            let toggles = [
                                (grid_value::ValueViewSetting::WordWrap, model.wrap, true),
                                (
                                    grid_value::ValueViewSetting::AutoFormat,
                                    model.auto_format,
                                    true,
                                ),
                                (
                                    grid_value::ValueViewSetting::Minify,
                                    model.minify,
                                    model.json,
                                ),
                            ];
                            for (setting, checked, shown) in toggles {
                                if !shown {
                                    continue;
                                }
                                items = items.child(
                                    PopupMenuItem::new(t!(setting.label_key()).to_string())
                                        .checked(checked)
                                        .on_click(cx.listener(move |this, _event, _window, cx| {
                                            this.context_menu = None;
                                            this.set_value_view_setting(setting, !checked, cx);
                                        })),
                                );
                            }
                        }
                    }
                }
            }
            // The value viewer's 保存 menu (DBeaver's SaveValueAction): 保存, then the
            // 自动应用值 check box (RS_EDIT_AUTO_UPDATE_VALUE).
            ContextTarget::GridValueSave { grid_id } => {
                let grid_id = *grid_id;
                let grid = self
                    .grids
                    .iter()
                    .find(|grid| grid.read(cx).state.id == grid_id)
                    .cloned();
                if let Some(grid) = grid {
                    let auto_apply = self.grid_value_auto_apply;
                    items = items
                        .child(
                            PopupMenuItem::new(t!("grid.value.save").to_string()).on_click(
                                Self::grid_menu_action(&grid, |grid, cx| grid.value_panel_save(cx)),
                            ),
                        )
                        .child(PopupMenuItem::separator())
                        .child(
                            PopupMenuItem::new(t!("grid.value.auto_apply").to_string())
                                .checked(auto_apply)
                                .on_click(cx.listener(move |this, _event, _window, cx| {
                                    this.context_menu = None;
                                    this.set_value_auto_apply(!auto_apply, cx);
                                })),
                        );
                }
            }
            ContextTarget::Grid { grid_id, cell } => {
                let grid_id = *grid_id;
                let cell = *cell;
                let grid = self
                    .grids
                    .iter()
                    .find(|grid| grid.read(cx).state.id == grid_id)
                    .cloned();
                if let Some(grid) = grid {
                    let (
                        has_selection,
                        editable,
                        deletable,
                        key_value,
                        documents,
                        record_mode,
                        referenceable,
                        virtualizable,
                        can_record,
                        can_add,
                        can_filter,
                        busy,
                        column,
                        column_name,
                        sort_direction,
                        can_export,
                        paged,
                        at_first,
                        can_next,
                        can_last,
                        can_count,
                        row_first,
                        row_prev,
                        row_next,
                        row_last,
                        can_fetch,
                    ) = {
                        let g = grid.read(cx);
                        let referenceable = !g.state.table.is_empty()
                            && !g.state.documents
                            && g.state.key_status.is_none();
                        // The clicked cell's column, else the active cell's one (a right-click on
                        // the row gutter keeps the current cell's column context, like DBeaver).
                        let column = cell
                            .map(|(_, column)| column)
                            .or_else(|| {
                                g.state
                                    .selection
                                    .as_ref()
                                    .map(|selection| selection.active_cursor().1)
                            })
                            .filter(|&column| column < g.state.visible_columns);
                        let column_name = column
                            .and_then(|column| g.state.columns.get(column))
                            .map(|column| column.name.clone());
                        let sort_direction = column_name
                            .as_deref()
                            .and_then(|name| g.column_sort_direction(name));
                        let busy = g.busy.is_some() || g.state.loading;
                        let paged = g.state.sql.is_none();
                        (
                            g.has_effective_selection(),
                            g.state.editable,
                            g.state.editable
                                && g.busy.is_none()
                                && g.has_effective_selection()
                                && !g.state.rows.is_empty(),
                            g.state.key_status.is_some(),
                            g.state.documents,
                            g.record_view.is_some(),
                            referenceable,
                            // Virtual structures key on a real table (connection id + table), so an
                            // ad-hoc query result with an inferred table has nowhere to store them.
                            referenceable
                                && g.state.sql.is_none()
                                && !g.state.connection_id.is_empty(),
                            !g.state.all_columns.is_empty()
                                && (g.record_view.is_some() || g.display_row_count() > 0),
                            g.state.editable
                                && g.busy.is_none()
                                && g.state.visible_columns > 0
                                && !g.state.loading,
                            // Filters and ordering address a real table page; query results and
                            // key-value overviews have no server-side filter tree to edit.
                            g.state.sql.is_none() && g.state.key_status.is_none(),
                            busy,
                            column,
                            column_name,
                            sort_direction,
                            g.state.sql.is_none() && !g.state.all_columns.is_empty(),
                            paged,
                            g.state.page_index == 0,
                            paged && !busy && g.state.has_next(),
                            paged
                                && !busy
                                && g.state
                                    .last_page()
                                    .is_some_and(|last| last > g.state.page_index),
                            paged
                                && g.state.total_rows.is_none()
                                && !g.state.rows.is_empty()
                                && !g.state.loading,
                            !busy && g.row_nav_enabled(super::grid_fetch::RowNav::First),
                            !busy && g.row_nav_enabled(super::grid_fetch::RowNav::Previous),
                            !busy && g.row_nav_enabled(super::grid_fetch::RowNav::Next),
                            !busy && g.row_nav_enabled(super::grid_fetch::RowNav::Last),
                            g.can_fetch_more(),
                        )
                    };
                    let delete_label = if key_value {
                        t!("redis.key.delete_selected").to_string()
                    } else {
                        t!("grid.delete_rows").to_string()
                    };

                    // DBeaver's result-set context menu: Copy, Copy as, Paste, Generate SQL,
                    // Filters, Order, Navigate, Edit, View, Layout, Virtual structure, Export,
                    // Refresh.
                    let os = cx.platform_info().os;
                    let copy_label = t!("grid.copy").to_string();
                    items = items.child(if has_selection {
                        self.context_item_shortcut(
                            "grid-ctx-copy",
                            copy_label.clone(),
                            Some("Ctrl+C".to_string()),
                            Self::grid_menu_action(&grid, |grid, cx| grid.copy_selection(cx)),
                        )
                    } else {
                        self.context_item_disabled("grid-ctx-copy", copy_label)
                    });
                    let copy_special_label = t!("grid.copy_special.menu").to_string();
                    items = items.child(if has_selection {
                        self.context_item_shortcut(
                            "grid-ctx-copy-special",
                            copy_special_label.clone(),
                            self.command_shortcut_label("grid.copy_special", os),
                            Self::grid_menu_action(&grid, |grid, cx| {
                                grid.open_copy_special_dialog(cx)
                            }),
                        )
                    } else {
                        self.context_item_disabled("grid-ctx-copy-special", copy_special_label)
                    });

                    let mut copy_as = MenuItemList::new();
                    copy_as = copy_as.child(if !key_value && has_selection {
                        self.context_item(
                            "grid-ctx-copy-insert",
                            t!("grid.context.copy_insert").to_string(),
                            Self::grid_menu_action(&grid, |grid, cx| {
                                grid.copy_selection_as_insert(cx)
                            }),
                        )
                    } else {
                        self.context_item_disabled(
                            "grid-ctx-copy-insert",
                            t!("grid.context.copy_insert").to_string(),
                        )
                    });
                    copy_as = copy_as.child(if has_selection {
                        self.context_item(
                            "grid-ctx-copy-columns",
                            t!("grid.context.copy_columns").to_string(),
                            Self::grid_menu_action(&grid, |grid, cx| {
                                grid.copy_selected_column_names(cx)
                            }),
                        )
                    } else {
                        self.context_item_disabled(
                            "grid-ctx-copy-columns",
                            t!("grid.context.copy_columns").to_string(),
                        )
                    });
                    copy_as = copy_as.child(if has_selection {
                        self.context_item(
                            "grid-ctx-copy-rows",
                            t!("grid.context.copy_rows").to_string(),
                            Self::grid_menu_action(&grid, |grid, cx| {
                                grid.copy_selected_row_numbers(cx)
                            }),
                        )
                    } else {
                        self.context_item_disabled(
                            "grid-ctx-copy-rows",
                            t!("grid.context.copy_rows").to_string(),
                        )
                    });
                    items = items.child(self.grid_submenu_item(
                        t!("grid.context.copy_as").to_string(),
                        copy_as,
                        window,
                        cx,
                    ));

                    let paste_label = t!("grid.paste").to_string();
                    items = items.child(if editable {
                        self.context_item_shortcut(
                            "grid-ctx-paste",
                            paste_label.clone(),
                            Some("Ctrl+V".to_string()),
                            Self::grid_menu_action(&grid, |grid, cx| grid.paste_clipboard(cx)),
                        )
                    } else {
                        self.context_item_disabled("grid-ctx-paste", paste_label)
                    });
                    let paste_special_label = t!("grid.paste_special.menu").to_string();
                    items = items.child(if editable {
                        self.context_item_shortcut(
                            "grid-ctx-paste-special",
                            paste_special_label.clone(),
                            self.command_shortcut_label("grid.paste_special", os),
                            Self::grid_menu_action(&grid, |grid, cx| {
                                grid.open_paste_special_dialog(cx)
                            }),
                        )
                    } else {
                        self.context_item_disabled("grid-ctx-paste-special", paste_special_label)
                    });

                    if !key_value && !documents && has_selection {
                        items = items.child(self.grid_generate_sql_submenu_item(
                            grid.clone(),
                            window,
                            cx,
                        ));
                    }

                    items = items.child(PopupMenuItem::separator());

                    if can_filter {
                        let filter_items = self.grid_filter_menu_items(grid_id, column, &grid, cx);
                        items = items.child(self.grid_submenu_item(
                            t!("grid.context.filters").to_string(),
                            filter_items,
                            window,
                            cx,
                        ));
                    }

                    if can_filter && let Some(name) = column_name.as_deref() {
                        let mut order = MenuItemList::new()
                            .child(self.column_menu_sort_item(&grid, name, false, cx))
                            .child(self.column_menu_sort_item(&grid, name, true, cx));
                        if sort_direction.is_some() {
                            let column = name.to_string();
                            order = order.child(self.context_item(
                                "grid-ctx-unsort",
                                t!("grid.column_menu.unsort", column = name).to_string(),
                                Self::grid_menu_action(&grid, move |grid, cx| {
                                    grid.set_column_sort(&column, None, cx)
                                }),
                            ));
                        }
                        items = items.child(self.grid_submenu_item(
                            t!("grid.context.order").to_string(),
                            order,
                            window,
                            cx,
                        ));
                    }

                    let mut navigate = MenuItemList::new();
                    let mut has_navigate = false;
                    if referenceable {
                        let for_reference = grid.clone();
                        navigate = navigate.child(self.grid_references_submenu_item(
                            for_reference,
                            cell,
                            window,
                            cx,
                        ));
                        has_navigate = true;
                    }
                    if key_value {
                        if has_navigate {
                            navigate = navigate.child(PopupMenuItem::separator());
                        }
                        has_navigate = true;
                        let page_item =
                            |id: &'static str,
                             label: String,
                             enabled: bool,
                             action: &'static str| {
                                let grid = grid.clone();
                                let item = if enabled {
                                    self.context_item(
                                        id,
                                        label,
                                        Self::grid_menu_action(
                                            &grid,
                                            move |grid, cx| match action {
                                                "first" => grid.first_page(cx),
                                                "prev" => grid.prev_page(cx),
                                                "next" => grid.next_page(cx),
                                                "last" => grid.last_page(cx),
                                                _ => grid.calculate_row_count(cx),
                                            },
                                        ),
                                    )
                                } else {
                                    self.context_item_disabled(id, label)
                                };
                                item
                            };
                        navigate = navigate
                            .child(page_item(
                                "grid-ctx-first-page",
                                t!("grid.first_page").to_string(),
                                !at_first && !busy,
                                "first",
                            ))
                            .child(page_item(
                                "grid-ctx-prev-page",
                                t!("grid.prev_page").to_string(),
                                !at_first && !busy,
                                "prev",
                            ))
                            .child(page_item(
                                "grid-ctx-next-page",
                                t!("grid.next_page").to_string(),
                                can_next,
                                "next",
                            ))
                            .child(page_item(
                                "grid-ctx-last-page",
                                t!("grid.last_page").to_string(),
                                can_last,
                                "last",
                            ))
                            .child(page_item(
                                "grid-ctx-count-rows",
                                t!("grid.context.count_rows").to_string(),
                                can_count,
                                "count",
                            ));
                    } else {
                        if has_navigate {
                            navigate = navigate.child(PopupMenuItem::separator());
                        }
                        has_navigate = true;
                        let nav_item =
                            |id: &'static str,
                             label: String,
                             enabled: bool,
                             action: &'static str| {
                                let grid = grid.clone();
                                if enabled {
                                    self.context_item(
                                        id,
                                        label,
                                        Self::grid_menu_action(
                                            &grid,
                                            move |grid, cx| match action {
                                                "row_first" => grid.grid_row_nav(
                                                    super::grid_fetch::RowNav::First,
                                                    cx,
                                                ),
                                                "row_prev" => grid.grid_row_nav(
                                                    super::grid_fetch::RowNav::Previous,
                                                    cx,
                                                ),
                                                "row_next" => grid.grid_row_nav(
                                                    super::grid_fetch::RowNav::Next,
                                                    cx,
                                                ),
                                                "row_last" => grid.grid_row_nav(
                                                    super::grid_fetch::RowNav::Last,
                                                    cx,
                                                ),
                                                "fetch_page" => grid.fetch_next_page(cx),
                                                "fetch_all" => grid.read_all_data(cx),
                                                _ => grid.calculate_row_count(cx),
                                            },
                                        ),
                                    )
                                } else {
                                    self.context_item_disabled(id, label)
                                }
                            };
                        navigate = navigate
                            .child(nav_item(
                                "grid-ctx-row-first",
                                t!("grid.row_first").to_string(),
                                row_first,
                                "row_first",
                            ))
                            .child(nav_item(
                                "grid-ctx-row-prev",
                                t!("grid.row_previous").to_string(),
                                row_prev,
                                "row_prev",
                            ))
                            .child(nav_item(
                                "grid-ctx-row-next",
                                t!("grid.row_next").to_string(),
                                row_next,
                                "row_next",
                            ))
                            .child(nav_item(
                                "grid-ctx-row-last",
                                t!("grid.row_last").to_string(),
                                row_last,
                                "row_last",
                            ))
                            .child(PopupMenuItem::separator())
                            .child(nav_item(
                                "grid-ctx-fetch-page",
                                t!("menu.navigate.next_page").to_string(),
                                can_fetch && paged,
                                "fetch_page",
                            ))
                            .child(nav_item(
                                "grid-ctx-fetch-all",
                                t!("grid.fetch_all").to_string(),
                                can_fetch,
                                "fetch_all",
                            ))
                            .child(nav_item(
                                "grid-ctx-count-rows",
                                t!("grid.context.count_rows").to_string(),
                                can_count,
                                "count",
                            ));
                    }
                    if has_navigate {
                        items = items.child(self.grid_submenu_item(
                            t!("grid.context.navigate").to_string(),
                            navigate,
                            window,
                            cx,
                        ));
                    }

                    let mut edit_menu = MenuItemList::new();
                    edit_menu = edit_menu.child(if has_selection {
                        self.context_item(
                            "grid-ctx-edit-value",
                            t!("grid.context.edit_value").to_string(),
                            Self::grid_window_menu_action(&grid, |grid, window, cx| {
                                grid.open_value_editor(window, cx)
                            }),
                        )
                    } else {
                        self.context_item_disabled(
                            "grid-ctx-edit-value",
                            t!("grid.context.edit_value").to_string(),
                        )
                    });
                    if !key_value {
                        edit_menu = edit_menu.child(if editable && has_selection {
                            self.context_item(
                                "grid-ctx-null",
                                t!("grid.set_null").to_string(),
                                Self::grid_menu_action(&grid, |grid, cx| {
                                    grid.set_selection_null(cx)
                                }),
                            )
                        } else {
                            self.context_item_disabled(
                                "grid-ctx-null",
                                t!("grid.set_null").to_string(),
                            )
                        });
                        let default_kind = column.and_then(|column| {
                            let grid = grid.read(cx);
                            let column = grid.state.columns.get(column)?;
                            super::grid_edit_ops::cell_default(
                                &column.data_type,
                                grid.state.dialect,
                            )
                            .map(|(kind, _)| kind)
                        });
                        let default_label = match default_kind {
                            Some(kind) => format!("{} ({})", t!("grid.set_default"), kind.label()),
                            None => t!("grid.set_default").to_string(),
                        };
                        edit_menu = edit_menu.child(
                            if editable && has_selection && default_kind.is_some() {
                                self.context_item_shortcut(
                                    "grid-ctx-default",
                                    default_label.clone(),
                                    self.command_shortcut_label("grid.set_default", os),
                                    Self::grid_menu_action(&grid, |grid, cx| {
                                        grid.set_selection_default(cx)
                                    }),
                                )
                            } else {
                                self.context_item_disabled("grid-ctx-default", default_label)
                            },
                        );
                        let reset_label = t!("grid.reset_cell").to_string();
                        edit_menu = edit_menu.child(if editable && has_selection {
                            self.context_item(
                                "grid-ctx-reset-cell",
                                reset_label.clone(),
                                Self::grid_menu_action(&grid, |grid, cx| {
                                    grid.reset_selection_changes(cx)
                                }),
                            )
                        } else {
                            self.context_item_disabled("grid-ctx-reset-cell", reset_label)
                        });
                    }
                    edit_menu = edit_menu.child(PopupMenuItem::separator());
                    edit_menu = edit_menu.child(if can_add && !key_value {
                        self.context_item_shortcut(
                            "grid-ctx-add-row",
                            t!("grid.add_row").to_string(),
                            self.command_shortcut_label("grid.insert_row", os),
                            Self::grid_window_menu_action(&grid, |grid, window, cx| {
                                grid.add_insert_row(window, cx)
                            }),
                        )
                    } else {
                        self.context_item_disabled(
                            "grid-ctx-add-row",
                            t!("grid.add_row").to_string(),
                        )
                    });
                    if !key_value {
                        edit_menu = edit_menu.child(if deletable {
                            self.context_item_shortcut(
                                "grid-ctx-duplicate",
                                t!("grid.duplicate_row").to_string(),
                                self.command_shortcut_label("grid.duplicate_row", os),
                                Self::grid_window_menu_action(&grid, |grid, window, cx| {
                                    grid.duplicate_row(window, cx)
                                }),
                            )
                        } else {
                            self.context_item_disabled(
                                "grid-ctx-duplicate",
                                t!("grid.duplicate_row").to_string(),
                            )
                        });
                    }
                    edit_menu = edit_menu.child(if deletable {
                        self.context_item_shortcut(
                            "grid-ctx-delete",
                            delete_label.clone(),
                            self.command_shortcut_label("grid.delete_row", os),
                            Self::grid_menu_action(&grid, |grid, cx| {
                                // Staging only marks the rows red; the DELETE runs on 保存.
                                grid.stage_delete_rows(cx)
                            }),
                        )
                    } else {
                        self.context_item_disabled("grid-ctx-delete", delete_label)
                    });
                    edit_menu = edit_menu.child(PopupMenuItem::separator());
                    let copy_above_label = t!("grid.copy_from_above").to_string();
                    edit_menu = edit_menu.child(if editable && has_selection && !key_value {
                        self.context_item_shortcut(
                            "grid-ctx-copy-above",
                            copy_above_label.clone(),
                            self.command_shortcut_label("grid.copy_from_above", os),
                            Self::grid_menu_action(&grid, |grid, cx| {
                                grid.copy_row_values(true, cx)
                            }),
                        )
                    } else {
                        self.context_item_disabled("grid-ctx-copy-above", copy_above_label)
                    });
                    let copy_below_label = t!("grid.copy_from_below").to_string();
                    edit_menu = edit_menu.child(if editable && has_selection && !key_value {
                        self.context_item_shortcut(
                            "grid-ctx-copy-below",
                            copy_below_label.clone(),
                            self.command_shortcut_label("grid.copy_from_below", os),
                            Self::grid_menu_action(&grid, |grid, cx| {
                                grid.copy_row_values(false, cx)
                            }),
                        )
                    } else {
                        self.context_item_disabled("grid-ctx-copy-below", copy_below_label)
                    });
                    items = items.child(self.grid_submenu_item(
                        t!("grid.context.edit").to_string(),
                        edit_menu,
                        window,
                        cx,
                    ));

                    let mut view_menu = MenuItemList::new();
                    view_menu = view_menu.child(self.context_item(
                        "grid-ctx-colors",
                        t!("grid.colors.customize").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.start_grid_colors_dialog(
                                grid_id,
                                cell.map(|(_, column)| column),
                                cx,
                            );
                            cx.notify();
                        }),
                    ));
                    items = items.child(self.grid_submenu_item(
                        t!("grid.context.view").to_string(),
                        view_menu,
                        window,
                        cx,
                    ));

                    let mut layout = MenuItemList::new();
                    let record_label = if record_mode {
                        t!("grid.record_view_exit").to_string()
                    } else {
                        t!("grid.record_view").to_string()
                    };
                    layout = layout.child(if can_record {
                        self.context_item(
                            "grid-ctx-record-view",
                            record_label.clone(),
                            Self::grid_window_menu_action(&grid, |grid, window, cx| {
                                grid.toggle_record_view(window, cx)
                            }),
                        )
                    } else {
                        self.context_item_disabled("grid-ctx-record-view", record_label)
                    });
                    let calc_label = t!("grid.context.calc_panel").to_string();
                    layout = layout.child(if !grid.read(cx).state.all_columns.is_empty() {
                        self.context_item(
                            "grid-ctx-calc",
                            calc_label.clone(),
                            Self::grid_window_menu_action(&grid, |grid, window, cx| {
                                grid.toggle_calc_panel(window, cx)
                            }),
                        )
                    } else {
                        self.context_item_disabled("grid-ctx-calc", calc_label)
                    });
                    let value_label = t!("grid.value.title").to_string();
                    layout = layout.child(if !grid.read(cx).state.all_columns.is_empty() {
                        self.context_item(
                            "grid-ctx-value-panel",
                            value_label.clone(),
                            Self::grid_window_menu_action(&grid, |grid, window, cx| {
                                grid.toggle_value_panel(window, cx)
                            }),
                        )
                    } else {
                        self.context_item_disabled("grid-ctx-value-panel", value_label)
                    });
                    items = items.child(self.grid_submenu_item(
                        t!("grid.context.layout").to_string(),
                        layout,
                        window,
                        cx,
                    ));

                    if virtualizable {
                        let for_virtual = grid.clone();
                        items =
                            items.child(self.grid_virtual_submenu_item(for_virtual, window, cx));
                    }

                    if can_export {
                        items = items.child(self.context_item(
                            "grid-ctx-export",
                            t!("grid.context.export_data").to_string(),
                            Self::grid_menu_action(&grid, |grid, cx| grid.open_grid_export(cx)),
                        ));
                    }

                    items = items
                        .child(PopupMenuItem::separator())
                        .child(self.context_item(
                            "grid-ctx-refresh",
                            t!("grid.refresh").to_string(),
                            Self::grid_menu_action(&grid, |grid, cx| grid.refresh(cx)),
                        ));
                }
            }
            // The 属性 pane's right-click object actions (DBeaver's editor: 创建/删除 on the
            // clicked row, 撤销修改 on an open session; the save itself is the pane's Ctrl+S,
            // so the menu carries no save). A read-only page's menu opens the edit session with
            // the action replayed once its schema is in.
            ContextTarget::PropsPage { grid_id, page, row } => {
                let grid_id = *grid_id;
                let page = *page;
                let row = *row;
                // The 分区 page only enters edit mode where the driver can save the clause.
                if page == GridPropsPage::Partitions
                    && !self.grid_supports_partition_edit(grid_id, cx)
                {
                    return items;
                }
                // One create per list (the 约束 page offers both its 唯一键 and 检查 lists);
                // 分区 is a single clause, so it has no row actions.
                let (creates, deletes): (Vec<(PropsEditSection, String)>, _) = match page {
                    GridPropsPage::Columns => (
                        vec![(
                            PropsEditSection::Columns,
                            t!("grid.props.add_column").to_string(),
                        )],
                        vec![(
                            PropsEditSection::Columns,
                            t!("grid.props.delete_column").to_string(),
                        )],
                    ),
                    GridPropsPage::Constraints => (
                        vec![
                            (
                                PropsEditSection::UniqueKeys,
                                t!("grid.props.add_unique_key").to_string(),
                            ),
                            (
                                PropsEditSection::Checks,
                                t!("grid.props.add_check").to_string(),
                            ),
                        ],
                        vec![
                            (
                                PropsEditSection::UniqueKeys,
                                t!("grid.props.delete_unique_key").to_string(),
                            ),
                            (
                                PropsEditSection::Checks,
                                t!("grid.props.delete_check").to_string(),
                            ),
                        ],
                    ),
                    GridPropsPage::ForeignKeys => (
                        vec![(
                            PropsEditSection::ForeignKeys,
                            t!("grid.props.add_foreign_key").to_string(),
                        )],
                        vec![(
                            PropsEditSection::ForeignKeys,
                            t!("grid.props.delete_foreign_key").to_string(),
                        )],
                    ),
                    GridPropsPage::Indexes => (
                        vec![(
                            PropsEditSection::Indexes,
                            t!("grid.props.add_index").to_string(),
                        )],
                        vec![(
                            PropsEditSection::Indexes,
                            t!("grid.props.delete_index").to_string(),
                        )],
                    ),
                    GridPropsPage::Triggers => (
                        vec![(
                            PropsEditSection::Triggers,
                            t!("grid.props.add_trigger").to_string(),
                        )],
                        vec![(
                            PropsEditSection::Triggers,
                            t!("grid.props.delete_trigger").to_string(),
                        )],
                    ),
                    _ => (Vec::new(), Vec::new()),
                };
                // The read-only pages (依赖关系 / 参考 / 权限 / ...) have no object actions: no
                // menu rather than an empty one. 分区's menu is the 编辑分区 entry alone.
                if creates.is_empty() && row.is_none() && page != GridPropsPage::Partitions {
                    return items;
                }
                if page == GridPropsPage::Partitions {
                    // 编辑分区: open (or reuse) the clause's edit session; no row actions.
                    items = items.child(self.context_item(
                        "props-edit-partition",
                        t!("grid.props.edit_partition").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            if !this.props_column_edits.contains_key(&grid_id) {
                                this.begin_props_columns_edit(grid_id, None, cx);
                            }
                            cx.notify();
                        }),
                    ));
                }
                for (section, label) in creates {
                    let id = format!("props-create-{}", props_menu_section_id(section));
                    items = items.child(self.context_item(
                        id,
                        label,
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            if this.props_column_edits.contains_key(&grid_id) {
                                this.props_edit_add_row(grid_id, section, cx);
                            } else {
                                this.begin_props_columns_edit(
                                    grid_id,
                                    Some(PropsPendingAction::AddRow(section)),
                                    cx,
                                );
                            }
                            cx.notify();
                        }),
                    ));
                }
                // A delete needs a row: it acts on the clicked one (select then drop, the
                // selection following the click as DBeaver's does).
                if let Some((section, clicked)) = row {
                    if let Some((_, label)) = deletes
                        .iter()
                        .find(|(delete_section, _)| delete_section == &section)
                    {
                        let label = label.clone();
                        items = items.child(self.context_item(
                            "props-delete-row",
                            label,
                            cx.listener(move |this, _event, _window, cx| {
                                this.context_menu = None;
                                if this.props_column_edits.contains_key(&grid_id) {
                                    this.props_edit_select_row(grid_id, section, clicked, cx);
                                    this.props_edit_delete_row(grid_id, section, cx);
                                } else {
                                    this.begin_props_columns_edit(
                                        grid_id,
                                        Some(PropsPendingAction::DeleteRow(section, clicked)),
                                        cx,
                                    );
                                }
                                cx.notify();
                            }),
                        ));
                    }
                }
            }
            ContextTarget::GridColumnMenu { grid_id, column } => {
                // DBeaver's column menu (the header funnel): built from a snapshot of the column.
                items = self.grid_column_menu_items(*grid_id, *column, cx);
            }
            ContextTarget::GridHeader { grid_id, column } => {
                let grid_id = *grid_id;
                let column = *column;
                let grid = self
                    .grids
                    .iter()
                    .find(|grid| grid.read(cx).state.id == grid_id)
                    .cloned();
                if let Some(grid) = grid {
                    let (
                        valid,
                        on_frozen_column,
                        has_frozen,
                        can_hide,
                        referenceable,
                        virtualizable,
                    ) = {
                        let g = grid.read(cx);
                        let referenceable = !g.state.table.is_empty()
                            && !g.state.documents
                            && g.state.key_status.is_none();
                        (
                            column < g.state.visible_columns,
                            g.state
                                .columns
                                .get(column)
                                .is_some_and(|column| g.state.is_frozen_column(&column.name)),
                            !g.state.frozen_columns.is_empty(),
                            g.state.sql.is_none() && g.state.visible_columns > 1,
                            referenceable,
                            referenceable
                                && g.state.sql.is_none()
                                && !g.state.connection_id.is_empty(),
                        )
                    };
                    let for_freeze = grid.clone();
                    let for_unfreeze = grid.clone();
                    let for_unfreeze_all = grid.clone();
                    let for_hide = grid.clone();
                    let for_refresh = grid.clone();
                    items = items.child(if valid {
                        self.context_item(
                            "grid-head-colors",
                            t!("grid.colors.customize").to_string(),
                            cx.listener(move |this, _event, _window, cx| {
                                this.context_menu = None;
                                this.start_grid_colors_dialog(grid_id, Some(column), cx);
                                cx.notify();
                            }),
                        )
                    } else {
                        self.context_item_disabled(
                            "grid-head-colors",
                            t!("grid.colors.customize").to_string(),
                        )
                    });
                    if referenceable {
                        items = items.child(self.grid_references_submenu_item(
                            grid.clone(),
                            None,
                            window,
                            cx,
                        ));
                    }
                    if virtualizable {
                        items =
                            items.child(self.grid_virtual_submenu_item(grid.clone(), window, cx));
                    }
                    items = items.child(PopupMenuItem::separator());
                    // 冻结列 / 取消冻结 are one item: the frozen column itself offers 取消冻结,
                    // every other column offers 冻结列.
                    items = items.child(if on_frozen_column {
                        self.context_item(
                            "grid-head-unfreeze",
                            t!("grid.unfreeze_column").to_string(),
                            cx.listener(move |this, _event, _window, cx| {
                                this.context_menu = None;
                                for_unfreeze
                                    .update(cx, |grid, cx| grid.unfreeze_columns(column, cx));
                                cx.notify();
                            }),
                        )
                    } else if valid {
                        self.context_item(
                            "grid-head-freeze",
                            t!("grid.freeze_column").to_string(),
                            cx.listener(move |this, _event, _window, cx| {
                                this.context_menu = None;
                                for_freeze.update(cx, |grid, cx| grid.freeze_column(column, cx));
                                cx.notify();
                            }),
                        )
                    } else {
                        self.context_item_disabled(
                            "grid-head-freeze",
                            t!("grid.freeze_column").to_string(),
                        )
                    });
                    items = items.child(if has_frozen {
                        self.context_item(
                            "grid-head-unfreeze-all",
                            t!("grid.unfreeze_all_columns").to_string(),
                            cx.listener(move |this, _event, _window, cx| {
                                this.context_menu = None;
                                for_unfreeze_all
                                    .update(cx, |grid, cx| grid.unfreeze_all_columns(cx));
                                cx.notify();
                            }),
                        )
                    } else {
                        self.context_item_disabled(
                            "grid-head-unfreeze-all",
                            t!("grid.unfreeze_all_columns").to_string(),
                        )
                    });
                    items = items.child(if valid && can_hide {
                        self.context_item(
                            "grid-head-hide",
                            t!("grid.hide_column").to_string(),
                            cx.listener(move |this, _event, _window, cx| {
                                this.context_menu = None;
                                // `hide_column` must not update `AppView` through the grid's weak
                                // handle: this listener already runs inside an `AppView::update`,
                                // and re-entering the same entity aborts the app. Take the grid's
                                // new layout and store it from here instead.
                                let g = for_hide.read(cx);
                                let (connection_id, database, table) = (
                                    g.state.connection_id.clone(),
                                    g.state.database.clone(),
                                    g.state.table.clone(),
                                );
                                let layout = for_hide.update(cx, |grid, cx| {
                                    grid.hide_column(column, cx)
                                        .then(|| grid.field_layout_snapshot())
                                });
                                if let Some(layout) = layout
                                    && !connection_id.is_empty()
                                {
                                    this.set_field_layout(
                                        &connection_id,
                                        &database,
                                        &table,
                                        layout,
                                        cx,
                                    );
                                }
                                cx.notify();
                            }),
                        )
                    } else {
                        self.context_item_disabled(
                            "grid-head-hide",
                            t!("grid.hide_column").to_string(),
                        )
                    });
                    items = items
                        .child(PopupMenuItem::separator())
                        .child(self.context_item(
                            "grid-head-refresh",
                            t!("grid.refresh").to_string(),
                            cx.listener(move |this, _event, window, cx| {
                                this.context_menu = None;
                                let grid = for_refresh.clone();
                                cx.defer_in(window, move |_this, _window, cx| {
                                    grid.update(cx, |grid, cx| grid.refresh(cx));
                                });
                                cx.notify();
                            }),
                        ));
                }
            }
            ContextTarget::ResourceRoot { root } => {
                use super::resources::ResourceRootKind;

                let root = *root;
                items = items.child(self.context_item(
                    "res-new-folder",
                    t!("resources.new_folder").to_string(),
                    cx.listener(move |this, _event, window, cx| {
                        this.context_menu = None;
                        if root == ResourceRootKind::Scripts {
                            this.begin_scripts_folder_create(None, window, cx);
                        } else {
                            this.begin_resource_folder_create(root, None, window, cx);
                        }
                    }),
                ));
                if root == ResourceRootKind::Dashboards {
                    items = items.child(self.context_item(
                        "res-new-dashboard",
                        t!("resources.new_dashboard").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.begin_resource_dashboard_create(None, cx);
                        }),
                    ));
                }
                if root == ResourceRootKind::Scripts {
                    items = items.child(self.context_item(
                        "res-new-script",
                        t!("resources.new_script").to_string(),
                        cx.listener(move |this, _event, window, cx| {
                            this.context_menu = None;
                            this.begin_resource_script_create(None, window, cx);
                        }),
                    ));
                }
            }
            ContextTarget::ResourceNode { id } => {
                use super::resources::{
                    ResourceDeleteTarget, ResourceMoveSource, ResourceRenameTarget,
                    ResourceRootKind,
                };

                let id = *id;
                let kind = self.node_root(id);
                let is_folder = self.find_folder(id).is_some();
                let has_bookmark = self.find_bookmark(id).is_some();
                let has_dashboard = self.find_dashboard(id).is_some();
                if let Some(kind) = kind {
                    if is_folder {
                        items = items.child(self.context_item(
                            "res-node-new-folder",
                            t!("resources.new_folder").to_string(),
                            cx.listener(move |this, _event, window, cx| {
                                this.context_menu = None;
                                this.begin_resource_folder_create(kind, Some(id), window, cx);
                            }),
                        ));
                        if kind == ResourceRootKind::Dashboards {
                            items = items.child(self.context_item(
                                "res-node-new-dashboard",
                                t!("resources.new_dashboard").to_string(),
                                cx.listener(move |this, _event, _window, cx| {
                                    this.context_menu = None;
                                    this.begin_resource_dashboard_create(Some(id), cx);
                                }),
                            ));
                        }
                        items = items.child(PopupMenuItem::separator());
                    }
                    if has_bookmark {
                        items = items.child(self.context_item(
                            "res-node-open",
                            t!("resources.open").to_string(),
                            cx.listener(move |this, _event, _window, cx| {
                                this.context_menu = None;
                                if let Some(bookmark) = this.find_bookmark(id) {
                                    this.open_resource_bookmark(bookmark, cx);
                                }
                            }),
                        ));
                    }
                    if has_dashboard {
                        items = items.child(self.context_item(
                            "res-node-open",
                            t!("resources.open").to_string(),
                            cx.listener(move |this, _event, _window, cx| {
                                this.context_menu = None;
                                this.open_resource_dashboard(id, cx);
                            }),
                        ));
                    }
                    let rename_target = if is_folder {
                        ResourceRenameTarget::Folder(id)
                    } else if has_bookmark {
                        ResourceRenameTarget::Bookmark(id)
                    } else {
                        ResourceRenameTarget::Dashboard(id)
                    };
                    items = items.child(self.context_item(
                        "res-node-rename",
                        t!("resources.rename").to_string(),
                        cx.listener(move |this, _event, window, cx| {
                            this.context_menu = None;
                            this.begin_resource_rename(rename_target.clone(), window, cx);
                        }),
                    ));
                    let source = ResourceMoveSource::Node(id);
                    items = items.child(self.resource_move_menu_item(&source, window, cx));
                    let delete_target = if is_folder {
                        ResourceDeleteTarget::Folder(id)
                    } else if has_bookmark {
                        ResourceDeleteTarget::Bookmark(id)
                    } else {
                        ResourceDeleteTarget::Dashboard(id)
                    };
                    items = items.child(self.context_item(
                        "res-node-delete",
                        t!("resources.delete").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.request_resource_delete(delete_target.clone(), cx);
                        }),
                    ));
                }
            }
            ContextTarget::ResourceScript { path } => {
                use super::resources::{
                    ResourceDeleteTarget, ResourceMoveSource, ResourceRenameTarget,
                };

                let path = path.clone();
                let is_dir = self.config.scripts_dir().join(&path).is_dir();
                if is_dir {
                    let folder_parent = path.clone();
                    let script_parent = path.clone();
                    items = items
                        .child(self.context_item(
                            "res-script-new-folder",
                            t!("resources.new_folder").to_string(),
                            cx.listener(move |this, _event, window, cx| {
                                this.context_menu = None;
                                this.begin_scripts_folder_create(
                                    Some(folder_parent.clone()),
                                    window,
                                    cx,
                                );
                            }),
                        ))
                        .child(self.context_item(
                            "res-script-new-script",
                            t!("resources.new_script").to_string(),
                            cx.listener(move |this, _event, window, cx| {
                                this.context_menu = None;
                                this.begin_resource_script_create(
                                    Some(script_parent.clone()),
                                    window,
                                    cx,
                                );
                            }),
                        ))
                        .child(PopupMenuItem::separator());
                } else {
                    let open_path = path.clone();
                    items = items.child(self.context_item(
                        "res-script-open",
                        t!("resources.open").to_string(),
                        cx.listener(move |this, _event, _window, cx| {
                            this.context_menu = None;
                            this.open_script_file(open_path.clone(), cx);
                        }),
                    ));
                }
                let script_path = path.clone();
                items = items.child(self.context_item(
                    "res-script-rename",
                    t!("resources.rename").to_string(),
                    cx.listener(move |this, _event, window, cx| {
                        this.context_menu = None;
                        this.begin_resource_rename(
                            ResourceRenameTarget::Script(script_path.clone()),
                            window,
                            cx,
                        );
                    }),
                ));
                {
                    let source = ResourceMoveSource::Script(path.clone());
                    items = items.child(self.resource_move_menu_item(&source, window, cx));
                }
                items = items.child(self.context_item(
                    "res-script-delete",
                    t!("resources.delete").to_string(),
                    cx.listener(move |this, _event, _window, cx| {
                        this.context_menu = None;
                        this.request_resource_delete(
                            ResourceDeleteTarget::Script(path.clone()),
                            cx,
                        );
                    }),
                ));
            }
        }

        items
    }

    /// Build the kit menu for the open context menu when its target changed (or it was dismissed
    /// and reopened), and remember it until its `DismissEvent`. Menu entities are never rebuilt
    /// per frame: hover, keyboard navigation and submenus keep their state until the kit dismisses
    /// it. Called once per render.
    pub(super) fn sync_context_menu(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(menu) = self.context_menu.clone() else {
            self.context_menu_key = None;
            return;
        };
        if self.context_menu_key.as_ref() == Some(&menu.target) && self.context_menu_view.is_some()
        {
            return;
        }
        let items = self.context_menu_items(&menu.target, menu.position, window, cx);
        // A grid's menu hands the keyboard back to the grid when it closes: the kit returns the
        // focus to the menu's action context (unless the picked row already moved it elsewhere,
        // e.g. into a dialog), so the arrow keys and F11 work right after a row was picked.
        let grid_focus = match &menu.target {
            ContextTarget::Grid { grid_id, .. }
            | ContextTarget::GridHeader { grid_id, .. }
            | ContextTarget::GridColumnMenu { grid_id, .. } => self
                .grids
                .iter()
                .find(|grid| grid.read(cx).state.id == *grid_id)
                .map(|grid| grid.read(cx).focus.clone()),
            _ => None,
        };
        let view = PopupMenu::build(window, cx, move |menu, _, _| {
            let mut menu = menu
                .min_w(px(170.0))
                .max_w(px(420.0))
                .max_h(px(560.0))
                .scrollable(true);
            for item in items {
                menu = menu.item(item);
            }
            match grid_focus {
                Some(handle) => menu.action_context(handle),
                None => menu,
            }
        });
        view.focus_handle(cx).focus(window, cx);
        let subscription = cx.subscribe(&view, |this, _, _: &DismissEvent, cx| {
            this.context_menu = None;
            this.context_menu_key = None;
            this.context_menu_view = None;
            this.context_menu_sub = None;
            cx.notify();
        });
        self.context_menu_key = Some(menu.target);
        self.context_menu_view = Some(view);
        self.context_menu_sub = Some(subscription);
    }

    /// The tab context menu's items, built as a kit `PopupMenu` when the menu opens.
    fn tab_menu_items(&self, target: TabTarget, cx: &mut Context<'_, Self>) -> MenuItemList {
        // 关闭右侧 is only useful while something sits to the right of the clicked tab.
        let order = self.ordered_tabs(cx);
        let tabs_to_the_right = order
            .iter()
            .position(|tab| *tab == target)
            .map(|position| order.len() - position - 1)
            .unwrap_or(0);
        let mut items = MenuItemList::new()
            .child(self.context_item_shortcut(
                "tab-close",
                t!("tab.close").to_string(),
                self.command_shortcut_label("general.close_tab", cx.platform_info().os),
                cx.listener(move |this, _event, _window, cx| this.close_tab(target, cx)),
            ))
            .child(self.context_item_shortcut(
                "tab-close-others",
                t!("tab.close_other").to_string(),
                self.command_shortcut_label("general.close_other_tabs", cx.platform_info().os),
                cx.listener(move |this, _event, _window, cx| this.close_other_tabs(target, cx)),
            ));
        items = if tabs_to_the_right > 0 {
            items.child(self.context_item(
                "tab-close-right",
                t!("tab.close_right").to_string(),
                cx.listener(move |this, _event, _window, cx| this.close_tabs_to_right(target, cx)),
            ))
        } else {
            items.child(
                self.context_item_disabled("tab-close-right", t!("tab.close_right").to_string()),
            )
        };
        items.child(self.context_item_shortcut(
            "tab-close-all",
            t!("tab.close_all").to_string(),
            self.command_shortcut_label("general.close_all_tabs", cx.platform_info().os),
            cx.listener(|this, _event, _window, cx| this.close_all_tabs(cx)),
        ))
    }

    /// Build the tab context menu when its target changed (or it was dismissed), mirroring
    /// [`AppView::sync_context_menu`].
    pub(super) fn sync_tab_menu(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(target) = self.tab_menu.as_ref().map(|menu| menu.target) else {
            self.tab_menu_key = None;
            return;
        };
        if self.tab_menu_key == Some(target) && self.tab_menu_view.is_some() {
            return;
        }
        // A context menu and a tab menu are mutually exclusive; drop the old menu's entity.
        self.context_menu = None;
        self.context_menu_key = None;
        self.context_menu_view = None;
        self.context_menu_sub = None;
        let items = self.tab_menu_items(target, cx);
        let view = PopupMenu::build(window, cx, move |menu, _, _| {
            let mut menu = menu.min_w(px(200.0)).max_w(px(360.0)).max_h(px(480.0));
            for item in items {
                menu = menu.item(item);
            }
            menu
        });
        view.focus_handle(cx).focus(window, cx);
        let subscription = cx.subscribe(&view, |this, _, _: &DismissEvent, cx| {
            this.tab_menu = None;
            this.tab_menu_key = None;
            this.tab_menu_view = None;
            this.tab_menu_sub = None;
            cx.notify();
        });
        self.tab_menu_key = Some(target);
        self.tab_menu_view = Some(view);
        self.tab_menu_sub = Some(subscription);
    }

    /// Wraps a submenu trigger row so its window-space rectangle can be recorded into the
    /// submenu's [`SubmenuZone`]. `on_children_prepainted` reports an element's *children*, so only
    /// a wrapper whose sole child is the row yields the row's own bounds — which the flyout's hover
    /// handling needs, because the flyout occludes the row's hover state.
    pub(super) fn submenu_row(
        &self,
        row: impl IntoElement,
        zone: Rc<RefCell<SubmenuZone>>,
    ) -> impl IntoElement {
        div()
            .w_full()
            .on_children_prepainted(move |bounds, _window, _cx| {
                if let Some(row) = bounds.first() {
                    zone.borrow_mut().row = Some(*row);
                }
            })
            .child(row)
    }

    /// A row of a hand-drawn dropdown (the New Connection engine menu, log copy menu, ...). The
    /// context menus use [`AppView::context_item`]'s kit menu items instead; these small anchored
    /// panels still build their rows directly.
    pub(super) fn menu_row(
        &self,
        id: impl Into<ElementId>,
        label: String,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        self.menu_row_shortcut(id, label, None, on_click)
    }

    /// [`AppView::menu_row`] with a shortcut label on the right.
    pub(super) fn menu_row_shortcut(
        &self,
        id: impl Into<ElementId>,
        label: String,
        shortcut: Option<String>,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        let theme = self.theme;
        div()
            .id(id)
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .w_full()
            .h(px(26.0))
            .px_3()
            .text_size(px(12.5))
            .cursor_pointer()
            .hover(move |style| {
                style
                    .bg(rgb(theme.tree_hover_bg))
                    .text_color(rgb(theme.tree_selected_text))
            })
            .on_click(on_click)
            .child(div().flex_1().min_w(px(0.0)).truncate().child(label))
            .children(shortcut.map(|shortcut| {
                div()
                    .flex_none()
                    .text_size(px(11.0))
                    .text_color(rgb(theme.text_muted))
                    .child(shortcut)
            }))
    }

    /// [`AppView::menu_row`] with a full-colour icon in front of the label (the New Connection
    /// dropdown's driver marks).
    pub(super) fn menu_row_icon(
        &self,
        id: impl Into<ElementId>,
        icon: &'static str,
        label: String,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        let theme = self.theme;
        div()
            .id(id)
            .flex()
            .items_center()
            .gap_2()
            .w_full()
            .h(px(26.0))
            .px_3()
            .text_size(px(12.5))
            .cursor_pointer()
            .hover(move |style| {
                style
                    .bg(rgb(theme.tree_hover_bg))
                    .text_color(rgb(theme.tree_selected_text))
            })
            .on_click(on_click)
            .child(tree_img(icon))
            .child(div().flex_1().min_w(px(0.0)).truncate().child(label))
    }

    /// One row of a context menu. The `id` is kept in the signature so the many call sites read
    /// the same; the kit menu tracks rows by index and hover, so no element id is needed.
    pub(super) fn context_item(
        &self,
        _id: impl Into<ElementId>,
        label: String,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> PopupMenuItem {
        PopupMenuItem::new(label).on_click(on_click)
    }

    /// [`AppView::context_item`] with the command's configured shortcut on the right, as the tab
    /// menu shows it; `None` (an unbound command) leaves the row as a plain item.
    pub(super) fn context_item_shortcut(
        &self,
        _id: impl Into<ElementId>,
        label: String,
        shortcut: Option<String>,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> PopupMenuItem {
        let Some(shortcut) = shortcut else {
            return PopupMenuItem::new(label).on_click(on_click);
        };
        let muted = self.theme.text_muted;
        PopupMenuItem::element(move |_, _| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .w_full()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .child(label.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(11.0))
                        .text_color(rgb(muted))
                        .child(shortcut.clone()),
                )
        })
        .on_click(on_click)
    }

    /// A context-menu row that stays visible but is greyed out and non-interactive, used for
    /// actions that need a live connection the menu was opened on.
    pub(super) fn context_item_disabled(
        &self,
        _id: impl Into<ElementId>,
        label: String,
    ) -> PopupMenuItem {
        PopupMenuItem::new(label).disabled(true)
    }

    /// [`AppView::context_item`] with an icon in front of the label (the column menu's icon rows).
    pub(super) fn context_item_icon(
        &self,
        _id: impl Into<ElementId>,
        label: String,
        icon: &'static str,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> PopupMenuItem {
        PopupMenuItem::new(label)
            .icon(Icon::default().path(icon))
            .on_click(on_click)
    }

    /// [`AppView::context_item_icon`] for an action that does not apply right now.
    pub(super) fn context_item_icon_disabled(
        &self,
        _id: impl Into<ElementId>,
        label: String,
        icon: &'static str,
    ) -> PopupMenuItem {
        PopupMenuItem::new(label)
            .icon(Icon::default().path(icon))
            .disabled(true)
    }

    /// The 转储 SQL 文件 submenu: the dump modes, each starting a `.sql` dump of the database,
    /// the schema, or the table/view the menu was opened on.
    #[allow(clippy::too_many_arguments)]
    /// The table menu's 生成 SQL submenu: one entry per [`GenSqlKind`], each opening a fresh
    /// query tab with the generated statement (DBeaver's Generate SQL).
    fn generate_sql_submenu_item(
        &self,
        connection_index: usize,
        database_index: usize,
        table: String,
        entries: Vec<(String, GenSqlKind)>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> PopupMenuItem {
        let mut items = Vec::new();
        for (label, kind) in entries {
            let target = table.clone();
            items.push(PopupMenuItem::new(label).on_click(cx.listener(
                move |this, _event, _window, cx| {
                    this.context_menu = None;
                    this.generate_sql_into_new_query(
                        connection_index,
                        database_index,
                        target.clone(),
                        kind,
                        cx,
                    );
                },
            )));
        }
        let menu = PopupMenu::build(window, cx, move |menu, _, _| {
            let mut menu = menu.min_w(px(170.0));
            for item in items {
                menu = menu.item(item);
            }
            menu
        });
        PopupMenuItem::submenu(t!("sql.generate").to_string(), menu)
    }

    fn dump_sql_submenu_item(
        &self,
        connection_index: usize,
        database_index: usize,
        table: Option<String>,
        schema: Option<String>,
        is_view: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> PopupMenuItem {
        let labels = if table.is_none() || !is_view {
            vec![
                t!("database.dump_structure_and_data").to_string(),
                t!("database.dump_structure").to_string(),
                t!("database.dump_data").to_string(),
            ]
        } else {
            // A view has no rows of its own, so only its script can be dumped.
            vec![t!("database.dump_structure").to_string()]
        };
        let modes = if table.is_none() || !is_view {
            vec![
                DumpMode::StructureAndData,
                DumpMode::Structure,
                DumpMode::Data,
            ]
        } else {
            vec![DumpMode::Structure]
        };
        let mut items = Vec::new();
        for (label, mode) in labels.into_iter().zip(modes) {
            let target = table.clone();
            let target_schema = schema.clone();
            items.push(PopupMenuItem::new(label).on_click(cx.listener(
                move |this, _event, _window, cx| match &target {
                    Some(name) => this.request_dump_table(
                        connection_index,
                        database_index,
                        name.clone(),
                        is_view,
                        mode,
                        cx,
                    ),
                    None => match &target_schema {
                        Some(schema) => this.request_dump_schema(
                            connection_index,
                            database_index,
                            schema.clone(),
                            mode,
                            cx,
                        ),
                        None => this.request_dump(connection_index, database_index, mode, cx),
                    },
                },
            )));
        }
        let menu = PopupMenu::build(window, cx, move |menu, _, _| {
            let mut menu = menu.min_w(px(170.0));
            for item in items {
                menu = menu.item(item);
            }
            menu
        });
        PopupMenuItem::submenu(t!("database.dump_sql").to_string(), menu)
    }

    /// The grid context menu's 生成 SQL submenu: SELECT / INSERT / UPDATE / DELETE built from
    /// the selected whole rows, DBeaver-style (see [`super::grid_menu::GeneratedSql`]).
    fn grid_generate_sql_submenu_item(
        &self,
        grid: Entity<GridView>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> PopupMenuItem {
        let kinds = [
            (
                super::grid_menu::GeneratedSql::Select,
                "grid.generate_select",
            ),
            (
                super::grid_menu::GeneratedSql::Insert,
                "grid.generate_insert",
            ),
            (
                super::grid_menu::GeneratedSql::Update,
                "grid.generate_update",
            ),
            (
                super::grid_menu::GeneratedSql::Delete,
                "grid.generate_delete",
            ),
        ];
        let mut items = Vec::new();
        for (kind, key) in kinds {
            let target = grid.clone();
            items.push(
                PopupMenuItem::new(t!(key).to_string()).on_click(cx.listener(
                    move |this, _event, _window, cx| {
                        this.context_menu = None;
                        target.update(cx, |grid, cx| grid.copy_selection_as_sql(kind, cx));
                        cx.notify();
                    },
                )),
            );
        }
        let menu = PopupMenu::build(window, cx, move |menu, _, _| {
            let mut menu = menu.min_w(px(170.0));
            for item in items {
                menu = menu.item(item);
            }
            menu
        });
        PopupMenuItem::submenu(t!("grid.generate_sql").to_string(), menu)
    }

    /// The connection context menu's 管理分组 submenu: 移动到 (every group, nested by indentation)
    /// and 从分组内排除.
    fn manage_group_submenu_item(
        &self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> PopupMenuItem {
        let groups = self.groups_flat();
        let mut items = vec![PopupMenuItem::label(t!("group.move_to").to_string())];
        if groups.is_empty() {
            items.push(PopupMenuItem::new(t!("group.none").to_string()).disabled(true));
        }
        for (id, depth) in groups {
            let name = self
                .group(id)
                .map(|group| group.name.clone())
                .unwrap_or_default();
            let label = format!("{}{name}", "  ".repeat(depth));
            items.push(PopupMenuItem::new(label).on_click(cx.listener(
                move |this, _event, _window, cx| {
                    this.move_connection_to_group(index, id, cx);
                },
            )));
        }
        items.push(PopupMenuItem::separator());
        let exclude = PopupMenuItem::new(t!("group.exclude").to_string());
        items.push(if self.connection_group(index).is_some() {
            exclude.on_click(cx.listener(move |this, _event, _window, cx| {
                this.exclude_connection_from_group(index, cx);
            }))
        } else {
            exclude.disabled(true)
        });
        let menu = PopupMenu::build(window, cx, move |menu, _, _| {
            let mut menu = menu.min_w(px(190.0));
            for item in items {
                menu = menu.item(item);
            }
            menu
        });
        PopupMenuItem::submenu(t!("group.manage").to_string(), menu)
    }

    /// The connection context menu's 颜色 submenu: the red/yellow/green environment picker, with
    /// the active colour checked. Clicking the active colour clears it.
    fn color_submenu_item(
        &self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> PopupMenuItem {
        let current = self.connection_color(index);
        let theme = self.theme;
        let mut items = Vec::new();
        for color in ConnectionColor::ALL {
            let selected = current == Some(color);
            let accent = color.accent(theme);
            let label = t!(color.label_key()).to_string();
            items.push(
                PopupMenuItem::element(move |_, _| {
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .w_full()
                        .child(
                            div()
                                .w(px(10.0))
                                .h(px(10.0))
                                .rounded_full()
                                .flex_none()
                                .bg(rgb(accent)),
                        )
                        .child(div().flex_1().overflow_hidden().child(label.clone()))
                })
                .checked(selected)
                .on_click(cx.listener(move |this, _event, _window, cx| {
                    let next = if this.connection_color(index) == Some(color) {
                        None
                    } else {
                        Some(color)
                    };
                    this.set_connection_color(index, next, cx);
                })),
            );
        }
        let menu = PopupMenu::build(window, cx, move |menu, _, _| {
            let mut menu = menu.min_w(px(150.0));
            for item in items {
                menu = menu.item(item);
            }
            menu
        });
        PopupMenuItem::submenu(t!("connection.color").to_string(), menu)
    }

    /// Wrap `items` as one submenu row of a context menu (the grid menu's Copy as / Filters /
    /// Order / Navigate / Edit / View / Layout submenus).
    fn grid_submenu_item(
        &self,
        label: String,
        items: MenuItemList,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> PopupMenuItem {
        let menu = PopupMenu::build(window, cx, move |menu, _, _| {
            let mut menu = menu.min_w(px(190.0));
            for item in items {
                menu = menu.item(item);
            }
            menu
        });
        PopupMenuItem::submenu(label, menu)
    }

    /// Like [`Self::grid_menu_action`], for grid actions that also take the window (editing a
    /// value, adding or duplicating a row, switching the record/calc view).
    pub(super) fn grid_window_menu_action(
        grid: &Entity<GridView>,
        action: impl Fn(&mut GridView, &mut Window, &mut Context<'_, GridView>) + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let action = Rc::new(action);
        let grid = grid.clone();
        move |_event, window, cx| {
            let action = action.clone();
            let grid = grid.clone();
            window.defer(cx, move |window, cx| {
                let _ = grid.update(cx, |grid, cx| action(grid, window, cx));
            });
        }
    }
}

/// Stable short id for one 属性 edit-session list, in the right-click menu's item ids.
fn props_menu_section_id(section: PropsEditSection) -> &'static str {
    match section {
        PropsEditSection::Columns => "columns",
        PropsEditSection::Indexes => "indexes",
        PropsEditSection::ForeignKeys => "foreign-keys",
        PropsEditSection::UniqueKeys => "unique-keys",
        PropsEditSection::Checks => "checks",
        PropsEditSection::Triggers => "triggers",
        PropsEditSection::Partitions => "partitions",
    }
}
