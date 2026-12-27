//! The command palette / quick-open overlay (快速打开, Ctrl+Shift+D) — one centered dialog with
//! two item sources, picked by the query's first character:
//!
//! - plain text = **quick open** (DBeaver's `GotoObjectDialog`, `org.jkiss.dbeaver.core.object.goto`,
//!   Ctrl+Shift+D): the loaded tables/views/routines of every connected profile, matched with
//!   DBeaver's LIKE-flavoured mask (`*` any run, `?` one character, case-insensitive, a trailing
//!   `*` implied), ordered by qualified name, `名称 - 全限定路径` rows with the type icon, capped
//!   at DBeaver's 1000 results. DBeaver searches a whole connection server-side through its
//!   structure assistant; DBear's palette walks the tree's loaded catalog — the server-wide
//!   variant is 全局搜索, Ctrl+H.
//! - `>` prefix = **command mode** (Eclipse Quick Access, Ctrl+3, which is what DBeaver itself
//!   delegates to): every rebindable command in [`keymap::COMMANDS`], dispatched through its
//!   action.

use std::rc::Rc;

use gpui::{KeyDownEvent, OperatingSystem, SharedString, px};

use super::*;

/// DBeaver's `GotoObjectDialog.MAX_RESULT_COUNT` is 1000 over a scrollable dialog; the palette
/// shows the first rows directly instead, so the display cap is small and the query narrows
/// further (the totals stay visible in 全局搜索).
const PALETTE_VISIBLE_ROWS: usize = 15;
/// How tall one result row is.
const PALETTE_ROW_HEIGHT: f32 = 30.0;

/// One selectable row of the palette.
pub(super) enum PaletteItem {
    /// A rebindable command (the `>` mode), with this platform's keystroke for the right edge.
    Command {
        command_index: usize,
        label: String,
        keystroke: Option<String>,
    },
    /// A loaded tree object (quick open).
    Object {
        icon: &'static str,
        name: String,
        qualifier: String,
        target: PaletteTarget,
    },
}

impl PaletteItem {
    fn sort_key(&self) -> String {
        match self {
            PaletteItem::Command { label, .. } => label.to_lowercase(),
            PaletteItem::Object { name, .. } => name.to_lowercase(),
        }
    }
}

/// Where Enter lands for a quick-open row.
#[derive(Clone)]
pub(super) enum PaletteTarget {
    Table {
        connection_index: usize,
        database: String,
        name: String,
        is_view: bool,
    },
    Routine {
        connection_index: usize,
        database: String,
        name: String,
        kind: RoutineKind,
    },
}

/// The palette dialog's state; `AppView` keeps it while the dialog is up.
pub(super) struct CommandPaletteDialog {
    pub(super) input: Option<Entity<ui::TextInput>>,
    pub(super) items: Vec<PaletteItem>,
    pub(super) selected: usize,
}

impl AppView {
    /// Open the palette with a fresh input; the dialog itself renders through
    /// [`Self::command_palette_body`] once [`Self::sync_dialog`] sees the state. Already open:
    /// a no-op, so the keystroke never throws away a query mid-typing.
    pub(super) fn open_command_palette(&mut self, cx: &mut Context<'_, Self>) {
        if self.command_palette.is_some() {
            return;
        }
        let theme = self.theme;
        let weak = cx.weak_entity();
        self.command_palette = Some(CommandPaletteDialog {
            input: None,
            items: Vec::new(),
            selected: 0,
        });

        let change_weak = weak.clone();
        let submit_weak = weak.clone();
        let key_weak = weak;
        self.command_palette.as_mut().expect("just set").input = Some(cx.new(|cx| {
            TextInput::new(
                theme,
                "",
                TextInputOptions {
                    placeholder: t!("palette.placeholder").to_string().into(),
                    clearable: true,
                    ..Default::default()
                },
                cx,
            )
            .on_change(Rc::new(move |text, _window, cx| {
                let _ = change_weak.update(cx, |app, cx| {
                    app.palette_refilter(text, cx);
                });
            }))
            .on_submit(Rc::new(move |window, cx| {
                let _ = submit_weak.update(cx, |app, cx| app.palette_confirm(window, cx));
            }))
            .on_key(Rc::new(move |event: &KeyDownEvent, _window, cx| {
                let keystroke = &event.keystroke;
                let unmodified = !keystroke.modifiers.shift
                    && !keystroke.modifiers.control
                    && !keystroke.modifiers.alt
                    && !keystroke.modifiers.platform;
                if !unmodified {
                    return false;
                }
                match keystroke.key.as_str() {
                    "down" => {
                        let _ = key_weak.update(cx, |app, cx| app.palette_move(true, cx));
                        true
                    }
                    "up" => {
                        let _ = key_weak.update(cx, |app, cx| app.palette_move(false, cx));
                        true
                    }
                    _ => false,
                }
            }))
        }));

        self.palette_refilter("", cx);
        cx.notify();
    }

    /// Close the palette without running anything.
    pub(super) fn cancel_command_palette(&mut self, cx: &mut Context<'_, Self>) {
        self.command_palette = None;
        cx.notify();
    }

    /// Re-run the filter for the query's current shape: `>` prefix = commands only, otherwise
    /// the loaded objects of every profile plus the matching commands.
    pub(super) fn palette_refilter(&mut self, text: &str, cx: &mut Context<'_, Self>) {
        if self.command_palette.is_none() {
            return;
        }
        let query = text.trim();
        let os = cx.platform_info().os;
        let mut items = if let Some(command_query) = query.strip_prefix('>') {
            self.palette_commands(command_query.trim(), os)
        } else {
            let mut items = self.palette_objects(query);
            items.extend(self.palette_commands(query, os));
            items
        };
        // DBeaver's comparator: the qualified name, case-insensitive, and nothing else —
        // applied before the display cap, so the visible rows are the *best* matches, not the
        // first ones the catalog walk happened to produce.
        items.sort_by(|left, right| left.sort_key().cmp(&right.sort_key()));
        if items.len() > PALETTE_VISIBLE_ROWS {
            items.truncate(PALETTE_VISIBLE_ROWS);
        }
        let Some(dialog) = self.command_palette.as_mut() else {
            return;
        };
        dialog.items = items;
        dialog.selected = 0;
        cx.notify();
    }

    /// The `>` mode: every rebindable command whose label or id matches, with this platform's
    /// keystroke on the row.
    fn palette_commands(&self, query: &str, os: OperatingSystem) -> Vec<PaletteItem> {
        let query = query.to_lowercase();
        keymap::COMMANDS
            .iter()
            .enumerate()
            .filter(|(_, command)| {
                query.is_empty()
                    || t!(command.label_key).to_lowercase().contains(&query)
                    || command.id.contains(&query)
            })
            .map(|(command_index, command)| PaletteItem::Command {
                command_index,
                label: t!(command.label_key).to_string(),
                keystroke: self.command_shortcut_label(command.id, os),
            })
            .collect()
    }

    /// The quick-open mode: the loaded tables/views/routines of every profile (DBeaver's goto
    /// searches the active connection server-side; DBear walks the loaded catalog, and the
    /// server-wide variant is 全局搜索 Ctrl+H).
    fn palette_objects(&self, query: &str) -> Vec<PaletteItem> {
        if query.is_empty() {
            return Vec::new();
        }
        // DBeaver's mask rule: a trailing wildcard is implied, so `users` finds `users`; an
        // explicit `*`/`?` is kept as-is.
        let pattern = format!("{}*", query.to_lowercase());
        let mut items = Vec::new();
        for (connection_index, node) in self.connections.iter().enumerate() {
            let Loadable::Loaded(databases) = &node.databases else {
                continue;
            };
            for database in databases {
                let qualifier = format!("{} / {}", node.profile.name, database.name);
                let Loadable::Loaded(tables) = &database.tables else {
                    continue;
                };
                for table in tables.iter() {
                    // Partitions stay under their parent in the tree; the palette follows.
                    if table.partition_of.is_some() {
                        continue;
                    }
                    let display = table
                        .name
                        .rsplit('.')
                        .next()
                        .unwrap_or(&table.name)
                        .to_string();
                    if !palette_matches(&pattern, &display)
                        && !palette_matches(&pattern, &table.name.to_lowercase())
                    {
                        continue;
                    }
                    let is_view = matches!(table.kind, dbear_core::ObjectKind::View);
                    items.push(PaletteItem::Object {
                        icon: if is_view {
                            "icons/views.svg"
                        } else {
                            "icons/table.svg"
                        },
                        name: display,
                        qualifier: format!("{qualifier} - {}", table.name),
                        target: PaletteTarget::Table {
                            connection_index,
                            database: database.name.clone(),
                            name: table.name.clone(),
                            is_view,
                        },
                    });
                }
                let Loadable::Loaded(routines) = &database.routines else {
                    continue;
                };
                for routine in routines.iter() {
                    if !palette_matches(&pattern, &routine.name.to_lowercase()) {
                        continue;
                    }
                    items.push(PaletteItem::Object {
                        icon: routine_icon(routine.kind),
                        name: routine.name.clone(),
                        qualifier: format!("{qualifier} - {}", routine.name),
                        target: PaletteTarget::Routine {
                            connection_index,
                            database: database.name.clone(),
                            name: routine.name.clone(),
                            kind: routine.kind,
                        },
                    });
                }
            }
        }
        items
    }

    /// Move the selection (the input's Up/Down hook); clamped at the ends.
    pub(super) fn palette_move(&mut self, down: bool, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.command_palette.as_mut() else {
            return;
        };
        if dialog.items.is_empty() {
            return;
        }
        let count = dialog.items.len();
        dialog.selected = if down {
            (dialog.selected + 1).min(count - 1)
        } else {
            dialog.selected.saturating_sub(1)
        };
        cx.notify();
    }

    /// Run the selected row: dispatch the command's action, or open the object (the same
    /// entries the tree and the object lists open).
    pub(super) fn palette_confirm(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.command_palette.take() else {
            return;
        };
        cx.notify();
        let Some(item) = dialog.items.get(dialog.selected) else {
            return;
        };
        match item {
            PaletteItem::Command { command_index, .. } => {
                let run = keymap::COMMANDS[*command_index].run;
                run(window, cx);
            }
            PaletteItem::Object { target, .. } => match target {
                PaletteTarget::Table {
                    connection_index,
                    database,
                    name,
                    is_view,
                } => self.select_table(
                    *connection_index,
                    database.clone(),
                    name.clone(),
                    *is_view,
                    cx,
                ),
                PaletteTarget::Routine {
                    connection_index,
                    database,
                    name,
                    kind,
                } => self.open_routine_by_name(
                    *connection_index,
                    database.clone(),
                    name.clone(),
                    *kind,
                    cx,
                ),
            },
        }
    }

    /// The palette dialog's content: the query input over the result rows (the visible first
    /// rows; the query filters further, so everything reachable stays on screen).
    pub(super) fn command_palette_body(&mut self, cx: &mut Context<'_, Self>) -> AnyElement {
        let theme = self.theme;
        let Some(dialog) = self.command_palette.as_ref() else {
            return div().into_any_element();
        };
        let selected = dialog.selected;
        let weak = cx.entity().downgrade();
        let rows = dialog
            .items
            .iter()
            .take(PALETTE_VISIBLE_ROWS)
            .enumerate()
            .filter_map(|(index, item)| {
                let active = index == selected;
                let (icon, name, tail) = match item {
                    PaletteItem::Command {
                        label, keystroke, ..
                    } => (
                        "icons/chevron-right.svg",
                        label.clone(),
                        keystroke.clone().unwrap_or_default(),
                    ),
                    PaletteItem::Object {
                        icon,
                        name,
                        qualifier,
                        ..
                    } => (*icon, name.clone(), qualifier.clone()),
                };
                let click_weak = weak.clone();
                Some(
                    div()
                        .id(SharedString::from(format!("palette-row-{index}")))
                        .flex()
                        .flex_none()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .w_full()
                        .min_w(px(0.0))
                        .h(px(PALETTE_ROW_HEIGHT))
                        .px(px(10.0))
                        .when(active, |row| row.bg(rgb(theme.button_hover_bg)))
                        .cursor_pointer()
                        .on_click(move |_event, window, cx| {
                            let _ = click_weak.update(cx, |app, cx| {
                                if let Some(dialog) = app.command_palette.as_mut() {
                                    dialog.selected = index;
                                }
                                app.palette_confirm(window, cx);
                            });
                        })
                        .child(tree_img(icon))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(rgb(theme.text))
                                .whitespace_nowrap()
                                .child(name),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .text_size(px(11.5))
                                .text_color(rgb(theme.text_muted))
                                .truncate()
                                .child(tail),
                        ),
                )
            })
            .collect::<Vec<_>>();

        let hint = t!("palette.hint").to_string();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .min_w(px(0.0))
            .children(dialog.input.clone())
            .when(rows.is_empty(), |column| {
                column.child(
                    div()
                        .h(px(PALETTE_ROW_HEIGHT))
                        .flex()
                        .items_center()
                        .text_size(px(11.5))
                        .text_color(rgb(theme.text_muted))
                        .child(t!("palette.no_results").to_string()),
                )
            })
            .children(rows)
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(theme.text_muted))
                    .child(hint),
            )
            .into_any_element()
    }

    // A click on one result row is handled by the row's own `on_click` (it knows its index).
}

/// DBeaver's goto mask, client-side: `*` matches any run, `?` one character, everything else
/// literally, case-insensitive.
fn palette_matches(pattern: &str, name: &str) -> bool {
    let pattern: Vec<char> = pattern.to_lowercase().chars().collect();
    let name: Vec<char> = name.to_lowercase().chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut mark) = (None::<usize>, 0usize);
    while ti < name.len() {
        if pi < pattern.len() && (pattern[pi] == '?' || pattern[pi] == name[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < pattern.len() && pattern[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(star) = star {
            pi = star + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < pattern.len() && pattern[pi] == '*' {
        pi += 1;
    }
    pi == pattern.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_masks_follow_dbeavers_like_rules() {
        // A trailing wildcard is implied by the caller, `?` is one character, `*` any run,
        // and the match is case-insensitive (DBeaver's makeLikePattern semantics).
        assert!(palette_matches("users*", "users"));
        assert!(palette_matches("users*", "Users"));
        assert!(palette_matches("users*", "USERS"));
        assert!(palette_matches("us*s", "users"));
        assert!(palette_matches("u?ers", "users"));
        assert!(palette_matches("USERS*", "users"));
        assert!(!palette_matches("users*", "user_accounts"));
        assert!(palette_matches("*_accounts", "user_accounts"));
        assert!(!palette_matches("*_accounts", "useraccount"));
    }
}
