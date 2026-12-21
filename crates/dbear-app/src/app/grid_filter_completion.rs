//! Completion for the top filter bar (DBeaver's content assist in the result filter): the grid's
//! columns, each with its type icon, and the `WHERE` keywords, offered under the field while the
//! user types and on Ctrl+Space.
//!
//! The popup is gpui-kit's own (`Input::list`, the counterpart of an HTML `<input list>`): it opens
//! under the field as soon as there are rows, moves its highlight with Up/Down, accepts the
//! highlighted row with Enter or a click, closes on Escape, a click elsewhere or a blur, and never
//! takes the focus from the field. This module decides the rows — the word before the caret picks
//! them — and rewrites that word when a row is accepted.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use super::sidebar::column_type_icon;
use super::ui::{InputDecorator, TextKeyCallback};
use super::*;
use dbear_core::DriverDialect;
use gpui::Task;
use gpui_kit::component::IndexPath;
use gpui_kit::component::input::{Input, InputEvent, InputState, MoveDown};
use gpui_kit::component::list::{ListDelegate, ListItem, ListState};

/// One proposal: what its row shows and what accepting it writes over the word before the caret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CompletionItem {
    /// The column's name as the grid shows it, or the keyword.
    pub label: String,
    /// The column as this connection's dialect needs it written (see [`column_reference`]), or the
    /// keyword.
    pub insert: String,
    /// The column's data type, at the row's right end; `None` for a keyword.
    pub data_type: Option<String>,
}

/// The identifier being typed, right before the filter bar's caret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CompletionWord {
    /// What accepting a proposal replaces: the word, plus the identifier quote opening it.
    pub range: Range<usize>,
    /// The characters typed so far (empty right after a space or an operator).
    pub text: String,
    /// The word is opened by `"`, `` ` `` or `[`: the proposal is a complete quoted identifier.
    pub quoted: bool,
}

/// Whether `ch` may appear in an unquoted identifier.
fn is_identifier_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || ch == '$'
}

/// The word before the caret, at byte `caret` of `text`. `None` inside a string literal: a value
/// such as `title = 'id'` is data, not a column name.
pub(super) fn word_before_caret(text: &str, caret: usize) -> Option<CompletionWord> {
    let mut caret = caret.min(text.len());
    while !text.is_char_boundary(caret) {
        caret -= 1;
    }
    let before = &text[..caret];
    // A literal stays open across a doubled (`''`) or an escaped (`\'`) quote.
    let mut chars = before.chars().peekable();
    let (mut in_literal, mut escaped) = (false, false);
    while let Some(ch) = chars.next() {
        if escaped {
            escaped = false;
        } else {
            match ch {
                '\\' => escaped = true,
                '\'' if in_literal && chars.peek() == Some(&'\'') => {
                    chars.next();
                }
                '\'' => in_literal = !in_literal,
                _ => {}
            }
        }
    }
    if in_literal {
        return None;
    }
    let mut start = before.len();
    for ch in before.chars().rev() {
        if !is_identifier_char(ch) {
            break;
        }
        start -= ch.len_utf8();
    }
    let quoted = matches!(before[..start].chars().next_back(), Some('"' | '`' | '['));
    if quoted {
        start -= 1;
    }
    let text = before[start..]
        .trim_start_matches(|ch: char| matches!(ch, '"' | '`' | '['))
        .to_string();
    Some(CompletionWord {
        range: start..caret,
        text,
        quoted,
    })
}

/// The `WHERE` keywords offered after the columns, in this order.
const KEYWORDS: [&str; 10] = [
    "AND",
    "OR",
    "NOT",
    "NULL",
    "IS NULL",
    "IS NOT NULL",
    "LIKE",
    "IN",
    "BETWEEN",
    "EXISTS",
];

/// The proposals for the word before the caret.
///
/// Typing only lists what matches the typed text: the columns whose name starts with the word, then
/// those containing it, both in display order, then the keywords that start with it; a column
/// already typed in full is not proposed again. An explicit request (Ctrl+Space, Down) with no
/// word lists every column and then every keyword. A quoted word is an identifier, so it never
/// gets a keyword.
pub(super) fn completion_items(
    word: &CompletionWord,
    columns: &[ColumnInfo],
    dialect: DriverDialect,
    explicit: bool,
) -> Vec<CompletionItem> {
    let column_item = |column: &ColumnInfo| CompletionItem {
        label: column.name.clone(),
        insert: if word.quoted {
            dialect.quote_identifier(&column.name)
        } else {
            column_reference(&column.name, dialect)
        },
        data_type: (!column.data_type.is_empty()).then(|| column.data_type.clone()),
    };
    let keyword_item = |keyword: &str| CompletionItem {
        label: keyword.to_string(),
        insert: keyword.to_string(),
        data_type: None,
    };
    if word.text.is_empty() {
        if !explicit {
            return Vec::new();
        }
        let items: Vec<CompletionItem> = columns.iter().map(column_item).collect();
        if word.quoted {
            return items;
        }
        return items
            .into_iter()
            .chain(KEYWORDS.into_iter().map(keyword_item))
            .collect();
    }
    let needle = word.text.to_lowercase();
    let mut items = Vec::new();
    for column in columns {
        let name = column.name.to_lowercase();
        if name.starts_with(&needle) && !column.name.eq_ignore_ascii_case(&word.text) {
            items.push(column_item(column));
        }
    }
    for column in columns {
        let name = column.name.to_lowercase();
        if !name.starts_with(&needle) && name.contains(&needle) {
            items.push(column_item(column));
        }
    }
    if !word.quoted {
        items.extend(
            KEYWORDS
                .into_iter()
                .filter(|keyword| {
                    keyword.to_lowercase().starts_with(&needle)
                        && !keyword.eq_ignore_ascii_case(&word.text)
                })
                .map(keyword_item),
        );
    }
    items
}

/// How a column is written into the filter: bare when every engine reads it as this name (a
/// lower-case ASCII identifier that is not a keyword), quoted in the connection's dialect
/// otherwise — mixed-case and reserved names lose their meaning (or their identity) unquoted.
fn column_reference(name: &str, dialect: DriverDialect) -> String {
    let bare = name
        .chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_lowercase() || ch == '_')
        && name
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_')
        && !crate::sql::keywords()
            .iter()
            .any(|keyword| keyword.eq_ignore_ascii_case(name));
    if bare {
        name.to_string()
    } else {
        dialect.quote_identifier(name)
    }
}

/// The grid as the completion sees it, read at every search: the columns on display in display
/// order, and the connection's dialect. `None` once the grid is gone.
type CompletionSource = Rc<dyn Fn(&App) -> Option<(Vec<ColumnInfo>, DriverDialect)>>;

pub(super) fn grid_completion_source(weak: WeakEntity<GridView>) -> CompletionSource {
    Rc::new(move |cx| {
        let grid = weak.upgrade()?;
        let grid = grid.read(cx);
        let shown = grid.state.visible_columns.min(grid.state.columns.len());
        Some((grid.state.columns[..shown].to_vec(), grid.state.dialect))
    })
}

/// The kit list's delegate for the filter bar's completion.
struct FilterCompletion {
    source: CompletionSource,
    /// The kit input behind the bar: read for its text and caret, rewritten on accept.
    input: Entity<InputState>,
    /// Shared with the bar's key hook: set while the user asked for the list (Ctrl+Space, Down).
    explicit: Rc<Cell<bool>>,
    theme: Theme,
    items: Vec<CompletionItem>,
    selected: Option<IndexPath>,
    /// Redoes the rows on every change to the field's text. The kit skips its own search when only
    /// whitespace changed (`c` → `c `), which would leave the rows of a word that is over on show;
    /// it also forgets an explicit request, so the request of a Down that only moved the highlight
    /// never lists everything after the next keystroke.
    _refresh_on_change: Subscription,
}

impl FilterCompletion {
    /// The rows for the field's text and caret as they are now.
    fn refresh(&mut self, input: &Entity<InputState>, explicit: bool, cx: &App) {
        self.items.clear();
        let Some((columns, dialect)) = (self.source)(cx) else {
            return;
        };
        let input = input.read(cx);
        if let Some(word) = word_before_caret(&input.value(), input.cursor()) {
            self.items = completion_items(&word, &columns, dialect, explicit);
        }
    }
}

impl ListDelegate for FilterCompletion {
    type Item = ListItem;

    /// The kit passes the field's whole text; the caret decides what is being typed instead.
    fn perform_search(
        &mut self,
        _query: &str,
        window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Task<()> {
        let explicit = self.explicit.replace(false);
        let input = self.input.clone();
        self.refresh(&input, explicit, cx);
        if !self.items.is_empty() {
            // Highlight the first row right away, so Enter completes the top proposal as it does
            // in DBeaver's content assist instead of submitting the half-typed text. The kit's
            // search clears any highlight once it returns, so this runs after it.
            cx.spawn_in(window, async move |list, cx| {
                let _ = list.update_in(cx, |list, window, cx| {
                    if !list.delegate().items.is_empty() {
                        list.set_selected_index(Some(IndexPath::default()), window, cx);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        Task::ready(())
    }

    fn items_count(&self, _section: usize, _cx: &App) -> usize {
        self.items.len()
    }

    /// A column: its type icon, its name and its data type. A keyword: just its text.
    fn render_item(
        &mut self,
        ix: IndexPath,
        _window: &mut Window,
        _cx: &mut Context<ListState<Self>>,
    ) -> Option<ListItem> {
        let item = self.items.get(ix.row)?;
        let theme = self.theme;
        let row = div().flex().flex_row().items_center().gap_2().w_full();
        let row = match &item.data_type {
            Some(data_type) => row
                .child(
                    img(column_type_icon(data_type))
                        .w(px(13.0))
                        .h(px(13.0))
                        .flex_none(),
                )
                .child(div().child(item.label.clone()))
                .child(div().flex_1())
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(rgb(theme.text_muted))
                        .child(data_type.clone()),
                ),
            None => row.child(div().child(item.label.clone())),
        };
        Some(ListItem::new(ix.row).child(row))
    }

    fn set_selected_index(
        &mut self,
        ix: Option<IndexPath>,
        _window: &mut Window,
        _cx: &mut Context<ListState<Self>>,
    ) {
        self.selected = ix;
    }

    /// Enter or a click: rewrite the word before the caret as the chosen proposal.
    fn confirm(
        &mut self,
        _secondary: bool,
        window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) {
        let Some(item) = self.selected.and_then(|ix| self.items.get(ix.row)).cloned() else {
            return;
        };
        self.input.update(cx, |input, cx| {
            let Some(word) = word_before_caret(&input.value(), input.cursor()) else {
                return;
            };
            input.set_selected_range(word.range, cx);
            input.replace(item.insert, window, cx);
        });
    }
}

/// The filter bar's two [`TextInput`] hooks for the completion: the decorator that attaches the
/// kit list popup to the field, and the key hook for Ctrl+Space and the Down that opens the list.
pub(super) struct FilterCompletionHooks {
    pub decorator: InputDecorator,
    pub on_key: TextKeyCallback,
}

pub(super) fn filter_completion_hooks(
    source: CompletionSource,
    theme: Theme,
) -> FilterCompletionHooks {
    let explicit = Rc::new(Cell::new(false));
    // The kit list needs a `Window`, so it is created with the field's inner state, on the bar's
    // first render; both are kept here for the key hook.
    let list: Rc<RefCell<Option<Entity<ListState<FilterCompletion>>>>> =
        Rc::new(RefCell::new(None));
    let state: Rc<RefCell<Option<Entity<InputState>>>> = Rc::new(RefCell::new(None));
    let decorator = {
        let (list, state, explicit, source) = (
            list.clone(),
            state.clone(),
            explicit.clone(),
            source.clone(),
        );
        Rc::new(
            move |input: Input,
                  inner: &Entity<InputState>,
                  window: &mut Window,
                  cx: &mut Context<TextInput>| {
                *state.borrow_mut() = Some(inner.clone());
                // Read the slot before creating anything: a borrow held across the `match` would
                // still be alive when the new list is stored in it.
                let existing = list.borrow().clone();
                let list = match existing {
                    Some(list) => list,
                    None => {
                        let created = cx.new(|cx| {
                            let refresh_on_change = cx.subscribe(
                                inner,
                                |this: &mut ListState<FilterCompletion>,
                                 inner: Entity<InputState>,
                                 event: &InputEvent,
                                 cx: &mut Context<ListState<FilterCompletion>>| {
                                    if !matches!(event, InputEvent::Change) {
                                        return;
                                    }
                                    let delegate = this.delegate_mut();
                                    delegate.explicit.set(false);
                                    delegate.refresh(&inner, false, cx);
                                    // The kit's popup observes the list, so this closes it too
                                    // when the last row is gone.
                                    cx.notify();
                                },
                            );
                            ListState::new(
                                FilterCompletion {
                                    source: source.clone(),
                                    input: inner.clone(),
                                    explicit: explicit.clone(),
                                    theme,
                                    items: Vec::new(),
                                    selected: None,
                                    _refresh_on_change: refresh_on_change,
                                },
                                window,
                                cx,
                            )
                        });
                        *list.borrow_mut() = Some(created.clone());
                        created
                    }
                };
                input.list(&list)
            },
        )
    };
    let on_key = {
        let (list, state, explicit) = (list.clone(), state.clone(), explicit.clone());
        Rc::new(
            move |event: &KeyDownEvent, window: &mut Window, cx: &mut Context<TextInput>| {
                let keystroke = &event.keystroke;
                let unmodified = !keystroke.modifiers.shift
                    && !keystroke.modifiers.control
                    && !keystroke.modifiers.alt
                    && !keystroke.modifiers.platform;
                let assist = keystroke.key == "space"
                    && keystroke.modifiers.control
                    && !keystroke.modifiers.shift
                    && !keystroke.modifiers.alt;
                // Ctrl+Space (DBeaver's content assist) and the Down the kit popup opens on.
                if !assist && !(keystroke.key == "down" && unmodified) {
                    return false;
                }
                explicit.set(true);
                // List what the caret is on now: the kit skips its own search where the text did
                // not change since the last one, and a click may have moved the caret.
                let Some((list, state)) = list.borrow().clone().zip(state.borrow().clone()) else {
                    return assist;
                };
                let has_items = list.update(cx, |list, cx| {
                    list.delegate_mut().refresh(&state, true, cx);
                    cx.notify();
                    !list.delegate().items.is_empty()
                });
                if assist {
                    // The kit popup opens on a Down action: ask it for that one. Clear the
                    // highlight first, so that an open popup selects the first row rather than
                    // stepping past it.
                    list.update(cx, |list, cx| list.set_selected_index(None, window, cx));
                    window.dispatch_action(Box::new(MoveDown), cx);
                    return true;
                }
                if has_items {
                    // Down opens a list past its first search: it starts with its first row
                    // highlighted.
                    list.update(cx, |list, cx| {
                        list.set_selected_index(Some(IndexPath::default()), window, cx);
                        cx.notify();
                    });
                }
                false
            },
        )
    };
    FilterCompletionHooks { decorator, on_key }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, Modifiers, Render, TestAppContext, VisualTestContext, point, size};

    fn columns(names: &[(&str, &str)]) -> Vec<ColumnInfo> {
        names
            .iter()
            .map(|(name, data_type)| ColumnInfo {
                name: name.to_string(),
                data_type: data_type.to_string(),
                nullable: true,
                primary_key: false,
                auto_increment: false,
                generated: false,
                comment: String::new(),
                complex: None,
            })
            .collect()
    }

    fn labels(items: &[CompletionItem]) -> Vec<&str> {
        items.iter().map(|item| item.label.as_str()).collect()
    }

    fn word(text: &str) -> Option<CompletionWord> {
        word_before_caret(text, text.len())
    }

    #[test]
    fn the_word_before_the_caret_is_the_identifier_being_typed() {
        let typed = word("price > 40 and pri").expect("a word");
        assert_eq!(typed.text, "pri");
        assert_eq!(typed.range, 15..18);
        assert!(!typed.quoted);

        // Right after a space, an operator or in an empty field there is no word yet.
        for text in ["price ", "price>", ""] {
            let empty = word(text).expect("a word");
            assert!(empty.text.is_empty(), "{text:?}");
            assert_eq!(empty.range, text.len()..text.len());
        }

        // An opening quote is part of what a proposal replaces.
        let quoted = word("\"Pri").expect("a word");
        assert!(quoted.quoted);
        assert_eq!(quoted.text, "Pri");
        assert_eq!(quoted.range, 0..4);

        // The caret can sit before the end, between the bytes of a character, or past them.
        let text_of = |text: &str, caret: usize| {
            word_before_caret(text, caret)
                .map(|word| word.text)
                .unwrap_or_default()
        };
        assert_eq!(text_of("price > 40", 5), "price");
        assert_eq!(text_of("备注 = 1", "备".len() + 1), "备");
        assert_eq!(text_of("pri", 99), "pri");
    }

    #[test]
    fn a_string_literal_proposes_nothing() {
        assert!(word_before_caret("title = 'sql", 12).is_none());
        // A closed literal is over: the next word is a column again.
        assert_eq!(
            word("title = 'sql' and n").map(|w| w.text),
            Some("n".to_string())
        );
        // A doubled or an escaped quote does not close the literal.
        assert!(word("note = 'it''s ok").is_none());
        assert!(word(r"note = 'it\'s ok").is_none());
    }

    #[test]
    fn typing_lists_the_matching_columns_then_keywords() {
        let table = columns(&[
            ("course_id", "INTEGER"),
            ("title", "VARCHAR(200)"),
            ("published", "INTEGER"),
            ("price", "REAL"),
        ]);
        let propose = |typed: &str, explicit| {
            completion_items(
                &word(typed).expect("a word"),
                &table,
                DriverDialect::Sqlite,
                explicit,
            )
        };

        // The columns that start with the word, in display order.
        assert_eq!(labels(&propose("p", false)), ["published", "price"]);
        // Matching is not case-sensitive, and the column typed in full is not offered again.
        assert_eq!(labels(&propose("PRI", false)), ["price"]);
        assert!(propose("price", false).is_empty());

        // A column that merely contains the word follows the ones that start with it, and the
        // keywords that start with it come last.
        assert_eq!(
            labels(&propose("i", false)),
            [
                "course_id",
                "title",
                "published",
                "price",
                "IS NULL",
                "IS NOT NULL",
                "IN"
            ]
        );
        assert_eq!(labels(&propose("n", false)), ["NOT", "NULL"]);
        assert!(propose("AND", false).is_empty());
    }

    #[test]
    fn only_an_explicit_request_lists_everything() {
        let table = columns(&[("id", "INTEGER"), ("Title", "TEXT")]);
        let everything = |quoted, explicit| {
            completion_items(
                &CompletionWord {
                    range: 0..0,
                    text: String::new(),
                    quoted,
                },
                &table,
                DriverDialect::Postgres,
                explicit,
            )
        };

        // Typing a space does not pop the whole list up.
        assert!(everything(false, false).is_empty());
        assert_eq!(
            labels(&everything(false, true)),
            [
                "id",
                "Title",
                "AND",
                "OR",
                "NOT",
                "NULL",
                "IS NULL",
                "IS NOT NULL",
                "LIKE",
                "IN",
                "BETWEEN",
                "EXISTS",
            ]
        );

        // A quoted word is an identifier: columns only, each written as a complete quoted name.
        let items = everything(true, true);
        assert_eq!(labels(&items), ["id", "Title"]);
        assert_eq!(items[0].insert, "\"id\"");
        assert_eq!(items[1].insert, "\"Title\"");

        // The same while typing after the quote, in the connection's own quote characters.
        let items = completion_items(
            &word("`ti").expect("a word"),
            &table,
            DriverDialect::Mysql,
            false,
        );
        assert_eq!(labels(&items), ["Title"]);
        assert_eq!(items[0].insert, "`Title`");
    }

    #[test]
    fn a_column_is_written_bare_only_when_every_engine_reads_it() {
        let table = columns(&[("price", "REAL"), ("Unit Price", "MONEY"), ("order", "INT")]);
        let inserts = |dialect| {
            completion_items(&word("").expect("a word"), &table, dialect, true)
                .into_iter()
                .map(|item| item.insert)
                .collect::<Vec<_>>()
        };

        // A lower-case plain name stays bare; mixed case, spaces and reserved words are quoted in
        // the connection's dialect.
        assert_eq!(
            inserts(DriverDialect::SqlServer),
            [
                "price",
                "[Unit Price]",
                "[order]",
                "AND",
                "OR",
                "NOT",
                "NULL",
                "IS NULL",
                "IS NOT NULL",
                "LIKE",
                "IN",
                "BETWEEN",
                "EXISTS"
            ]
        );
        assert_eq!(inserts(DriverDialect::Oracle)[1], "\"Unit Price\"");
        assert_eq!(inserts(DriverDialect::Mysql)[2], "`order`");
    }

    #[test]
    fn the_row_of_a_column_shows_its_name_and_type() {
        let table = columns(&[("price", "REAL"), ("note", "")]);
        let items = completion_items(
            &word("").expect("a word"),
            &table,
            DriverDialect::Sqlite,
            true,
        );
        assert_eq!(
            items
                .iter()
                .map(|item| item.data_type.clone())
                .collect::<Vec<_>>(),
            [
                Some("REAL".to_string()),
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None
            ]
        );
    }

    /// A filter bar field in a real window, completing a fixed set of columns.
    struct Field {
        field: Entity<TextInput>,
    }

    impl Render for Field {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .p_2()
                .child(div().w(px(300.)).child(self.field.clone()))
        }
    }

    struct Bar {
        cx: VisualTestContext,
        field: Entity<TextInput>,
        /// How many times Enter reached the bar's apply.
        applied: Rc<Cell<usize>>,
    }

    impl Bar {
        fn draw(&mut self) {
            self.cx.run_until_parked();
            self.cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        }

        fn keys(&mut self, keys: &str) {
            for key in keys.split(' ') {
                self.cx.simulate_keystrokes(key);
                self.draw();
            }
        }

        fn text(&self) -> String {
            self.field.read_with(&self.cx, |field, cx| {
                field.current_text(cx).unwrap_or_default()
            })
        }

        fn focused(&mut self) -> bool {
            let field = self.field.clone();
            self.cx
                .update(|window, cx| field.read(cx).is_focused(window, cx))
        }
    }

    fn mount(cx: &mut TestAppContext) -> Bar {
        cx.update(gpui_kit::init);
        let applied = Rc::new(Cell::new(0));
        let view = cx.update(|cx| {
            let table = columns(&[
                ("course_id", "INTEGER"),
                ("title", "VARCHAR(200)"),
                ("published", "INTEGER"),
                ("price", "REAL"),
            ]);
            let hooks = filter_completion_hooks(
                Rc::new(move |_| Some((table.clone(), DriverDialect::Sqlite))),
                Theme::light(),
            );
            let record = applied.clone();
            let field = cx.new(|cx| {
                TextInput::new(Theme::light(), "", TextInputOptions::default(), cx)
                    .decorate(hooks.decorator)
                    .on_key(hooks.on_key)
                    .on_submit(Rc::new(move |_window, _cx| {
                        record.set(record.get() + 1);
                    }))
            });
            cx.new(|_cx| Field {
                field: field.clone(),
            })
        });
        let (handle, view) = crate::app::open_test_window(cx, size(px(400.), px(300.)), view);
        let mut cx = VisualTestContext::from_window(handle, cx);
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.update(|window, cx| {
            let field = view.read(cx).field.clone();
            field.update(cx, |field, cx| field.focus_state(window, cx));
            let _ = window.draw(cx);
        });
        let field = view.read_with(&cx, |view, _| view.field.clone());
        Bar { cx, field, applied }
    }

    /// Down on an empty field is an explicit request too: it lists every column with the first
    /// highlighted, so Enter completes it.
    #[gpui_kit::test]
    fn down_on_an_empty_field_lists_every_column(cx: &mut TestAppContext) {
        let mut bar = mount(cx);
        bar.keys("down");
        assert_eq!(bar.text(), "");
        bar.keys("enter");
        assert_eq!(bar.text(), "course_id");
    }

    /// Typing offers the matching columns with the first highlighted; Enter accepts it in place,
    /// without applying the filter. The next Enter, with the list gone, applies.
    #[gpui_kit::test]
    fn typing_highlights_the_first_column_and_enter_accepts_it(cx: &mut TestAppContext) {
        let mut bar = mount(cx);
        bar.keys("p");
        assert_eq!(bar.text(), "p");
        bar.keys("enter");
        assert_eq!(bar.text(), "published", "the first column starting with p");
        assert_eq!(bar.applied.get(), 0, "accepting is not applying");
        assert!(bar.focused(), "the list never takes the focus");

        bar.keys("enter");
        assert_eq!(bar.applied.get(), 1);

        // Accepting is one undoable edit.
        bar.keys("ctrl-z");
        assert_eq!(bar.text(), "p");
    }

    /// Down moves the highlight from the first column to the next one.
    #[gpui_kit::test]
    fn down_moves_the_highlight_to_the_next_column(cx: &mut TestAppContext) {
        let mut bar = mount(cx);
        bar.keys("p down enter");
        assert_eq!(bar.text(), "price");
        assert_eq!(bar.applied.get(), 0);
    }

    /// Enter on text nothing is highlighted for applies the filter, exactly as before the list
    /// existed: a column typed in full offers nothing to accept.
    #[gpui_kit::test]
    fn enter_on_the_typed_text_applies_the_filter(cx: &mut TestAppContext) {
        let mut bar = mount(cx);
        bar.keys("p r i c e");
        assert_eq!(bar.text(), "price");
        bar.keys("enter");
        assert_eq!(bar.applied.get(), 1);
        assert_eq!(bar.text(), "price");
    }

    /// Escape only closes the list; Down brings it back with its first row highlighted.
    #[gpui_kit::test]
    fn escape_closes_the_list(cx: &mut TestAppContext) {
        let mut bar = mount(cx);
        bar.keys("t i escape");
        bar.keys("enter");
        assert_eq!(bar.text(), "ti", "Enter applied the typed text");
        assert_eq!(bar.applied.get(), 1);

        bar.keys("down enter");
        assert_eq!(bar.text(), "title");
    }

    /// Ctrl+Space lists every column from an empty field, and a word in the middle of the
    /// expression is completed in place.
    #[gpui_kit::test]
    fn ctrl_space_lists_everything_and_completes_the_word_before_the_caret(
        cx: &mut TestAppContext,
    ) {
        let mut bar = mount(cx);
        bar.keys("ctrl-space");
        assert_eq!(bar.applied.get(), 0, "Ctrl+Space typed no space");
        bar.keys("enter");
        assert_eq!(bar.text(), "course_id", "the first column is highlighted");

        bar.keys("space 4 0 space a n");
        bar.keys("enter");
        assert_eq!(bar.text(), "course_id 40 AND");
    }

    /// Ctrl+Space while the list is already showing keeps the first row highlighted instead of
    /// stepping down to the next one.
    #[gpui_kit::test]
    fn ctrl_space_keeps_the_first_row_highlighted(cx: &mut TestAppContext) {
        let mut bar = mount(cx);
        bar.keys("p ctrl-space enter");
        assert_eq!(bar.text(), "published", "the first column starting with p");
        assert_eq!(bar.applied.get(), 0);
    }

    /// A typed space asks for nothing: the list of the word before it is gone, so Enter applies
    /// the typed text as it is.
    #[gpui_kit::test]
    fn a_space_does_not_pop_the_list_up(cx: &mut TestAppContext) {
        let mut bar = mount(cx);
        bar.keys("c space enter");
        assert_eq!(bar.text(), "c ");
        assert_eq!(bar.applied.get(), 1);
    }

    /// Clicking a row accepts it and leaves the focus in the field.
    #[gpui_kit::test]
    fn clicking_a_row_accepts_it(cx: &mut TestAppContext) {
        let mut bar = mount(cx);
        bar.keys("p r");
        // The field sits 8px from the top; the first row is a short way below it.
        bar.cx
            .simulate_click(point(px(40.), px(60.)), Modifiers::default());
        bar.draw();
        assert_eq!(bar.text(), "price");
        assert!(bar.focused());
    }
}
