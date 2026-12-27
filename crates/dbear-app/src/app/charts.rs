//! Lightweight chart rendering shared by the resource 看板, query result charts and the instance
//! monitor dashboard: a small [`ChartData`] model derived from result grids plus bar / line / pie
//! painters drawn with GPUI's canvas and path primitives (no charting dependency).

use gpui::{PathBuilder, fill, point};

use super::*;

/// Maximum categories/points kept for one chart. Result grids can hold thousands of rows; a chart
/// only needs a readable sample, and keeping this small bounds the per-frame paint work.
const MAX_CHART_POINTS: usize = 300;

/// Plot padding inside the canvas, in pixels. The y-axis labels live in a separate column whose
/// vertical offsets use the same top/bottom padding so ticks line up with grid lines.
const PLOT_PAD_TOP: f32 = 8.0;
const PLOT_PAD_BOTTOM: f32 = 8.0;
const PLOT_PAD_LEFT: f32 = 4.0;
const PLOT_PAD_RIGHT: f32 = 8.0;

/// DBeaver-style categorical chart palette (Tableau 10). Mid-tone colours stay readable on both
/// the light and dark themes.
pub(super) const CHART_PALETTE: [u32; 10] = [
    0x4e79a7, 0xf28e2b, 0x59a14f, 0xe15759, 0x76b7b2, 0xedc948, 0xb07aa1, 0xff9da7, 0x9c755f,
    0xbab0ac,
];

pub(super) fn chart_color(index: usize) -> u32 {
    CHART_PALETTE[index % CHART_PALETTE.len()]
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum ChartKind {
    Bar,
    Line,
    Pie,
}

impl ChartKind {
    pub(super) fn from_setting(value: &str) -> Self {
        match value {
            "line" => ChartKind::Line,
            "pie" => ChartKind::Pie,
            _ => ChartKind::Bar,
        }
    }

    pub(super) fn setting_value(self) -> &'static str {
        match self {
            ChartKind::Bar => "bar",
            ChartKind::Line => "line",
            ChartKind::Pie => "pie",
        }
    }

    pub(super) fn label_key(self) -> &'static str {
        match self {
            ChartKind::Bar => "resources.chart_bar",
            ChartKind::Line => "resources.chart_line",
            ChartKind::Pie => "resources.chart_pie",
        }
    }
}

/// How a numeric value is formatted in headers, legends and axis ticks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum ChartNumberFormat {
    Integer,
    Decimal,
    Bytes,
    BytesPerSecond,
    Percent,
}

impl ChartNumberFormat {
    /// Full value text for titles and legends.
    pub(super) fn format(self, value: f64) -> String {
        if !value.is_finite() {
            return "—".to_string();
        }
        match self {
            ChartNumberFormat::Integer => group_integer(value.round() as i64),
            ChartNumberFormat::Decimal => format_decimal(value, 2),
            ChartNumberFormat::Bytes => format_bytes(value, 1),
            ChartNumberFormat::BytesPerSecond => format!("{}/s", format_bytes(value, 1)),
            ChartNumberFormat::Percent => format!("{:.1}%", value),
        }
    }

    /// Shorter value text for axis ticks (no unit suffix spam).
    pub(super) fn tick(self, value: f64) -> String {
        if !value.is_finite() {
            return String::new();
        }
        match self {
            ChartNumberFormat::Integer => group_integer(value.round() as i64),
            ChartNumberFormat::Decimal => format_compact(value),
            ChartNumberFormat::Bytes | ChartNumberFormat::BytesPerSecond => format_bytes(value, 1),
            ChartNumberFormat::Percent => format!("{:.0}%", value),
        }
    }
}

fn group_integer(value: i64) -> String {
    let digits = value.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
    if value < 0 {
        out.push('-');
    }
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn format_decimal(value: f64, decimals: usize) -> String {
    let abs = value.abs();
    if abs >= 1_000_000_000.0 {
        return format!("{:.1}B", value / 1_000_000_000.0);
    }
    if abs >= 1_000_000.0 {
        return format!("{:.1}M", value / 1_000_000.0);
    }
    if abs >= 10_000.0 {
        return group_integer(value.round() as i64);
    }
    let text = format!("{value:.decimals$}");
    let trimmed = text.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() || trimmed == "-" {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

fn format_compact(value: f64) -> String {
    let abs = value.abs();
    if abs >= 1_000_000_000.0 {
        format!("{:.1}B", value / 1_000_000_000.0)
    } else if abs >= 1_000_000.0 {
        format!("{:.1}M", value / 1_000_000.0)
    } else if abs >= 1_000.0 {
        format!("{:.1}K", value / 1_000.0)
    } else if abs >= 10.0 {
        format!("{:.0}", value)
    } else {
        format_decimal(value, 2)
    }
}

fn format_bytes(value: f64, decimals: usize) -> String {
    let units = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut scaled = value;
    let mut unit = 0usize;
    while scaled.abs() >= 1024.0 && unit + 1 < units.len() {
        scaled /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{scaled:.0} {}", units[unit])
    } else {
        format!("{scaled:.decimals$} {}", units[unit])
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ChartSeries {
    pub(super) name: String,
    pub(super) values: Vec<Option<f64>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct ChartData {
    pub(super) categories: Vec<String>,
    pub(super) series: Vec<ChartSeries>,
}

/// Converts a raw cell into a chart number: numeric cells directly, numeric-looking strings
/// (drivers often return DECIMAL/NUMBER/status counters as text) by parsing, NULL and booleans
/// excluded.
pub(super) fn cell_number(cell: &CellValue) -> Option<f64> {
    match cell {
        CellValue::Int(value) => Some(*value as f64),
        CellValue::Uint(value) => Some(*value as f64),
        CellValue::Float(value) => value.is_finite().then_some(*value),
        CellValue::Text(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return None;
            }
            trimmed
                .parse::<f64>()
                .ok()
                .filter(|value| value.is_finite())
        }
        CellValue::Null | CellValue::Bool(_) | CellValue::Bytes(_) => None,
    }
}

/// Read one cell of a row using an optional display-column -> cell-index map.
fn mapped_cell<'a>(
    row: &'a Vec<CellValue>,
    column_map: Option<&[usize]>,
    index: usize,
) -> Option<&'a CellValue> {
    let source = column_map
        .and_then(|map| map.get(index).copied())
        .unwrap_or(index);
    row.get(source)
}

fn cell_category(cell: &CellValue) -> String {
    match cell {
        CellValue::Null => "NULL".to_string(),
        CellValue::Float(value) => format_decimal(*value, 4),
        CellValue::Bytes(bytes) => format!("<{} bytes>", bytes.len()),
        other => other.as_display(),
    }
}

impl ChartData {
    /// Build chart data from result columns and rows in column order. `x_column` selects the
    /// category column; `None` picks automatically (the first column, or the row ordinal when the
    /// result is a single numeric column or every column is numeric).
    pub(super) fn from_rows(
        columns: &[String],
        rows: &[Vec<CellValue>],
        x_column: Option<usize>,
    ) -> Self {
        Self::from_rows_mapped(columns, rows, None, x_column)
    }

    /// Like [`Self::from_rows`], but `column_map` maps each display column to its cell index in
    /// `rows` (the grid's rearranged/hidden field layout), so no rows need to be cloned.
    pub(super) fn from_rows_mapped(
        columns: &[String],
        rows: &[Vec<CellValue>],
        column_map: Option<&[usize]>,
        x_column: Option<usize>,
    ) -> Self {
        if columns.is_empty() || rows.is_empty() {
            return Self::default();
        }
        let rows: Vec<&Vec<CellValue>> = rows.iter().take(MAX_CHART_POINTS).collect();
        if columns.len() == 1 {
            let values: Vec<Option<f64>> = rows
                .iter()
                .map(|row| mapped_cell(row, column_map, 0).and_then(cell_number))
                .collect();
            if values.iter().all(Option::is_none) {
                return Self::default();
            }
            return Self {
                categories: (1..=rows.len()).map(|index| index.to_string()).collect(),
                series: vec![ChartSeries {
                    name: columns[0].clone(),
                    values,
                }],
            };
        }

        let column_values = |index: usize| -> Vec<Option<f64>> {
            rows.iter()
                .map(|row| mapped_cell(row, column_map, index).and_then(cell_number))
                .collect()
        };
        let all_numeric = (0..columns.len())
            .all(|index| column_values(index).iter().any(|value| value.is_some()));
        let explicit = x_column.filter(|&index| index < columns.len());
        if explicit.is_none() && all_numeric {
            // A pivot-like result (`SELECT active, idle FROM ...`): each column is a series over
            // the row ordinals instead of losing a column to the category axis.
            let categories = (1..=rows.len()).map(|index| index.to_string()).collect();
            let series = columns
                .iter()
                .enumerate()
                .map(|(index, name)| ChartSeries {
                    name: name.clone(),
                    values: column_values(index),
                })
                .filter(|series| series.values.iter().any(Option::is_some))
                .collect::<Vec<_>>();
            if !series.is_empty() {
                return Self { categories, series };
            }
        }

        let x_index = explicit.unwrap_or(0);
        let categories: Vec<String> = rows
            .iter()
            .map(|row| {
                mapped_cell(row, column_map, x_index)
                    .map(cell_category)
                    .unwrap_or_default()
            })
            .collect();
        let series: Vec<ChartSeries> = (0..columns.len())
            .filter(|&index| index != x_index)
            .filter_map(|index| {
                let values = column_values(index);
                values.iter().any(Option::is_some).then(|| ChartSeries {
                    name: columns[index].clone(),
                    values,
                })
            })
            .collect();
        if series.is_empty() {
            // The chosen category column may itself be the only numeric column (`SELECT amount`):
            // fall back to the row ordinal so the numbers are still charted.
            let fallback = column_values(x_index);
            if fallback.iter().any(Option::is_some) {
                return Self {
                    categories: (1..=rows.len()).map(|index| index.to_string()).collect(),
                    series: vec![ChartSeries {
                        name: columns[x_index].clone(),
                        values: fallback,
                    }],
                };
            }
            return Self::default();
        }
        Self { categories, series }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.categories.is_empty()
            || self.series.is_empty()
            || self
                .series
                .iter()
                .all(|series| series.values.iter().all(Option::is_none))
    }

    /// The finite data range across every series, including zero when all values share a sign (a
    /// bar/line chart reads against a zero baseline).
    fn value_range(&self) -> Option<(f64, f64)> {
        let mut min = f64::INFINITY;
        let mut max = f64::NEG_INFINITY;
        for series in &self.series {
            for value in series.values.iter().flatten().copied() {
                if value.is_finite() {
                    min = min.min(value);
                    max = max.max(value);
                }
            }
        }
        if !min.is_finite() || !max.is_finite() {
            return None;
        }
        if min >= 0.0 {
            min = 0.0;
        }
        if max <= 0.0 {
            max = 0.0;
        }
        if (max - min).abs() < f64::EPSILON {
            if max == 0.0 {
                max = 1.0;
            } else {
                let pad = max.abs() * 0.1;
                min -= pad;
                max += pad;
            }
        }
        Some((min, max))
    }
}

/// Nice axis ticks covering `min..=max` (roughly `target` intervals).
fn nice_ticks(min: f64, max: f64, target: usize) -> Vec<f64> {
    let min = if min.is_finite() { min } else { 0.0 };
    let max = if max.is_finite() { max } else { 1.0 };
    if (max - min).abs() < f64::EPSILON {
        return vec![min, min + 1.0];
    }
    let raw = (max - min) / target.max(1) as f64;
    let magnitude = 10f64.powf(raw.log10().floor());
    let normalized = raw / magnitude;
    let step = if normalized <= 1.0 {
        1.0
    } else if normalized <= 2.0 {
        2.0
    } else if normalized <= 2.5 {
        2.5
    } else if normalized <= 5.0 {
        5.0
    } else {
        10.0
    } * magnitude;
    let start = (min / step).floor() * step;
    let end = (max / step).ceil() * step;
    let mut ticks = Vec::new();
    let mut index = 0i32;
    loop {
        let value = start + index as f64 * step;
        if value > end + step * 1e-6 {
            break;
        }
        ticks.push(if value.abs() < step * 1e-9 {
            0.0
        } else {
            value
        });
        index += 1;
        if ticks.len() > 32 {
            break;
        }
    }
    if ticks.len() < 2 {
        ticks.push(end);
    }
    ticks
}

fn truncate_label(label: &str, max_chars: usize) -> String {
    let mut chars = label.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}…")
    } else {
        collected
    }
}

fn sampled_labels(labels: &[String], max_labels: usize) -> Vec<String> {
    if labels.is_empty() {
        return Vec::new();
    }
    if labels.len() <= max_labels {
        return labels
            .iter()
            .map(|label| truncate_label(label, 12))
            .collect();
    }
    let mut sampled = Vec::with_capacity(max_labels);
    for slot in 0..max_labels {
        let index = slot * (labels.len() - 1) / (max_labels - 1).max(1);
        sampled.push(truncate_label(&labels[index], 12));
    }
    sampled
}

fn swatch(color: u32) -> Div {
    div()
        .w(px(8.0))
        .h(px(8.0))
        .flex_none()
        .rounded(px(2.0))
        .bg(rgb(color))
}

/// Render `data` as a chart. `height` is the plot canvas height in pixels; legends add their own
/// row underneath (or sit beside a pie). An empty dataset renders a centred hint instead.
pub(super) fn render_chart(
    id: impl Into<SharedString>,
    data: &ChartData,
    kind: ChartKind,
    format: ChartNumberFormat,
    height: f32,
    theme: Theme,
) -> AnyElement {
    let id = id.into();
    if data.is_empty() {
        return div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .w_full()
            .h(px(height))
            .text_size(px(12.0))
            .text_color(rgb(theme.text_muted))
            .child(SharedString::from(t!("chart.no_data").to_string()))
            .into_any_element();
    }
    if kind == ChartKind::Pie {
        return render_pie(id, data, format, height, theme);
    }

    let Some((data_min, data_max)) = data.value_range() else {
        return div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .w_full()
            .h(px(height))
            .text_size(px(12.0))
            .text_color(rgb(theme.text_muted))
            .child(SharedString::from(t!("chart.no_data").to_string()))
            .into_any_element();
    };
    let ticks = nice_ticks(data_min, data_max, 4);
    let axis_min = *ticks.first().unwrap_or(&0.0);
    let axis_max = *ticks.last().unwrap_or(&1.0);
    let axis_span = if (axis_max - axis_min).abs() < f64::EPSILON {
        1.0
    } else {
        axis_max - axis_min
    };
    let plot_height = (height - PLOT_PAD_TOP - PLOT_PAD_BOTTOM).max(1.0);
    let y_labels = ticks.iter().map(|tick| {
        let fraction = ((axis_max - tick) / axis_span).clamp(0.0, 1.0) as f32;
        let top =
            (PLOT_PAD_TOP + fraction * plot_height - 6.0).clamp(0.0, (height - 12.0).max(0.0));
        div()
            .absolute()
            .right(px(6.0))
            .top(px(top))
            .text_size(px(10.0))
            .text_color(rgb(theme.text_muted))
            .child(SharedString::from(format.tick(*tick)))
    });
    let y_column = div()
        .relative()
        .w(px(56.0))
        .h(px(height))
        .flex_none()
        .children(y_labels);

    let plot_data = data.clone();
    let plot = canvas(
        |_bounds, _window, _cx| {},
        move |bounds, _hitbox, window, _cx| {
            paint_plot(
                bounds, &plot_data, kind, &ticks, axis_min, axis_max, theme, window,
            );
        },
    )
    .flex_1()
    .h(px(height))
    .min_w(px(0.0));

    let x_labels = sampled_labels(&data.categories, 5);
    let x_row = div()
        .flex()
        .flex_row()
        .justify_between()
        .w_full()
        .pl(px(56.0))
        .pr(px(PLOT_PAD_RIGHT))
        .pt_0p5()
        .text_size(px(10.0))
        .text_color(rgb(theme.text_muted))
        .children(x_labels.into_iter().map(|label| {
            div()
                .flex_none()
                .max_w(px(96.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .child(SharedString::from(label))
        }));

    let legend = (data.series.len() > 1).then(|| {
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_x_3()
            .gap_y_1()
            .pt_1()
            .children(data.series.iter().enumerate().map(|(index, series)| {
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(swatch(chart_color(index)))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(rgb(theme.text_muted))
                            .child(SharedString::from(truncate_label(&series.name, 22))),
                    )
            }))
    });

    div()
        .id(id)
        .flex()
        .flex_col()
        .w_full()
        .child(div().flex().flex_row().w_full().child(y_column).child(plot))
        .child(x_row)
        .children(legend)
        .into_any_element()
}

fn render_pie(
    id: SharedString,
    data: &ChartData,
    format: ChartNumberFormat,
    height: f32,
    theme: Theme,
) -> AnyElement {
    let Some(series) = data.series.first() else {
        return div().id(id).into_any_element();
    };
    let values: Vec<f64> = (0..data.categories.len())
        .map(|index| {
            series
                .values
                .get(index)
                .copied()
                .flatten()
                .filter(|value| *value > 0.0)
                .unwrap_or(0.0)
        })
        .collect();
    let total: f64 = values.iter().sum();
    if total <= 0.0 {
        return div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .w_full()
            .h(px(height))
            .text_size(px(12.0))
            .text_color(rgb(theme.text_muted))
            .child(SharedString::from(t!("chart.no_data").to_string()))
            .into_any_element();
    }
    let plot_values = values.clone();
    let plot = canvas(
        |_bounds, _window, _cx| {},
        move |bounds, _hitbox, window, _cx| paint_pie(bounds, &plot_values, total, window),
    )
    .w(px(height))
    .h(px(height))
    .flex_none();

    let legend = div()
        .flex()
        .flex_col()
        .gap_1()
        .flex_1()
        .min_w(px(0.0))
        .children(
            data.categories
                .iter()
                .zip(values.iter())
                .enumerate()
                .filter(|(_, (_, value))| **value > 0.0)
                .map(|(index, (label, value))| {
                    let percent = value / total * 100.0;
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .child(swatch(chart_color(index)))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(px(11.0))
                                .text_color(rgb(theme.text))
                                .child(SharedString::from(truncate_label(label, 18))),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(10.5))
                                .text_color(rgb(theme.text_muted))
                                .child(SharedString::from(format!(
                                    "{} · {:.0}%",
                                    format.format(*value),
                                    percent
                                ))),
                        )
                }),
        );

    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .gap_3()
        .w_full()
        .child(plot)
        .child(legend)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn paint_plot(
    bounds: Bounds<Pixels>,
    data: &ChartData,
    kind: ChartKind,
    ticks: &[f64],
    axis_min: f64,
    axis_max: f64,
    theme: Theme,
    window: &mut Window,
) {
    let origin_x = f32::from(bounds.origin.x) + PLOT_PAD_LEFT;
    let origin_y = f32::from(bounds.origin.y) + PLOT_PAD_TOP;
    let width = f32::from(bounds.size.width) - PLOT_PAD_LEFT - PLOT_PAD_RIGHT;
    let height = f32::from(bounds.size.height) - PLOT_PAD_TOP - PLOT_PAD_BOTTOM;
    if width <= 1.0 || height <= 1.0 {
        return;
    }
    let span = if (axis_max - axis_min).abs() < f64::EPSILON {
        1.0
    } else {
        axis_max - axis_min
    };
    let value_y = |value: f64| -> f32 {
        let fraction = ((axis_max - value) / span).clamp(-0.2, 1.2) as f32;
        origin_y + fraction * height
    };
    let rect = |x: f32, y: f32, w: f32, h: f32| {
        Bounds::new(
            point(bounds.origin.x + px(x), bounds.origin.y + px(y)),
            size(px(w.max(0.0)), px(h.max(0.0))),
        )
    };

    // Horizontal grid lines on every tick.
    for tick in ticks {
        let y = origin_y + ((axis_max - tick) / span).clamp(0.0, 1.0) as f32 * height;
        window.paint_quad(fill(rect(origin_x, y, width, 1.0), rgb(theme.grid_line)));
    }

    match kind {
        ChartKind::Bar => {
            let category_count = data.categories.len().max(1);
            let group_width = width / category_count as f32;
            let series_count = data.series.len().max(1) as f32;
            let bar_width = (group_width * 0.72 / series_count).max(1.0);
            let zero_y = value_y(0.0);
            for category in 0..data.categories.len() {
                let group_x = origin_x
                    + category as f32 * group_width
                    + (group_width - bar_width * series_count) / 2.0;
                for (series_index, series) in data.series.iter().enumerate() {
                    let Some(value) = series
                        .values
                        .get(category)
                        .copied()
                        .flatten()
                        .filter(|value| value.is_finite())
                    else {
                        continue;
                    };
                    let value_top = value_y(value);
                    let top = value_top.min(zero_y);
                    let bar_height = (value_top - zero_y).abs().max(1.0);
                    window.paint_quad(fill(
                        rect(
                            group_x + series_index as f32 * bar_width,
                            top,
                            (bar_width - 0.5).max(1.0),
                            bar_height,
                        ),
                        rgb(chart_color(series_index)),
                    ));
                }
            }
        }
        ChartKind::Line => {
            let point_count = data.categories.len();
            for (series_index, series) in data.series.iter().enumerate() {
                let color = chart_color(series_index);
                let mut builder = PathBuilder::stroke(px(1.8));
                let mut started = false;
                let mut plotted = Vec::new();
                for (index, value) in series.values.iter().take(point_count).enumerate() {
                    let x = if point_count <= 1 {
                        origin_x + width / 2.0
                    } else {
                        origin_x + index as f32 / (point_count - 1) as f32 * width
                    };
                    match value.filter(|value| value.is_finite()) {
                        Some(value) => {
                            let y = value_y(value);
                            if started {
                                builder.line_to(point(px(x), px(y)));
                            } else {
                                builder.move_to(point(px(x), px(y)));
                                started = true;
                            }
                            plotted.push((x, y));
                        }
                        None => started = false,
                    }
                }
                if let Ok(path) = builder.build() {
                    window.paint_path(path, rgb(color));
                }
                if plotted.len() <= 40 {
                    for (x, y) in plotted {
                        window.paint_quad(fill(rect(x - 1.5, y - 1.5, 3.0, 3.0), rgb(color)));
                    }
                } else if let Some(&(x, y)) = plotted.last() {
                    window.paint_quad(fill(rect(x - 2.0, y - 2.0, 4.0, 4.0), rgb(color)));
                }
            }
        }
        ChartKind::Pie => {}
    }
}

fn paint_pie(bounds: Bounds<Pixels>, values: &[f64], total: f64, window: &mut Window) {
    let width = f32::from(bounds.size.width);
    let height = f32::from(bounds.size.height);
    let center_x = f32::from(bounds.origin.x) + width / 2.0;
    let center_y = f32::from(bounds.origin.y) + height / 2.0;
    let radius = (width.min(height) / 2.0 - 4.0).max(4.0);
    let mut angle = -std::f32::consts::FRAC_PI_2;
    for (index, value) in values.iter().enumerate() {
        if *value <= 0.0 {
            continue;
        }
        let sweep = (*value / total) as f32 * std::f32::consts::TAU;
        let segments = ((sweep / 0.12).ceil() as usize).clamp(2, 96);
        let mut builder = PathBuilder::fill();
        builder.move_to(point(px(center_x), px(center_y)));
        for step in 0..=segments {
            let current = angle + sweep * step as f32 / segments as f32;
            builder.line_to(point(
                px(center_x + radius * current.cos()),
                px(center_y + radius * current.sin()),
            ));
        }
        builder.close();
        if let Ok(path) = builder.build() {
            window.paint_path(path, rgb(chart_color(index)));
        }
        angle += sweep;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> CellValue {
        CellValue::Text(value.to_string())
    }

    #[test]
    fn builds_categories_and_numeric_series_from_rows() {
        let columns = vec!["name".to_string(), "sales".to_string(), "cost".to_string()];
        let rows = vec![
            vec![text("A"), CellValue::Int(10), CellValue::Float(2.5)],
            vec![text("B"), CellValue::Int(20), CellValue::Null],
            vec![text("C"), CellValue::Text("30".into()), CellValue::Int(5)],
        ];
        let data = ChartData::from_rows(&columns, &rows, None);
        assert_eq!(data.categories, vec!["A", "B", "C"]);
        assert_eq!(data.series.len(), 2);
        assert_eq!(data.series[0].name, "sales");
        assert_eq!(
            data.series[0].values,
            vec![Some(10.0), Some(20.0), Some(30.0)]
        );
        assert_eq!(data.series[1].name, "cost");
        assert_eq!(data.series[1].values, vec![Some(2.5), None, Some(5.0)]);
    }

    #[test]
    fn single_column_result_uses_row_ordinals() {
        let data = ChartData::from_rows(&["total".to_string()], &[vec![CellValue::Int(7)]], None);
        assert_eq!(data.categories, vec!["1"]);
        assert_eq!(data.series[0].values, vec![Some(7.0)]);
    }

    #[test]
    fn all_numeric_columns_become_series() {
        let columns = vec!["active".to_string(), "idle".to_string()];
        let rows = vec![
            vec![CellValue::Int(1), CellValue::Int(4)],
            vec![CellValue::Int(2), CellValue::Int(5)],
        ];
        let data = ChartData::from_rows(&columns, &rows, None);
        assert_eq!(data.categories, vec!["1", "2"]);
        assert_eq!(data.series.len(), 2);
        assert_eq!(data.series[0].values, vec![Some(1.0), Some(2.0)]);
        assert_eq!(data.series[1].values, vec![Some(4.0), Some(5.0)]);
    }

    #[test]
    fn explicit_x_column_selects_categories() {
        let columns = vec!["id".to_string(), "label".to_string(), "value".to_string()];
        let rows = vec![
            vec![CellValue::Int(1), text("one"), CellValue::Int(10)],
            vec![CellValue::Int(2), text("two"), CellValue::Int(20)],
        ];
        let data = ChartData::from_rows(&columns, &rows, Some(1));
        assert_eq!(data.categories, vec!["one", "two"]);
        assert_eq!(data.series.len(), 2);
        assert_eq!(data.series[0].name, "id");
        assert_eq!(data.series[1].name, "value");
    }

    #[test]
    fn no_numeric_data_is_empty() {
        let columns = vec!["a".to_string(), "b".to_string()];
        let rows = vec![vec![text("x"), text("y")]];
        assert!(ChartData::from_rows(&columns, &rows, None).is_empty());
        assert!(ChartData::from_rows(&[], &rows, None).is_empty());
        assert!(ChartData::from_rows(&columns, &[], None).is_empty());
    }

    #[test]
    fn ticks_cover_the_range_with_nice_steps() {
        let ticks = nice_ticks(0.0, 9.0, 4);
        assert!(ticks.first().copied().unwrap_or(-1.0) <= 0.0);
        assert!(ticks.last().copied().unwrap_or(100.0) >= 9.0);
        assert!(ticks.len() >= 3 && ticks.len() <= 10);
        let flat = nice_ticks(0.0, 0.0, 4);
        assert_eq!(flat.first().copied(), Some(0.0));
        assert!(flat.last().copied().unwrap_or(0.0) >= 1.0);
    }

    #[test]
    fn formats_numbers_bytes_and_percent() {
        assert_eq!(ChartNumberFormat::Integer.format(1234567.0), "1,234,567");
        assert_eq!(ChartNumberFormat::Decimal.format(12.5), "12.5");
        assert_eq!(ChartNumberFormat::Decimal.format(0.0), "0");
        assert_eq!(ChartNumberFormat::Bytes.format(1536.0), "1.5 KB");
        assert_eq!(ChartNumberFormat::BytesPerSecond.format(2048.0), "2.0 KB/s");
        assert_eq!(ChartNumberFormat::Percent.format(97.25), "97.2%");
        assert_eq!(ChartNumberFormat::Decimal.tick(1500.0), "1.5K");
    }

    #[test]
    fn value_range_includes_zero_for_non_negative_data() {
        let data = ChartData {
            categories: vec!["a".into(), "b".into()],
            series: vec![ChartSeries {
                name: "s".into(),
                values: vec![Some(5.0), Some(10.0)],
            }],
        };
        assert_eq!(data.value_range(), Some((0.0, 10.0)));
    }

    /// Headless draw of all three chart painters (bar / line / pie) exercises the canvas paths,
    /// tick/label layout and legend rendering for real.
    #[gpui_kit::test]
    fn charts_paint_for_every_kind(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        struct Harness {
            data: ChartData,
        }
        impl Render for Harness {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(render_chart(
                        "chart-bar",
                        &self.data,
                        ChartKind::Bar,
                        ChartNumberFormat::Decimal,
                        170.0,
                        Theme::dark(),
                    ))
                    .child(render_chart(
                        "chart-line",
                        &self.data,
                        ChartKind::Line,
                        ChartNumberFormat::BytesPerSecond,
                        170.0,
                        Theme::light(),
                    ))
                    .child(render_chart(
                        "chart-pie",
                        &self.data,
                        ChartKind::Pie,
                        ChartNumberFormat::Integer,
                        150.0,
                        Theme::dark(),
                    ))
            }
        }
        let data = ChartData {
            categories: vec!["A".into(), "B".into(), "C".into(), "D".into()],
            series: vec![
                ChartSeries {
                    name: "first".into(),
                    values: vec![Some(12.0), Some(7.0), None, Some(18.0)],
                },
                ChartSeries {
                    name: "second".into(),
                    values: vec![Some(4.0), Some(9.0), Some(6.0), Some(2.0)],
                },
            ],
        };
        let view = cx.update(|cx| cx.new(|_| Harness { data }));
        let (handle, _view) =
            crate::app::open_test_window(cx, gpui::size(px(700.0), px(700.0)), view);
        cx.update_window(handle, |_, window, cx| {
            let _ = window.draw(cx);
        })
        .expect("chart painters draw");
    }
}
