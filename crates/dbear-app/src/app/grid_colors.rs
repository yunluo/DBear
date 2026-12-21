//! DBeaver's data coloring (数据着色): per-table row/column color rules.
//!
//! A rule is attached to one column and either compares the column's value with an operator
//! (`=`, `<>`, `>`, `>=`, `<`, `<=`, `LIKE`, `NOT LIKE`, `ILIKE`, `REGEX`) or maps a numeric value
//! across a range onto a color gradient. Matches color the whole row by default, or only the
//! matched column's cell when `single_column` is set. Rules are stored per table (keyed like the
//! remembered field layouts, or by connection + SQL for an ad-hoc query result) and evaluated
//! locally while the grid renders, so staged edits and pending inserts recolor immediately.
//!
//! The dialog mirrors DBeaver's "Customize colors": columns on the left, the selected column's
//! rules above the rule editor on the right (operator, value(s), range/gradient, single-column,
//! foreground/background colors). Changes are applied on 应用 and persisted in settings.

use super::dialogs::{DIALOG_ENTRANCE, take_dialog_focus};
use super::*;
use dbear_config::{GridColorOperator, GridColorRule};
use gpui_kit::component::WindowExt;
use gpui_kit::component::dialog::DialogButtonProps;
use regex::{Regex, RegexBuilder};
use std::cmp::Ordering;
use std::sync::Arc;

/// Quick-pick colors offered beside every color field (plus the `×` clear chip and free hex text).
const COLOR_PRESETS: [&str; 16] = [
    "#e03131", "#f08c00", "#f2c94c", "#2f9e44", "#0c8599", "#1971c2", "#7048e8", "#d6336c",
    "#ffc9c9", "#ffd8a8", "#fff3bf", "#b2f2bb", "#99e9f2", "#a5d8ff", "#d0bfff", "#e9ecef",
];

/// The default colors a newly added rule starts with: a soft amber highlight with dark text so
/// it is readable on both the light and dark palettes until the user picks their own.
const NEW_RULE_BACKGROUND: &str = "#fff2b3";
const NEW_RULE_FOREGROUND: &str = "#1f2328";

/// Parse a `#RRGGBB` / `RRGGBB` / `#RGB` color into `0xRRGGBB`.
pub(super) fn parse_hex_color(text: &str) -> Option<u32> {
    let trimmed = text.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    let expanded;
    let hex = if hex.len() == 3 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        expanded = hex.chars().flat_map(|c| [c, c]).collect::<String>();
        expanded.as_str()
    } else {
        hex
    };
    if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(hex, 16).ok()
}

/// Normalize a valid color string to lowercase `#rrggbb`. Empty input is not a color (`None`).
pub(super) fn normalize_hex_color(text: &str) -> Option<String> {
    parse_hex_color(text).map(|value| format!("#{value:06x}"))
}

/// Linear interpolation between two `0xRRGGBB` colors (`t` clamped to `[0, 1]`).
fn interpolate_color(start: u32, end: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let channel = |shift: u32| {
        let a = ((start >> shift) & 0xff) as f32;
        let b = ((end >> shift) & 0xff) as f32;
        (a + (b - a) * t).round().clamp(0.0, 255.0) as u32
    };
    (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

/// Parse a finite numeric value for range gradients and numeric comparisons.
pub(super) fn parse_number(text: &str) -> Option<f64> {
    text.trim()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
}

/// Convert a SQL `LIKE` pattern (`%`, `_`, `\` escape) into a full-match regex.
fn like_regex(pattern: &str, case_insensitive: bool) -> Option<Regex> {
    let mut out = String::from("(?s)^");
    let mut chars = pattern.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                if let Some(next) = chars.next() {
                    out.push_str(&regex::escape(&next.to_string()));
                } else {
                    out.push_str(r"\\");
                }
            }
            '%' => out.push_str(".*"),
            '_' => out.push('.'),
            other => out.push_str(&regex::escape(&other.to_string())),
        }
    }
    out.push('$');
    RegexBuilder::new(&out)
        .case_insensitive(case_insensitive)
        .build()
        .ok()
}

/// Compare a cell's text with a rule's value: numeric when both sides are numbers, otherwise
/// string comparison. Mixed numeric/text pairs are incomparable (`None`).
fn compare_values(text: &str, rule_value: &str) -> Option<Ordering> {
    match (parse_number(text), parse_number(rule_value)) {
        (Some(a), Some(b)) => a.partial_cmp(&b),
        (None, None) => Some(text.cmp(rule_value)),
        _ => None,
    }
}

/// The foreground/background override a rule or row produces.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct RuleColors {
    pub foreground: Option<u32>,
    pub background: Option<u32>,
}

impl RuleColors {
    fn is_empty(self) -> bool {
        self.foreground.is_none() && self.background.is_none()
    }

    fn merge(&mut self, other: Self) {
        if other.foreground.is_some() {
            self.foreground = other.foreground;
        }
        if other.background.is_some() {
            self.background = other.background;
        }
    }
}

/// The colors one display row resolves to: whole-row overrides plus per-column cell overrides.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct RowRuleColors {
    pub row: RuleColors,
    pub cells: Vec<RuleColors>,
}

#[derive(Clone)]
struct PreparedRule {
    column: usize,
    operator: GridColorOperator,
    value: String,
    range: bool,
    range_min: Option<f64>,
    range_max: Option<f64>,
    matcher: Option<Regex>,
    single_column: bool,
    foreground: Option<u32>,
    background: Option<u32>,
    foreground2: Option<u32>,
    background2: Option<u32>,
}

impl PreparedRule {
    fn colors_for(&self, text: &str) -> RuleColors {
        if self.range {
            let (Some(min), Some(max)) = (self.range_min, self.range_max) else {
                return RuleColors::default();
            };
            let Some(value) = parse_number(text) else {
                return RuleColors::default();
            };
            if value < min || value > max {
                return RuleColors::default();
            }
            let t = if max > min {
                ((value - min) / (max - min)).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            let background = match (self.background, self.background2) {
                (Some(a), Some(b)) => Some(interpolate_color(a, b, t)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                _ => None,
            };
            let foreground = match (self.foreground, self.foreground2) {
                (Some(a), Some(b)) => Some(interpolate_color(a, b, t)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                _ => None,
            };
            return RuleColors {
                foreground,
                background,
            };
        }

        let matched = match self.operator {
            GridColorOperator::Equals => compare_values(text, &self.value) == Some(Ordering::Equal),
            GridColorOperator::NotEquals => {
                compare_values(text, &self.value) != Some(Ordering::Equal)
            }
            GridColorOperator::Greater => {
                compare_values(text, &self.value) == Some(Ordering::Greater)
            }
            GridColorOperator::GreaterEquals => matches!(
                compare_values(text, &self.value),
                Some(Ordering::Greater | Ordering::Equal)
            ),
            GridColorOperator::Less => compare_values(text, &self.value) == Some(Ordering::Less),
            GridColorOperator::LessEquals => matches!(
                compare_values(text, &self.value),
                Some(Ordering::Less | Ordering::Equal)
            ),
            GridColorOperator::Like | GridColorOperator::ILike | GridColorOperator::Regex => self
                .matcher
                .as_ref()
                .is_some_and(|matcher| matcher.is_match(text)),
            GridColorOperator::NotLike => self
                .matcher
                .as_ref()
                .is_some_and(|matcher| !matcher.is_match(text)),
        };
        if matched {
            RuleColors {
                foreground: self.foreground,
                background: self.background,
            }
        } else {
            RuleColors::default()
        }
    }
}

/// The compiled form of one grid's color rules, rebuilt once per render so regexes and colors
/// are parsed once rather than once per rendered cell.
#[derive(Clone, Default)]
pub(crate) struct PreparedColorRules {
    rules: Vec<PreparedRule>,
}

/// A grid's last compiled color rules together with the exact rule list and column-name sequence
/// they were compiled against. Renders reuse the compiled form while both are unchanged, so
/// spinner/selection frames stop re-running `Regex::new` (正则编译是每帧重活).
#[derive(Clone)]
pub(crate) struct ColorRulesCache {
    pub(crate) rules: Vec<GridColorRule>,
    pub(crate) columns: Vec<String>,
    pub(crate) prepared: Arc<PreparedColorRules>,
}

impl PreparedColorRules {
    pub(super) fn new(rules: &[GridColorRule], columns: &[ColumnInfo]) -> Self {
        let mut prepared = Vec::new();
        for rule in rules {
            let Some(column) = columns.iter().position(|info| info.name == rule.column) else {
                continue;
            };
            let foreground = parse_hex_color(&rule.foreground);
            let background = parse_hex_color(&rule.background);
            let foreground2 = parse_hex_color(&rule.foreground2);
            let background2 = parse_hex_color(&rule.background2);
            let has_color = foreground.is_some()
                || background.is_some()
                || (rule.range && (foreground2.is_some() || background2.is_some()));
            if !has_color {
                continue;
            }
            let (range_min, range_max) = if rule.range {
                let (Some(min), Some(max)) =
                    (parse_number(&rule.value), parse_number(&rule.value2))
                else {
                    continue;
                };
                if min > max {
                    continue;
                }
                (Some(min), Some(max))
            } else {
                (None, None)
            };
            let matcher = match rule.operator {
                GridColorOperator::Like | GridColorOperator::NotLike => {
                    like_regex(&rule.value, false)
                }
                GridColorOperator::ILike => like_regex(&rule.value, true),
                GridColorOperator::Regex => Regex::new(&format!("^(?:{})$", rule.value)).ok(),
                _ => None,
            };
            prepared.push(PreparedRule {
                column,
                operator: rule.operator,
                value: rule.value.clone(),
                range: rule.range,
                range_min,
                range_max,
                matcher,
                single_column: rule.single_column,
                foreground,
                background,
                foreground2,
                background2,
            });
        }
        Self { rules: prepared }
    }

    /// Evaluate every rule against one display row. `texts` and `nulls` are aligned with the
    /// columns slice the rules were compiled against; `nulls` marks SQL `NULL` cells (which never
    /// match a rule, matching SQL comparison semantics).
    pub(super) fn evaluate(&self, texts: &[String], nulls: &[bool]) -> RowRuleColors {
        if self.rules.is_empty() {
            return RowRuleColors::default();
        }
        let mut out = RowRuleColors {
            row: RuleColors::default(),
            cells: vec![RuleColors::default(); texts.len()],
        };
        for rule in &self.rules {
            let Some(text) = texts.get(rule.column) else {
                continue;
            };
            if nulls.get(rule.column).copied().unwrap_or(false) {
                continue;
            }
            let colors = rule.colors_for(text);
            if colors.is_empty() {
                continue;
            }
            if rule.single_column {
                if let Some(cell) = out.cells.get_mut(rule.column) {
                    cell.merge(colors);
                }
            } else {
                out.row.merge(colors);
            }
        }
        out
    }
}

/// The settings key of a grid's color rules: the table identity when the grid is backed by a
/// table, otherwise the connection name plus the executed SQL for an ad-hoc query result.
pub(super) fn color_rules_key_for(
    connection_id: &str,
    database: &str,
    table: &str,
    connection_name: &str,
    sql: Option<&str>,
) -> Option<String> {
    if !connection_id.is_empty() {
        Some(format!("{connection_id}\u{1f}{database}\u{1f}{table}"))
    } else {
        sql.map(|sql| format!("query\u{1f}{connection_name}\u{1f}{sql}"))
    }
}

pub(super) fn color_rules_key(state: &GridState) -> Option<String> {
    color_rules_key_for(
        &state.connection_id,
        &state.database,
        &state.table,
        &state.connection_name,
        state.sql.as_deref(),
    )
}

fn color_rule_summary(rule: &GridColorRule) -> String {
    if rule.range {
        format!("{}: {} ~ {}", rule.column, rule.value, rule.value2)
    } else {
        format!("{} {} {}", rule.column, rule.operator.symbol(), rule.value)
    }
}

fn color_section_label(text: String, theme: Theme) -> impl IntoElement {
    div()
        .text_size(px(11.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(theme.text_muted))
        .child(text)
}

fn color_operator_options() -> Vec<ComboOption> {
    GridColorOperator::ALL
        .into_iter()
        .map(|operator| ComboOption::new(operator.id(), operator.symbol()))
        .collect()
}

/// One editable field of the dialog's selected rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ColorRuleField {
    Value,
    Value2,
    Background,
    Background2,
    Foreground,
    Foreground2,
}

impl ColorRuleField {
    fn id(self) -> &'static str {
        match self {
            ColorRuleField::Value => "value",
            ColorRuleField::Value2 => "value2",
            ColorRuleField::Background => "background",
            ColorRuleField::Background2 => "background2",
            ColorRuleField::Foreground => "foreground",
            ColorRuleField::Foreground2 => "foreground2",
        }
    }

    fn read(self, rule: &GridColorRule) -> &str {
        match self {
            ColorRuleField::Value => &rule.value,
            ColorRuleField::Value2 => &rule.value2,
            ColorRuleField::Background => &rule.background,
            ColorRuleField::Background2 => &rule.background2,
            ColorRuleField::Foreground => &rule.foreground,
            ColorRuleField::Foreground2 => &rule.foreground2,
        }
    }

    fn write(self, rule: &mut GridColorRule, text: String) {
        match self {
            ColorRuleField::Value => rule.value = text,
            ColorRuleField::Value2 => rule.value2 = text,
            ColorRuleField::Background => rule.background = text,
            ColorRuleField::Background2 => rule.background2 = text,
            ColorRuleField::Foreground => rule.foreground = text,
            ColorRuleField::Foreground2 => rule.foreground2 = text,
        }
    }
}

/// The 自定义颜色 dialog state: a working copy of the grid's rules, the selected column and
/// rule, and the input entities of the rule editor.
pub(super) struct GridColorDialog {
    pub(super) key: String,
    pub(super) title: String,
    pub(super) columns: Vec<String>,
    pub(super) rules: Vec<GridColorRule>,
    pub(super) selected_column: Option<String>,
    pub(super) selected_rule: Option<usize>,
    value_input: Option<Entity<TextInput>>,
    value2_input: Option<Entity<TextInput>>,
    background_input: Option<Entity<TextInput>>,
    background2_input: Option<Entity<TextInput>>,
    foreground_input: Option<Entity<TextInput>>,
    foreground2_input: Option<Entity<TextInput>>,
    operator_combo: Option<Entity<ComboBox>>,
    pub(super) error: Option<String>,
}

impl GridColorDialog {
    fn rule(&self) -> Option<&GridColorRule> {
        self.selected_rule.and_then(|index| self.rules.get(index))
    }

    fn input_for(&self, field: ColorRuleField) -> Option<&Entity<TextInput>> {
        match field {
            ColorRuleField::Value => self.value_input.as_ref(),
            ColorRuleField::Value2 => self.value2_input.as_ref(),
            ColorRuleField::Background => self.background_input.as_ref(),
            ColorRuleField::Background2 => self.background2_input.as_ref(),
            ColorRuleField::Foreground => self.foreground_input.as_ref(),
            ColorRuleField::Foreground2 => self.foreground2_input.as_ref(),
        }
    }

    fn field_entities(&self) -> [(ColorRuleField, Option<Entity<TextInput>>); 6] {
        [
            (ColorRuleField::Value, self.value_input.clone()),
            (ColorRuleField::Value2, self.value2_input.clone()),
            (ColorRuleField::Background, self.background_input.clone()),
            (ColorRuleField::Background2, self.background2_input.clone()),
            (ColorRuleField::Foreground, self.foreground_input.clone()),
            (ColorRuleField::Foreground2, self.foreground2_input.clone()),
        ]
    }

    pub(super) fn update_theme(&self, theme: Theme, cx: &mut Context<'_, AppView>) {
        for (_, entity) in self.field_entities() {
            if let Some(entity) = entity {
                entity.update(cx, |input, cx| input.set_theme(theme, cx));
            }
        }
        if let Some(combo) = self.operator_combo.clone() {
            combo.update(cx, |combo, cx| combo.set_theme(theme, cx));
        }
    }

    /// Push the selected rule's fields into the text inputs and operator dropdown.
    fn sync_controls(&self, cx: &mut Context<'_, AppView>) {
        let rule = self.rule();
        for (field, entity) in self.field_entities() {
            if let Some(entity) = entity {
                let text = rule
                    .map(|rule| field.read(rule).to_string())
                    .unwrap_or_default();
                entity.update(cx, |input, cx| input.set_text(text, cx));
            }
        }
        if let Some(combo) = self.operator_combo.clone() {
            let selected = rule.map(|rule| rule.operator.id().to_string());
            let enabled = rule.is_some_and(|rule| !rule.range);
            combo.update(cx, |combo, cx| {
                if let Some(selected) = selected {
                    combo.set_selected(selected, cx);
                }
                combo.set_enabled(enabled, cx);
            });
        }
    }
}

/// Why a rule working copy could not be applied.
#[derive(Debug)]
enum ColorRuleError {
    Hex(String),
    Bounds,
    Pattern,
}

impl ColorRuleError {
    fn message(&self) -> String {
        match self {
            ColorRuleError::Hex(value) => {
                t!("grid.colors.invalid_color", value = value.as_str()).to_string()
            }
            ColorRuleError::Bounds => t!("grid.colors.invalid_range").to_string(),
            ColorRuleError::Pattern => t!("grid.colors.invalid_regex").to_string(),
        }
    }
}

/// Validate and normalize the working rules before saving: colors become `#rrggbb`, range bounds
/// must be numeric with start <= end, and regex patterns must compile.
fn validate_color_rules(rules: &[GridColorRule]) -> Result<Vec<GridColorRule>, ColorRuleError> {
    let mut normalized = Vec::with_capacity(rules.len());
    for rule in rules {
        let mut rule = rule.clone();
        let normalize = |value: &str| -> Result<String, ColorRuleError> {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                return Ok(String::new());
            }
            normalize_hex_color(trimmed).ok_or_else(|| ColorRuleError::Hex(trimmed.to_string()))
        };
        rule.foreground = normalize(&rule.foreground)?;
        rule.background = normalize(&rule.background)?;
        rule.foreground2 = normalize(&rule.foreground2)?;
        rule.background2 = normalize(&rule.background2)?;
        rule.value = rule.value.trim().to_string();
        rule.value2 = rule.value2.trim().to_string();
        if rule.range {
            let (Some(min), Some(max)) = (parse_number(&rule.value), parse_number(&rule.value2))
            else {
                return Err(ColorRuleError::Bounds);
            };
            if min > max {
                return Err(ColorRuleError::Bounds);
            }
        } else if rule.operator == GridColorOperator::Regex
            && Regex::new(&format!("^(?:{})$", rule.value)).is_err()
        {
            return Err(ColorRuleError::Pattern);
        }
        normalized.push(rule);
    }
    Ok(normalized)
}

impl GridView {
    /// Compile the grid's current color rules for one render, reusing the cached compilation
    /// while the rule list and column order are unchanged. The rules live on `AppView` so the
    /// dialog can update them; reading the weak handle here keeps every grid (table tab or query
    /// result) in sync without threading them through `GridState`.
    pub(super) fn prepared_color_rules(
        &self,
        cx: &App,
        columns: &[ColumnInfo],
    ) -> Arc<PreparedColorRules> {
        let Some(key) = color_rules_key(&self.state) else {
            *self.state.color_rules_cache.borrow_mut() = None;
            return Arc::new(PreparedColorRules::default());
        };
        let Some(app) = self.app.upgrade() else {
            *self.state.color_rules_cache.borrow_mut() = None;
            return Arc::new(PreparedColorRules::default());
        };
        let rules: &[GridColorRule] = app
            .read(cx)
            .grid_color_rules
            .get(&key)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if let Some(cache) = &*self.state.color_rules_cache.borrow() {
            let columns_unchanged = cache.columns.len() == columns.len()
                && cache
                    .columns
                    .iter()
                    .zip(columns)
                    .all(|(name, info)| name == &info.name);
            if columns_unchanged && cache.rules.as_slice() == rules {
                return Arc::clone(&cache.prepared);
            }
        }
        let prepared = Arc::new(PreparedColorRules::new(rules, columns));
        *self.state.color_rules_cache.borrow_mut() = Some(ColorRulesCache {
            rules: rules.to_vec(),
            columns: columns.iter().map(|info| info.name.clone()).collect(),
            prepared: Arc::clone(&prepared),
        });
        prepared
    }
}

fn make_color_input(
    theme: Theme,
    initial: String,
    placeholder: String,
    weak: WeakEntity<AppView>,
    field: ColorRuleField,
    cx: &mut Context<'_, AppView>,
) -> Entity<TextInput> {
    let options = TextInputOptions {
        placeholder: placeholder.into(),
        clearable: true,
        ..Default::default()
    };
    cx.new(move |cx| {
        TextInput::new(theme, initial, options, cx).on_change(Rc::new(move |text, _window, cx| {
            let _ = weak.update(cx, |app, cx| app.grid_color_input_changed(field, text, cx));
        }))
    })
}

impl AppView {
    /// Open the 自定义颜色 dialog for a grid, preselecting the column of the cell that was
    /// right-clicked (or the first column when there is none).
    pub(super) fn start_grid_colors_dialog(
        &mut self,
        grid_id: u64,
        column: Option<usize>,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(grid) = self
            .grids
            .iter()
            .find(|grid| grid.read(cx).state.id == grid_id)
            .cloned()
        else {
            return;
        };
        let (key, title, columns, selected_column) = {
            let grid = grid.read(cx);
            let Some(key) = color_rules_key(&grid.state) else {
                return;
            };
            let title = if grid.state.sql.is_some() || grid.state.table.is_empty() {
                t!("grid.colors.query_result").to_string()
            } else {
                grid.state.table.clone()
            };
            let columns: Vec<String> = grid
                .state
                .all_columns
                .iter()
                .map(|column| column.name.clone())
                .collect();
            let selected_column = column
                .and_then(|column| grid.state.columns.get(column))
                .map(|column| column.name.clone())
                .or_else(|| columns.first().cloned());
            (key, title, columns, selected_column)
        };
        if columns.is_empty() {
            return;
        }
        let rules = self.grid_color_rules.get(&key).cloned().unwrap_or_default();
        let selected_rule = selected_column
            .as_ref()
            .and_then(|column| rules.iter().position(|rule| &rule.column == column));
        let theme = self.theme;
        let weak = cx.weak_entity();
        let initial = |field: ColorRuleField| {
            selected_rule
                .and_then(|index| rules.get(index))
                .map(|rule| field.read(rule).to_string())
                .unwrap_or_default()
        };
        let make = |field: ColorRuleField, placeholder: String, cx: &mut Context<'_, Self>| {
            Some(make_color_input(
                theme,
                initial(field),
                placeholder,
                weak.clone(),
                field,
                cx,
            ))
        };
        let value_input = make(
            ColorRuleField::Value,
            t!("grid.colors.value").to_string(),
            cx,
        );
        let value2_input = make(
            ColorRuleField::Value2,
            t!("grid.colors.value_max").to_string(),
            cx,
        );
        let background_input = make(ColorRuleField::Background, "#RRGGBB".to_string(), cx);
        let background2_input = make(ColorRuleField::Background2, "#RRGGBB".to_string(), cx);
        let foreground_input = make(ColorRuleField::Foreground, "#RRGGBB".to_string(), cx);
        let foreground2_input = make(ColorRuleField::Foreground2, "#RRGGBB".to_string(), cx);
        let operator = selected_rule
            .and_then(|index| rules.get(index))
            .map(|rule| rule.operator)
            .unwrap_or_default();
        let combo_weak = weak.clone();
        let operator_combo = cx.new(|cx| {
            ComboBox::new(theme, color_operator_options(), operator.id(), 150.0, cx)
                .searchable(false)
                .on_select(Rc::new(move |value, _window, cx| {
                    let _ =
                        combo_weak.update(cx, |app, cx| app.grid_color_operator_changed(value, cx));
                }))
        });
        let range = selected_rule
            .and_then(|index| rules.get(index))
            .is_some_and(|rule| rule.range);
        operator_combo.update(cx, |combo, cx| combo.set_enabled(!range, cx));
        self.grid_color_dialog = Some(GridColorDialog {
            key,
            title,
            columns,
            rules,
            selected_column,
            selected_rule,
            value_input,
            value2_input,
            background_input,
            background2_input,
            foreground_input,
            foreground2_input,
            operator_combo: Some(operator_combo),
            error: None,
        });
        self.dialog_focus_done = false;
        cx.notify();
    }

    fn grid_color_input_changed(
        &mut self,
        field: ColorRuleField,
        text: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(dialog) = self.grid_color_dialog.as_mut() {
            let index = dialog.selected_rule;
            if let Some(rule) = index.and_then(|index| dialog.rules.get_mut(index)) {
                field.write(rule, text.to_string());
                dialog.error = None;
            }
        }
        cx.notify();
    }

    fn grid_color_operator_changed(&mut self, value: &str, cx: &mut Context<'_, Self>) {
        let Some(operator) = GridColorOperator::from_id(value) else {
            return;
        };
        if let Some(dialog) = self.grid_color_dialog.as_mut() {
            let index = dialog.selected_rule;
            if let Some(rule) = index.and_then(|index| dialog.rules.get_mut(index)) {
                rule.operator = operator;
                dialog.error = None;
            }
        }
        cx.notify();
    }

    fn grid_color_set_color(
        &mut self,
        field: ColorRuleField,
        value: String,
        cx: &mut Context<'_, Self>,
    ) {
        let input = {
            let Some(dialog) = self.grid_color_dialog.as_mut() else {
                return;
            };
            let index = dialog.selected_rule;
            let Some(rule) = index.and_then(|index| dialog.rules.get_mut(index)) else {
                return;
            };
            field.write(rule, value.clone());
            dialog.error = None;
            dialog.input_for(field).cloned()
        };
        if let Some(input) = input {
            input.update(cx, |input, cx| input.set_text(value, cx));
        }
        cx.notify();
    }

    fn grid_color_toggle_range(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(dialog) = self.grid_color_dialog.as_mut() {
            let index = dialog.selected_rule;
            if let Some(rule) = index.and_then(|index| dialog.rules.get_mut(index)) {
                rule.range = !rule.range;
                dialog.error = None;
            }
        }
        self.sync_grid_color_controls(cx);
        cx.notify();
    }

    fn grid_color_toggle_single_column(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(dialog) = self.grid_color_dialog.as_mut() {
            let index = dialog.selected_rule;
            if let Some(rule) = index.and_then(|index| dialog.rules.get_mut(index)) {
                rule.single_column = !rule.single_column;
                dialog.error = None;
            }
        }
        cx.notify();
    }

    fn grid_color_select_column(&mut self, column: String, cx: &mut Context<'_, Self>) {
        if let Some(dialog) = self.grid_color_dialog.as_mut() {
            if dialog.selected_column.as_deref() == Some(column.as_str()) {
                return;
            }
            dialog.selected_rule = dialog.rules.iter().position(|rule| rule.column == column);
            dialog.selected_column = Some(column);
            dialog.error = None;
        }
        self.sync_grid_color_controls(cx);
        cx.notify();
    }

    fn grid_color_select_rule(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        if let Some(dialog) = self.grid_color_dialog.as_mut() {
            let Some(rule) = dialog.rules.get(index) else {
                return;
            };
            dialog.selected_column = Some(rule.column.clone());
            dialog.selected_rule = Some(index);
            dialog.error = None;
        }
        self.sync_grid_color_controls(cx);
        cx.notify();
    }

    fn grid_color_add_rule(&mut self, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.grid_color_dialog.as_mut() else {
            return;
        };
        let Some(column) = dialog
            .selected_column
            .clone()
            .or_else(|| dialog.columns.first().cloned())
        else {
            return;
        };
        dialog.rules.push(GridColorRule {
            column: column.clone(),
            operator: GridColorOperator::Equals,
            background: NEW_RULE_BACKGROUND.to_string(),
            foreground: NEW_RULE_FOREGROUND.to_string(),
            ..Default::default()
        });
        dialog.selected_column = Some(column);
        dialog.selected_rule = Some(dialog.rules.len() - 1);
        dialog.error = None;
        self.sync_grid_color_controls(cx);
        cx.notify();
    }

    fn grid_color_remove_rule(&mut self, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.grid_color_dialog.as_mut() else {
            return;
        };
        let Some(index) = dialog.selected_rule else {
            return;
        };
        if index >= dialog.rules.len() {
            dialog.selected_rule = None;
            return;
        }
        dialog.rules.remove(index);
        let column = dialog.selected_column.clone();
        dialog.selected_rule = column
            .as_ref()
            .and_then(|column| dialog.rules.iter().position(|rule| &rule.column == column));
        dialog.error = None;
        self.sync_grid_color_controls(cx);
        cx.notify();
    }

    fn sync_grid_color_controls(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(dialog) = self.grid_color_dialog.as_ref() {
            dialog.sync_controls(cx);
        }
    }

    pub(super) fn grid_color_cancel(&mut self, cx: &mut Context<'_, Self>) {
        if self.grid_color_dialog.take().is_some() {
            self.dialog_focus_done = false;
            cx.notify();
        }
    }

    /// Validate and store the dialog's rules, refresh the grid and persist the settings.
    pub(super) fn grid_color_submit(&mut self, cx: &mut Context<'_, Self>) -> bool {
        let Some(dialog) = self.grid_color_dialog.as_ref() else {
            return false;
        };
        let key = dialog.key.clone();
        let rules = match validate_color_rules(&dialog.rules) {
            Ok(rules) => rules,
            Err(error) => {
                if let Some(dialog) = self.grid_color_dialog.as_mut() {
                    dialog.error = Some(error.message());
                }
                cx.notify();
                return false;
            }
        };
        self.grid_color_dialog = None;
        self.dialog_focus_done = false;
        let changed = if rules.is_empty() {
            self.grid_color_rules.remove(&key).is_some()
        } else if self.grid_color_rules.get(&key) != Some(&rules) {
            self.grid_color_rules.insert(key.clone(), rules);
            true
        } else {
            false
        };
        if changed {
            self.schedule_settings_save(cx);
        }
        let grids: Vec<Entity<GridView>> = self
            .grids
            .iter()
            .filter(|grid| color_rules_key(&grid.read(cx).state).as_deref() == Some(key.as_str()))
            .cloned()
            .collect();
        for grid in grids {
            grid.update(cx, |_grid, cx| cx.notify());
        }
        cx.notify();
        true
    }

    /// Open the 自定义颜色 modal (called from [`Self::sync_dialog`]); its body and footer read the
    /// live [`GridColorDialog`] working copy every frame.
    pub(super) fn open_grid_color_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let app = cx.entity();
        window.open_dialog(cx, move |dialog, _window, cx| {
            let (title, footer) = app.update(cx, |app, cx| {
                let name = app
                    .grid_color_dialog
                    .as_ref()
                    .map(|dialog| dialog.title.clone())
                    .unwrap_or_default();
                (
                    t!("grid.colors.title", name = name).to_string(),
                    app.grid_color_dialog_footer(cx).into_any_element(),
                )
            });
            let content_app = app.clone();
            let ok_app = app.downgrade();
            let cancel_app = app.downgrade();
            let on_close = app.downgrade();
            dialog
                .entrance(DIALOG_ENTRANCE)
                .title(title)
                .w(px(880.0))
                .centered()
                .content(move |content, window, cx| {
                    let body = content_app.update(cx, |app, cx| {
                        app.grid_color_dialog_body(cx).into_any_element()
                    });
                    if content_app
                        .update(cx, |app, _cx| take_dialog_focus(&mut app.dialog_focus_done))
                        && let Some(input) = content_app
                            .read(cx)
                            .grid_color_dialog
                            .as_ref()
                            .and_then(|dialog| dialog.value_input.clone())
                    {
                        input.update(cx, |input, cx| input.focus_state(window, cx));
                    }
                    content.child(body)
                })
                .footer(footer)
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(t!("grid.colors.apply").to_string())
                        .cancel_text(t!("form.cancel").to_string())
                        .show_cancel(true)
                        .on_ok(move |_, _, cx| {
                            let _ = ok_app.update(cx, |app, cx| {
                                app.grid_color_submit(cx);
                            });
                            false
                        })
                        .on_cancel(move |_, _, cx| {
                            let _ = cancel_app.update(cx, |app, cx| app.grid_color_cancel(cx));
                            true
                        }),
                )
                .on_close(move |_, _, cx| {
                    let _ = on_close.update(cx, |app, cx| app.grid_color_cancel(cx));
                })
        });
    }

    fn grid_color_dialog_footer(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_end()
            .gap_2()
            .w_full()
            .h(px(46.0))
            .child(ui::button(
                "grid-color-cancel",
                t!("form.cancel").to_string(),
                ButtonKind::Normal,
                theme,
                cx.listener(|this, _event, _window, cx| this.grid_color_cancel(cx)),
            ))
            .child(ui::button(
                "grid-color-apply",
                t!("grid.colors.apply").to_string(),
                ButtonKind::Default,
                theme,
                cx.listener(|this, _event, _window, cx| {
                    this.grid_color_submit(cx);
                }),
            ))
    }

    fn grid_color_dialog_body(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = self.theme;
        let Some(dialog) = self.grid_color_dialog.as_ref() else {
            return div().into_any_element();
        };
        let selected_column = dialog.selected_column.clone().unwrap_or_default();

        let mut columns_list = div()
            .id("grid-color-columns")
            .flex()
            .flex_col()
            .gap_1()
            .p_1()
            .w_full()
            .h(px(370.0))
            .rounded_md()
            .border_1()
            .border_color(rgb(theme.border))
            .bg(rgb(theme.input_bg))
            .overflow_y_scroll();
        for (index, column) in dialog.columns.iter().enumerate() {
            let selected = *column == selected_column;
            let first_rule = dialog.rules.iter().find(|rule| &rule.column == column);
            let swatch = first_rule.and_then(|rule| {
                parse_hex_color(&rule.background).or_else(|| parse_hex_color(&rule.foreground))
            });
            let column_name = column.clone();
            columns_list = columns_list.child(
                div()
                    .id(SharedString::from(format!("grid-color-col-{index}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .h(px(24.0))
                    .rounded(px(3.0))
                    .flex_none()
                    .cursor_pointer()
                    .when(selected, |row| {
                        row.bg(rgb(theme.tree_selected_bg))
                            .text_color(rgb(theme.tree_selected_text))
                    })
                    .when(!selected, |row| {
                        row.hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                    })
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.grid_color_select_column(column_name.clone(), cx);
                    }))
                    .child(
                        div()
                            .w(px(10.0))
                            .h(px(10.0))
                            .flex_none()
                            .rounded(px(2.0))
                            .border_1()
                            .border_color(rgb(theme.border))
                            .when_some(swatch, |dot, color| dot.bg(rgb(color)))
                            .when(swatch.is_none(), |dot| dot.bg(rgb(theme.editor_bg))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(12.0))
                            .child(column.clone()),
                    ),
            );
        }

        let rule_indices: Vec<usize> = dialog
            .rules
            .iter()
            .enumerate()
            .filter(|(_, rule)| rule.column == selected_column)
            .map(|(index, _)| index)
            .collect();
        let mut rules_list = div()
            .id("grid-color-rules")
            .flex()
            .flex_col()
            .gap_1()
            .p_1()
            .w_full()
            .h(px(136.0))
            .rounded_md()
            .border_1()
            .border_color(rgb(theme.border))
            .bg(rgb(theme.input_bg))
            .overflow_y_scroll();
        if rule_indices.is_empty() {
            rules_list = rules_list.child(
                div()
                    .p_2()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.text_muted))
                    .child(t!("grid.colors.empty_rules").to_string()),
            );
        } else {
            for index in rule_indices {
                let rule = &dialog.rules[index];
                let selected = dialog.selected_rule == Some(index);
                let background = parse_hex_color(&rule.background);
                let foreground = parse_hex_color(&rule.foreground);
                rules_list = rules_list.child(
                    div()
                        .id(SharedString::from(format!("grid-color-rule-{index}")))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .h(px(24.0))
                        .flex_none()
                        .rounded(px(3.0))
                        .cursor_pointer()
                        .when(selected, |row| {
                            row.bg(rgb(theme.tree_selected_bg))
                                .text_color(rgb(theme.tree_selected_text))
                        })
                        .when(!selected, |row| {
                            row.hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                        })
                        .on_click(cx.listener(move |this, _event, _window, cx| {
                            this.grid_color_select_rule(index, cx);
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .w(px(20.0))
                                .h(px(16.0))
                                .flex_none()
                                .rounded(px(2.0))
                                .border_1()
                                .border_color(rgb(theme.border))
                                .when_some(background, |sample, color| sample.bg(rgb(color)))
                                .when_some(foreground, |sample, color| {
                                    sample.text_color(rgb(color))
                                })
                                .text_size(px(9.0))
                                .child("Ab"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .truncate()
                                .text_size(px(12.0))
                                .child(color_rule_summary(rule)),
                        ),
                );
            }
        }

        let mut right = div()
            .flex()
            .flex_col()
            .gap_2()
            .flex_1()
            .min_w(px(0.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(color_section_label(
                        t!("grid.colors.rules").to_string(),
                        theme,
                    ))
                    .child(div().flex_1())
                    .child(ui::plain_button(
                        "grid-color-add",
                        "+".to_string(),
                        true,
                        theme,
                        cx.listener(|this, _event, _window, cx| this.grid_color_add_rule(cx)),
                    ))
                    .child(ui::plain_button(
                        "grid-color-remove",
                        "−".to_string(),
                        dialog.selected_rule.is_some(),
                        theme,
                        cx.listener(|this, _event, _window, cx| this.grid_color_remove_rule(cx)),
                    )),
            )
            .child(rules_list);

        if let Some(rule) = dialog.rule() {
            let combo = dialog
                .operator_combo
                .clone()
                .map(|combo| {
                    div()
                        .w(px(150.0))
                        .h(px(24.0))
                        .child(combo)
                        .into_any_element()
                })
                .unwrap_or_else(|| div().into_any_element());
            let value_input = dialog
                .value_input
                .clone()
                .map(|input| {
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .h(px(24.0))
                        .child(input)
                        .into_any_element()
                })
                .unwrap_or_else(|| div().into_any_element());
            let value2_input = dialog
                .value2_input
                .clone()
                .map(|input| {
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .h(px(24.0))
                        .child(input)
                        .into_any_element()
                })
                .unwrap_or_else(|| div().into_any_element());
            let value_label = if rule.range {
                t!("grid.colors.value_min").to_string()
            } else {
                t!("grid.colors.value").to_string()
            };
            let mut value_row = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .w_full()
                .child(
                    div()
                        .w(px(56.0))
                        .flex_none()
                        .text_size(px(11.5))
                        .text_color(rgb(theme.text_muted))
                        .child(t!("grid.colors.operator").to_string()),
                )
                .child(combo)
                .child(
                    div()
                        .w(px(48.0))
                        .flex_none()
                        .text_size(px(11.5))
                        .text_color(rgb(theme.text_muted))
                        .child(value_label),
                )
                .child(value_input);
            if rule.range {
                value_row = value_row.child(
                    div()
                        .w(px(48.0))
                        .flex_none()
                        .text_size(px(11.5))
                        .text_color(rgb(theme.text_muted))
                        .child(t!("grid.colors.value_max").to_string()),
                );
                value_row = value_row.child(value2_input);
            }

            let range_click = cx.entity().downgrade();
            let single_click = cx.entity().downgrade();
            let checks = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_5()
                .child(
                    div()
                        .id("grid-color-range")
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .cursor_pointer()
                        .on_click(move |_event, _window, cx| {
                            let _ =
                                range_click.update(cx, |app, cx| app.grid_color_toggle_range(cx));
                        })
                        .child(checkbox_box(rule.range, theme))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .child(t!("grid.colors.range").to_string()),
                        ),
                )
                .child(
                    div()
                        .id("grid-color-single")
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .cursor_pointer()
                        .on_click(move |_event, _window, cx| {
                            let _ = single_click
                                .update(cx, |app, cx| app.grid_color_toggle_single_column(cx));
                        })
                        .child(checkbox_box(rule.single_column, theme))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .child(t!("grid.colors.single_column").to_string()),
                        ),
                );

            let mut colors = div().flex().flex_col().gap_2().w_full();
            if rule.range {
                colors = colors
                    .child(self.grid_color_field_row(
                        t!("grid.colors.background_start").to_string(),
                        ColorRuleField::Background,
                        &rule.background,
                        dialog.background_input.clone(),
                        cx,
                    ))
                    .child(self.grid_color_field_row(
                        t!("grid.colors.background_end").to_string(),
                        ColorRuleField::Background2,
                        &rule.background2,
                        dialog.background2_input.clone(),
                        cx,
                    ))
                    .child(self.grid_color_field_row(
                        t!("grid.colors.foreground_start").to_string(),
                        ColorRuleField::Foreground,
                        &rule.foreground,
                        dialog.foreground_input.clone(),
                        cx,
                    ))
                    .child(self.grid_color_field_row(
                        t!("grid.colors.foreground_end").to_string(),
                        ColorRuleField::Foreground2,
                        &rule.foreground2,
                        dialog.foreground2_input.clone(),
                        cx,
                    ));
            } else {
                colors = colors
                    .child(self.grid_color_field_row(
                        t!("grid.colors.background").to_string(),
                        ColorRuleField::Background,
                        &rule.background,
                        dialog.background_input.clone(),
                        cx,
                    ))
                    .child(self.grid_color_field_row(
                        t!("grid.colors.foreground").to_string(),
                        ColorRuleField::Foreground,
                        &rule.foreground,
                        dialog.foreground_input.clone(),
                        cx,
                    ));
            }

            right = right.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .w_full()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(theme.border))
                    .bg(rgb(theme.editor_bg))
                    .child(color_section_label(
                        t!("grid.colors.settings").to_string(),
                        theme,
                    ))
                    .child(value_row)
                    .child(checks)
                    .child(colors)
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(rgb(theme.text_muted))
                            .child(t!("grid.colors.color_hint").to_string()),
                    ),
            );
        } else {
            right = right.child(
                div()
                    .flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(theme.border))
                    .bg(rgb(theme.editor_bg))
                    .text_size(px(12.0))
                    .text_color(rgb(theme.text_muted))
                    .child(t!("grid.colors.select_hint").to_string()),
            );
        }

        if let Some(error) = dialog.error.as_ref() {
            right = right.child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.danger))
                    .child(error.clone()),
            );
        }

        let left = div()
            .flex()
            .flex_col()
            .gap_2()
            .w(px(180.0))
            .flex_none()
            .child(color_section_label(
                t!("grid.colors.columns").to_string(),
                theme,
            ))
            .child(columns_list);

        div()
            .flex()
            .flex_row()
            .gap_3()
            .w_full()
            .child(left)
            .child(right)
            .into_any_element()
    }

    fn grid_color_field_row(
        &self,
        label: String,
        field: ColorRuleField,
        current: &str,
        input: Option<Entity<TextInput>>,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let trimmed = current.trim().to_string();
        let parsed = parse_hex_color(&trimmed);
        let preview = div()
            .w(px(20.0))
            .h(px(20.0))
            .flex_none()
            .rounded(px(3.0))
            .border_1()
            .border_color(rgb(theme.border))
            .when_some(parsed, |square, color| square.bg(rgb(color)))
            .when(parsed.is_none(), |square| square.bg(rgb(theme.input_bg)));
        let input = input
            .map(|input| {
                div()
                    .w(px(104.0))
                    .h(px(24.0))
                    .flex_none()
                    .child(input)
                    .into_any_element()
            })
            .unwrap_or_else(|| div().into_any_element());
        let mut palette = div().flex().flex_row().items_center().gap_1();
        palette = palette.child(
            div()
                .id(SharedString::from(format!(
                    "grid-color-clear-{}",
                    field.id()
                )))
                .flex()
                .items_center()
                .justify_center()
                .w(px(18.0))
                .h(px(18.0))
                .flex_none()
                .rounded(px(3.0))
                .border_1()
                .border_color(rgb(theme.border))
                .cursor_pointer()
                .text_size(px(10.0))
                .text_color(rgb(theme.text_muted))
                .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                .on_click(cx.listener(move |this, _event, _window, cx| {
                    this.grid_color_set_color(field, String::new(), cx);
                }))
                .child("×"),
        );
        for (index, hex) in COLOR_PRESETS.iter().enumerate() {
            let hex = *hex;
            let selected = trimmed.eq_ignore_ascii_case(hex);
            let color = parse_hex_color(hex).unwrap_or(0);
            palette = palette.child(
                div()
                    .id(SharedString::from(format!(
                        "grid-color-swatch-{}-{index}",
                        field.id()
                    )))
                    .w(px(16.0))
                    .h(px(16.0))
                    .flex_none()
                    .rounded(px(2.0))
                    .border_1()
                    .border_color(if selected {
                        rgb(theme.primary)
                    } else {
                        rgb(theme.border)
                    })
                    .bg(rgb(color))
                    .cursor_pointer()
                    .hover(move |style| style.border_color(rgb(theme.primary)))
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.grid_color_set_color(field, hex.to_string(), cx);
                    })),
            );
        }
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .w_full()
            .child(
                div()
                    .w(px(92.0))
                    .flex_none()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.text_muted))
                    .child(label),
            )
            .child(preview)
            .child(input)
            .child(palette)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn columns(names: &[&str]) -> Vec<ColumnInfo> {
        names
            .iter()
            .map(|name| ColumnInfo {
                name: name.to_string(),
                data_type: "text".to_string(),
                nullable: true,
                primary_key: false,
                auto_increment: false,
                generated: false,
                comment: String::new(),
                complex: None,
            })
            .collect()
    }

    fn rule(
        column: &str,
        operator: GridColorOperator,
        value: &str,
        background: &str,
    ) -> GridColorRule {
        GridColorRule {
            column: column.to_string(),
            operator,
            value: value.to_string(),
            background: background.to_string(),
            ..Default::default()
        }
    }

    fn evaluate(
        rules: &[GridColorRule],
        names: &[&str],
        values: &[&str],
        nulls: &[bool],
    ) -> RowRuleColors {
        let columns = columns(names);
        let prepared = PreparedColorRules::new(rules, &columns);
        let texts: Vec<String> = values.iter().map(|value| value.to_string()).collect();
        prepared.evaluate(&texts, nulls)
    }

    #[test]
    fn hex_colors_parse_normalize_and_interpolate() {
        assert_eq!(parse_hex_color("#ff0000"), Some(0xff0000));
        assert_eq!(parse_hex_color("00ff00"), Some(0x00ff00));
        assert_eq!(parse_hex_color("#abc"), Some(0xaabbcc));
        assert_eq!(parse_hex_color("#12345"), None);
        assert_eq!(parse_hex_color("#gggggg"), None);
        assert_eq!(
            normalize_hex_color(" #AABBCC "),
            Some("#aabbcc".to_string())
        );
        assert_eq!(interpolate_color(0x000000, 0xffffff, 0.0), 0x000000);
        assert_eq!(interpolate_color(0x000000, 0xffffff, 1.0), 0xffffff);
        assert_eq!(interpolate_color(0x000000, 0xffffff, 0.5), 0x808080);
    }

    #[test]
    fn comparison_operators_match_numbers_and_text() {
        let names = ["score", "name"];
        let values = ["75", "Alice"];
        let nulls = [false, false];
        let cases = [
            (GridColorOperator::Equals, "75", true),
            (GridColorOperator::Equals, "75.0", true),
            (GridColorOperator::NotEquals, "80", true),
            (GridColorOperator::Greater, "70", true),
            (GridColorOperator::GreaterEquals, "75", true),
            (GridColorOperator::Less, "76", true),
            (GridColorOperator::LessEquals, "75", true),
            (GridColorOperator::Greater, "80", false),
        ];
        for (operator, value, expected) in cases {
            let rules = [rule("score", operator, value, "#ff0000")];
            let colors = evaluate(&rules, &names, &values, &nulls);
            assert_eq!(
                colors.row.background == Some(0xff0000),
                expected,
                "{operator:?} {value}"
            );
        }
        let text = evaluate(
            &[rule("name", GridColorOperator::Equals, "Alice", "#00ff00")],
            &names,
            &values,
            &nulls,
        );
        assert_eq!(text.row.background, Some(0x00ff00));
        let text_neq = evaluate(
            &[rule("name", GridColorOperator::Equals, "Bob", "#00ff00")],
            &names,
            &values,
            &nulls,
        );
        assert_eq!(text_neq.row.background, None);
    }

    #[test]
    fn like_ilike_not_like_and_regex_match_whole_text() {
        let names = ["name"];
        let values = ["Alice"];
        let nulls = [false];
        let cases = [
            (GridColorOperator::Like, "Ali%", true),
            (GridColorOperator::Like, "ali%", false),
            (GridColorOperator::ILike, "ali%", true),
            (GridColorOperator::Like, "A_ice", true),
            (GridColorOperator::NotLike, "B%", true),
            (GridColorOperator::NotLike, "A%", false),
            (GridColorOperator::Regex, "A.*e", true),
            (GridColorOperator::Regex, "Ali", false),
            (GridColorOperator::Regex, "[", false),
        ];
        for (operator, value, expected) in cases {
            let rules = [rule("name", operator, value, "#00ff00")];
            let colors = evaluate(&rules, &names, &values, &nulls);
            assert_eq!(
                colors.row.background == Some(0x00ff00),
                expected,
                "{operator:?} {value}"
            );
        }
    }

    #[test]
    fn null_cells_never_match_and_single_column_only_colors_that_cell() {
        let names = ["score", "name"];
        let values = ["", "Alice"];
        let nulls = [true, false];
        let rules = [rule("score", GridColorOperator::NotEquals, "1", "#ff0000")];
        let nulls_result = evaluate(&rules, &names, &values, &nulls);
        assert_eq!(nulls_result.row.background, None);

        let mut single = rule("name", GridColorOperator::Equals, "Alice", "#ff0000");
        single.single_column = true;
        single.foreground = "#00ff00".to_string();
        let result = evaluate(&[single], &names, &["75", "Alice"], &[false, false]);
        assert_eq!(result.row.background, None);
        assert_eq!(result.cells[0].background, None);
        assert_eq!(result.cells[1].background, Some(0xff0000));
        assert_eq!(result.cells[1].foreground, Some(0x00ff00));
    }

    #[test]
    fn later_matching_rules_override_and_range_interpolates() {
        let names = ["score"];
        let values = ["50"];
        let rules = [
            rule("score", GridColorOperator::Greater, "0", "#111111"),
            rule("score", GridColorOperator::Greater, "10", "#222222"),
        ];
        let result = evaluate(&rules, &names, &values, &[false]);
        assert_eq!(result.row.background, Some(0x222222));

        let range_rule = GridColorRule {
            column: "score".to_string(),
            range: true,
            value: "0".to_string(),
            value2: "100".to_string(),
            background: "#000000".to_string(),
            background2: "#ffffff".to_string(),
            ..Default::default()
        };
        let mid = evaluate(std::slice::from_ref(&range_rule), &names, &["50"], &[false]);
        assert_eq!(mid.row.background, Some(0x808080));
        let out = evaluate(
            std::slice::from_ref(&range_rule),
            &names,
            &["150"],
            &[false],
        );
        assert_eq!(out.row.background, None);
    }

    #[test]
    fn validation_normalizes_colors_and_rejects_bad_input() {
        let mut ok = rule("name", GridColorOperator::Equals, " Alice ", "#FFF2B3");
        ok.foreground = " #123 ".to_string();
        let normalized = validate_color_rules(&[ok]).expect("valid");
        assert_eq!(normalized[0].value, "Alice");
        assert_eq!(normalized[0].background, "#fff2b3");
        assert_eq!(normalized[0].foreground, "#112233");

        let bad_color = rule("name", GridColorOperator::Equals, "x", "nope");
        assert!(matches!(
            validate_color_rules(&[bad_color]),
            Err(ColorRuleError::Hex(_))
        ));

        let bad_range = GridColorRule {
            column: "score".to_string(),
            range: true,
            value: "10".to_string(),
            value2: "5".to_string(),
            background: "#000000".to_string(),
            ..Default::default()
        };
        assert!(matches!(
            validate_color_rules(&[bad_range]),
            Err(ColorRuleError::Bounds)
        ));

        let bad_regex = rule("name", GridColorOperator::Regex, "[", "#000000");
        assert!(matches!(
            validate_color_rules(&[bad_regex]),
            Err(ColorRuleError::Pattern)
        ));
    }

    #[test]
    fn grid_color_keys_separate_tables_from_query_results() {
        assert_eq!(
            color_rules_key_for("conn", "db", "public.users", "Conn", None),
            Some("conn\u{1f}db\u{1f}public.users".to_string())
        );
        assert_eq!(
            color_rules_key_for("", "", "", "Conn", Some("SELECT 1")),
            Some("query\u{1f}Conn\u{1f}SELECT 1".to_string())
        );
        assert_eq!(color_rules_key_for("", "", "", "Conn", None), None);
    }
}
