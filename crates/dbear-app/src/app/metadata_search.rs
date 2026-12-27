//! The 全局搜索 dialog: search a connection's catalog for tables, views, columns and routines
//! by name (DBeaver's database search) and open a hit in the navigator.
//!
//! The dialog is a modal like the other app dialogs: [`AppView`] keeps the state, `Root` hosts
//! the window, and a search runs on the shared runtime, filling the result list when it lands.

use super::dialogs::{DIALOG_ENTRANCE, take_dialog_focus};
use super::*;
use gpui_kit::component::WindowExt;
use gpui_kit::component::dialog::DialogButtonProps;

/// How many hits one search returns at most.
const METADATA_SEARCH_LIMIT: usize = 200;

/// The 全局搜索 modal state: one connection (plus an optional database scope), the object
/// types to consider, and the latest hit list.
pub(super) struct MetadataSearchDialog {
    pub(super) connection_index: usize,
    /// `None` (or empty) searches every database the connection can reach.
    pub(super) database: Option<String>,
    pub(super) tables: bool,
    pub(super) views: bool,
    pub(super) columns: bool,
    pub(super) routines: bool,
    pub(super) running: bool,
    /// Token of the in-flight search; a response is applied only when it still matches.
    pub(super) generation: u64,
    /// Whether a search has finished, so the empty list shows「没有匹配」instead of a blank pane.
    pub(super) searched: bool,
    pub(super) results: Vec<MetadataHit>,
    pub(super) error: Option<String>,
}

impl AppView {
    /// Open the dialog, scoped to the tree's current connection (or the first connected one).
    pub(super) fn start_metadata_search(&mut self, cx: &mut Context<'_, Self>) {
        let theme = self.theme;
        let weak = cx.weak_entity();
        let connection_index = self.metadata_search_default_connection(cx);
        let database = self.metadata_search_default_database(connection_index, cx);
        self.metadata_search = Some(MetadataSearchDialog {
            connection_index,
            database,
            tables: true,
            views: true,
            columns: true,
            routines: true,
            running: false,
            generation: 0,
            searched: false,
            results: Vec::new(),
            error: None,
        });

        let change_weak = weak.clone();
        let submit_weak = weak.clone();
        let cancel_weak = weak.clone();
        self.metadata_search_input = Some(cx.new(|cx| {
            TextInput::new(
                theme,
                "",
                TextInputOptions {
                    placeholder: t!("search.pattern_placeholder").to_string().into(),
                    clearable: true,
                    ..Default::default()
                },
                cx,
            )
            .on_change(Rc::new(move |_text, _window, cx| {
                let _ = change_weak.update(cx, |app, cx| {
                    if let Some(dialog) = app.metadata_search.as_mut() {
                        dialog.error = None;
                    }
                    cx.notify();
                });
            }))
            .on_submit(Rc::new(move |_window, cx| {
                let _ = submit_weak.update(cx, |app, cx| app.run_metadata_search(cx));
            }))
            .on_cancel(Rc::new(move |_window, cx| {
                let _ = cancel_weak.update(cx, |app, cx| app.cancel_metadata_search(cx));
            }))
        }));

        self.sync_metadata_search_combos(cx);
        cx.notify();
    }

    /// The connection the dialog opens on: the tree's selection, else the first connected one.
    fn metadata_search_default_connection(&self, cx: &App) -> usize {
        if let Some((connection_index, _)) = self.tree_selection_scope(cx)
            && matches!(
                self.connections
                    .get(connection_index)
                    .map(|node| &node.status),
                Some(ConnectionStatus::Connected(_))
            )
        {
            return connection_index;
        }
        self.connections
            .iter()
            .position(|node| matches!(node.status, ConnectionStatus::Connected(_)))
            .unwrap_or(0)
    }

    /// The database the dialog opens scoped to: the tree's current database, when it belongs to
    /// the same connection. `None` = every database.
    fn metadata_search_default_database(
        &self,
        connection_index: usize,
        cx: &App,
    ) -> Option<String> {
        let (connection, database) = self.tree_selection_scope(cx)?;
        if connection != connection_index {
            return None;
        }
        self.database_name(connection, database)
    }

    /// Build/refresh the connection and database dropdowns for the open dialog.
    fn sync_metadata_search_combos(&mut self, cx: &mut Context<'_, Self>) {
        let theme = self.theme;
        let weak = cx.weak_entity();

        if self.metadata_search_connection_combo.is_none() {
            let connection_weak = weak.clone();
            let combo = cx.new(|cx| {
                ComboBox::new(theme, Vec::new(), String::new(), 200.0, cx)
                    .field_width(200.0)
                    .on_select(Rc::new(move |value, _window, cx| {
                        let _ = connection_weak.update(cx, |app, cx| {
                            app.metadata_search_connection_changed(value, cx)
                        });
                    }))
            });
            self.metadata_search_connection_combo = Some(combo);
        }
        if self.metadata_search_database_combo.is_none() {
            let database_weak = weak;
            let combo = cx.new(|cx| {
                ComboBox::new(theme, Vec::new(), String::new(), 200.0, cx)
                    .field_width(200.0)
                    .on_select(Rc::new(move |value, _window, cx| {
                        let _ = database_weak.update(cx, |app, cx| {
                            app.metadata_search_database_changed(value, cx)
                        });
                    }))
            });
            self.metadata_search_database_combo = Some(combo);
        }
        self.refresh_metadata_search_connection_options(cx);
        self.refresh_metadata_search_database_options(cx);
    }

    /// Push the connected connections into the connection dropdown.
    fn refresh_metadata_search_connection_options(&mut self, cx: &mut Context<'_, Self>) {
        let Some(combo) = self.metadata_search_connection_combo.clone() else {
            return;
        };
        let selected = self
            .metadata_search
            .as_ref()
            .map(|dialog| dialog.connection_index)
            .unwrap_or(0);
        let options: Vec<ComboOption> = self
            .connections
            .iter()
            .enumerate()
            .filter(|(_, node)| matches!(node.status, ConnectionStatus::Connected(_)))
            .map(|(index, node)| ComboOption::new(index.to_string(), node.profile.name.clone()))
            .collect();
        combo.update(cx, |combo, cx| {
            combo.set_options(options, cx);
            combo.set_selected(selected.to_string(), cx);
        });
    }

    /// Push「全部数据库」plus the connection's loaded databases into the database dropdown.
    fn refresh_metadata_search_database_options(&mut self, cx: &mut Context<'_, Self>) {
        let Some(combo) = self.metadata_search_database_combo.clone() else {
            return;
        };
        let Some(dialog) = self.metadata_search.as_ref() else {
            return;
        };
        let mut options = vec![ComboOption::new("", t!("search.all_databases").to_string())];
        for (name, label) in self.query_database_options(dialog.connection_index) {
            options.push(ComboOption::new(name, label));
        }
        let selected = dialog.database.clone().unwrap_or_default();
        combo.update(cx, |combo, cx| {
            combo.set_options(options, cx);
            combo.set_selected(selected, cx);
        });
    }

    fn metadata_search_connection_changed(&mut self, value: &str, cx: &mut Context<'_, Self>) {
        let Some(index) = value.parse::<usize>().ok() else {
            return;
        };
        let Some(dialog) = self.metadata_search.as_mut() else {
            return;
        };
        if !matches!(
            self.connections.get(index).map(|node| &node.status),
            Some(ConnectionStatus::Connected(_))
        ) {
            return;
        }
        dialog.connection_index = index;
        dialog.database = None;
        dialog.running = false;
        dialog.generation = 0;
        dialog.results.clear();
        dialog.searched = false;
        dialog.error = None;
        self.refresh_metadata_search_database_options(cx);
        cx.notify();
    }

    fn metadata_search_database_changed(&mut self, value: &str, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.metadata_search.as_mut() else {
            return;
        };
        dialog.database = (!value.is_empty()).then(|| value.to_string());
        dialog.running = false;
        dialog.generation = 0;
        dialog.results.clear();
        dialog.searched = false;
        dialog.error = None;
        self.refresh_metadata_search_database_options(cx);
        cx.notify();
    }

    /// Run the search on the shared runtime, filling the result list when it lands.
    pub(super) fn run_metadata_search(&mut self, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.metadata_search.as_ref() else {
            return;
        };
        if dialog.running {
            return;
        }
        let pattern = self
            .metadata_search_input
            .as_ref()
            .and_then(|input| input.read(cx).current_text(cx))
            .unwrap_or_default();
        let pattern = pattern.trim().to_string();
        let kinds = MetadataSearch {
            tables: dialog.tables,
            views: dialog.views,
            columns: dialog.columns,
            routines: dialog.routines,
        };
        let error = if pattern.is_empty() {
            Some(t!("search.pattern_required").to_string())
        } else if !kinds.any() {
            Some(t!("search.kinds_required").to_string())
        } else {
            None
        };
        if let Some(error) = error {
            self.metadata_search.as_mut().unwrap().error = Some(error);
            cx.notify();
            return;
        }
        let Some(connection) = self.connection_arc(dialog.connection_index) else {
            self.metadata_search.as_mut().unwrap().error =
                Some(t!("search.not_connected").to_string());
            cx.notify();
            return;
        };
        // Key-value and gateway engines have no relational catalog to search.
        if matches!(connection.driver_id().as_str(), "redis" | "access" | "odbc") {
            self.metadata_search.as_mut().unwrap().error =
                Some(t!("search.unsupported").to_string());
            cx.notify();
            return;
        }

        let database = dialog
            .database
            .clone()
            .filter(|database| !database.is_empty());
        let runtime = self.runtime.clone();
        let generation = Self::next_run_generation_token();
        let dialog = self.metadata_search.as_mut().unwrap();
        dialog.running = true;
        dialog.generation = generation;
        dialog.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = runtime
                .spawn(async move {
                    connection
                        .search_metadata(
                            database.as_deref(),
                            &pattern,
                            kinds,
                            METADATA_SEARCH_LIMIT,
                        )
                        .await
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if let Some(dialog) = app.metadata_search.as_mut()
                    && dialog.generation == generation
                {
                    dialog.running = false;
                    dialog.searched = true;
                    match result {
                        Ok(Ok(hits)) => dialog.results = hits,
                        Ok(Err(error)) => dialog.error = Some(error.to_string()),
                        Err(error) => dialog.error = Some(error.to_string()),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Close the dialog (the 关闭 button, Esc, or the window's close box).
    pub(super) fn cancel_metadata_search(&mut self, cx: &mut Context<'_, Self>) {
        self.metadata_search = None;
        self.metadata_search_input = None;
        self.metadata_search_connection_combo = None;
        self.metadata_search_database_combo = None;
        cx.notify();
    }

    /// Open a hit: a table/view (or a column's table) loads its grid, a routine its editor.
    fn open_metadata_hit(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.metadata_search.as_ref() else {
            return;
        };
        let Some(hit) = dialog.results.get(index) else {
            return;
        };
        let hit = hit.clone();
        let connection_index = dialog.connection_index;
        let database = if hit.database.is_empty() {
            // Single-database engines (Oracle/SQLite) leave the hit's database empty; the
            // tree's first database is the one a navigator can open.
            self.database_name(connection_index, 0).unwrap_or_default()
        } else {
            hit.database.clone()
        };
        match hit.kind {
            MetadataHitKind::Table | MetadataHitKind::View | MetadataHitKind::Column => {
                // A column hit opens its table; a schema-less engine's name is already bare.
                let name = match &hit.container {
                    Some(container) => match &hit.schema {
                        Some(schema) => format!("{schema}.{container}"),
                        None => container.clone(),
                    },
                    None => hit.qualified_name(),
                };
                self.select_table(
                    connection_index,
                    database,
                    name,
                    hit.kind == MetadataHitKind::View,
                    cx,
                );
            }
            MetadataHitKind::Routine => {
                // A hit only knows it is a routine; look the real kind up in the loaded list
                // (covering Oracle's packages/triggers), falling back to a function.
                let qualified = hit.qualified_name();
                let info =
                    self.connections
                        .get(connection_index)
                        .and_then(|node| match &node.databases {
                            Loadable::Loaded(databases) => databases
                                .iter()
                                .find(|database| {
                                    hit.database.is_empty() || database.name == hit.database
                                })
                                .and_then(|database| match &database.routines {
                                    Loadable::Loaded(routines) => routines
                                        .iter()
                                        .find(|routine| {
                                            routine.name == qualified || routine.name == hit.name
                                        })
                                        .cloned(),
                                    _ => None,
                                }),
                            _ => None,
                        });
                if let Some(info) = info {
                    self.open_routine(connection_index, database, info, cx);
                } else {
                    self.open_routine_by_name(
                        connection_index,
                        database,
                        qualified,
                        RoutineKind::Function,
                        cx,
                    );
                }
            }
        }
        self.cancel_metadata_search(cx);
    }

    fn metadata_search_body(&self, cx: &mut Context<'_, Self>) -> AnyElement {
        let theme = self.theme;
        let Some(dialog) = self.metadata_search.as_ref() else {
            return div().into_any_element();
        };
        let field = |label: String, control: AnyElement| -> AnyElement {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(theme.text_muted))
                        .child(label),
                )
                .child(control)
                .into_any_element()
        };
        let mut body = div().flex().flex_col().gap_3().p_4();

        let connected = self
            .connections
            .iter()
            .any(|node| matches!(node.status, ConnectionStatus::Connected(_)));
        if !connected {
            return body
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(rgb(theme.text_muted))
                        .child(t!("search.no_connections").to_string()),
                )
                .into_any_element();
        }

        body = body.child(
            div()
                .flex()
                .flex_row()
                .gap_3()
                .child(
                    div().flex_1().min_w(px(0.0)).child(field(
                        t!("search.connection").to_string(),
                        self.metadata_search_connection_combo
                            .clone()
                            .map(|combo| combo.into_any_element())
                            .unwrap_or_else(|| div().into_any_element()),
                    )),
                )
                .child(
                    div().flex_1().min_w(px(0.0)).child(field(
                        t!("search.database").to_string(),
                        self.metadata_search_database_combo
                            .clone()
                            .map(|combo| combo.into_any_element())
                            .unwrap_or_else(|| div().into_any_element()),
                    )),
                ),
        );
        body = body.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    div().flex_1().min_w(px(0.0)).h(px(26.0)).child(
                        self.metadata_search_input
                            .clone()
                            .map(|input| input.into_any_element())
                            .unwrap_or_else(|| div().into_any_element()),
                    ),
                )
                .child(self.dialog_button(
                    "metadata-search-run",
                    t!("search.run").to_string(),
                    true,
                    cx.listener(|this, _event, _window, cx| this.run_metadata_search(cx)),
                )),
        );

        let kinds = [
            (
                dialog.tables,
                "metadata-kind-tables",
                t!("search.kind_tables").to_string(),
            ),
            (
                dialog.views,
                "metadata-kind-views",
                t!("search.kind_views").to_string(),
            ),
            (
                dialog.columns,
                "metadata-kind-columns",
                t!("search.kind_columns").to_string(),
            ),
            (
                dialog.routines,
                "metadata-kind-routines",
                t!("search.kind_routines").to_string(),
            ),
        ];
        let mut kind_row = div().flex().flex_row().items_center().gap_4();
        for (checked, id, label) in kinds {
            let toggle = cx.entity().downgrade();
            kind_row = kind_row.child(
                div()
                    .id(SharedString::from(id))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .on_click(move |_event, _window, cx| {
                        let _ = toggle.update(cx, |app, cx| {
                            if let Some(dialog) = app.metadata_search.as_mut() {
                                match id {
                                    "metadata-kind-tables" => dialog.tables = !dialog.tables,
                                    "metadata-kind-views" => dialog.views = !dialog.views,
                                    "metadata-kind-columns" => dialog.columns = !dialog.columns,
                                    _ => dialog.routines = !dialog.routines,
                                }
                            }
                            cx.notify();
                        });
                    })
                    .child(checkbox_box(checked, theme))
                    .child(div().text_size(px(12.0)).child(label)),
            );
        }
        body = body.child(kind_row);

        if let Some(error) = dialog.error.as_ref() {
            body = body.child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.danger))
                    .child(error.clone()),
            );
        }

        let mut list = div()
            .id("metadata-search-results")
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .h(px(280.0))
            .rounded_md()
            .border_1()
            .border_color(rgb(theme.border))
            .bg(rgb(theme.input_bg));
        if dialog.results.is_empty() {
            let hint = if dialog.running {
                t!("search.searching").to_string()
            } else if dialog.searched {
                t!("search.results_none").to_string()
            } else {
                String::new()
            };
            list = list.child(
                div()
                    .p_3()
                    .text_size(px(12.0))
                    .text_color(rgb(theme.text_muted))
                    .child(hint),
            );
        } else {
            for (index, hit) in dialog.results.iter().enumerate() {
                let (icon, color, kind_label) = metadata_hit_icon(hit.kind, theme);
                let name = hit.qualified_name();
                let database = hit.database.clone();
                let comment = hit.comment.clone().unwrap_or_default();
                list = list.child(
                    div()
                        .id(SharedString::from(format!("metadata-hit-{index}")))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .h(px(26.0))
                        .cursor_pointer()
                        .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                        .on_click(cx.listener(move |this, _event, _window, cx| {
                            this.open_metadata_hit(index, cx);
                        }))
                        .child(tree_icon(icon, color))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(px(12.0))
                                .child(name),
                        )
                        .child(
                            div()
                                .w(px(120.0))
                                .flex_none()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(px(11.0))
                                .text_color(rgb(theme.text_muted))
                                .child(database),
                        )
                        .child(
                            div()
                                .w(px(60.0))
                                .flex_none()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(px(11.0))
                                .text_color(rgb(theme.text_muted))
                                .child(kind_label),
                        )
                        .child(
                            div()
                                .w(px(180.0))
                                .flex_none()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(px(11.0))
                                .text_color(rgb(theme.text_muted))
                                .child(comment),
                        ),
                );
            }
        }
        body = body.child(list);

        if !dialog.results.is_empty() {
            body = body.child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(theme.text_muted))
                    .child(t!("search.results_count", count = dialog.results.len()).to_string()),
            );
        }

        body.into_any_element()
    }

    fn metadata_search_footer(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_end()
            .w_full()
            .gap_2()
            .h(px(46.0))
            .child(self.dialog_button(
                "metadata-search-close",
                t!("search.close").to_string(),
                false,
                cx.listener(|this, _event, _window, cx| this.cancel_metadata_search(cx)),
            ))
            .child(self.dialog_button(
                "metadata-search-run-footer",
                t!("search.run").to_string(),
                true,
                cx.listener(|this, _event, _window, cx| this.run_metadata_search(cx)),
            ))
    }

    pub(super) fn open_metadata_search_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let app = cx.entity();
        window.open_dialog(cx, move |dialog, _window, cx| {
            let (title, footer) = app.update(cx, |app, cx| {
                (
                    t!("search.title").to_string(),
                    app.metadata_search_footer(cx).into_any_element(),
                )
            });
            let content_app = app.clone();
            let ok_app = app.downgrade();
            let cancel_app = app.downgrade();
            let on_close = app.downgrade();
            dialog
                .entrance(DIALOG_ENTRANCE)
                .title(title)
                .w(px(640.0))
                .centered()
                .content(move |content, window, cx| {
                    let body = content_app.update(cx, |app, cx| {
                        app.metadata_search_body(cx).into_any_element()
                    });
                    if content_app
                        .update(cx, |app, _cx| take_dialog_focus(&mut app.dialog_focus_done))
                        && let Some(input) = content_app.read(cx).metadata_search_input.clone()
                    {
                        input.update(cx, |input, cx| input.focus_state(window, cx));
                    }
                    content.child(body)
                })
                .footer(footer)
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(t!("search.run").to_string())
                        .cancel_text(t!("search.close").to_string())
                        .show_cancel(true)
                        .on_ok(move |_, _, cx| {
                            let _ = ok_app.update(cx, |app, cx| app.run_metadata_search(cx));
                            false
                        })
                        .on_cancel(move |_, _, cx| {
                            let _ = cancel_app.update(cx, |app, cx| app.cancel_metadata_search(cx));
                            true
                        }),
                )
                .on_close(move |_, _, cx| {
                    let _ = on_close.update(cx, |app, cx| app.cancel_metadata_search(cx));
                })
        });
    }
}

/// The icon, tint and label of one hit kind, for the result list rows.
fn metadata_hit_icon(kind: MetadataHitKind, theme: Theme) -> (&'static str, u32, String) {
    match kind {
        MetadataHitKind::Table => (
            "icons/table.svg",
            theme.icon_table,
            t!("search.kind_tables").to_string(),
        ),
        MetadataHitKind::View => (
            "icons/views.svg",
            theme.icon_view,
            t!("search.kind_views").to_string(),
        ),
        MetadataHitKind::Column => (
            "icons/text.svg",
            theme.text_muted,
            t!("search.kind_columns").to_string(),
        ),
        MetadataHitKind::Routine => (
            "icons/function.svg",
            theme.icon_functions,
            t!("search.kind_routines").to_string(),
        ),
    }
}
