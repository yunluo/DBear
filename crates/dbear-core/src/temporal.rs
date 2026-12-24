//! Shared parsing and formatting of date/time filter and edit values.
//!
//! The grid shows temporal values as `YYYY-MM-DD HH:MM:SS[.f…]`, while a user may type other
//! common spellings (`YYYY/MM/DD`, `YYYY.MM.DD`, a single-digit month/day, ISO `T…Z`, `+08:00`, a
//! 12-hour suffix). Parsing them once here keeps the Oracle driver's bind normalisation and the
//! filter SQL the app displays (Show SQL, the filter bar, 自定义过滤) in agreement: a value that
//! binds through `TO_DATE(:1, …)` must render as an NLS-independent `TO_DATE('…', …)` literal too,
//! so re-applying the mirrored SQL never makes Oracle parse the text with the session's
//! `NLS_DATE_FORMAT` (ORA-01843 "not a valid month").

use chrono::NaiveDate;

/// A parsed civil date and optional time of day, with an optional time-zone offset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemporalValue {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    /// Fractional seconds padded on the right to nine digits.
    pub nanos: u32,
    /// A normalized `±HH:MM` offset when the input carried one.
    pub offset: Option<String>,
}

impl TemporalValue {
    /// `YYYY-MM-DD`.
    pub fn date_text(&self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    /// `HH:MM:SS`.
    pub fn time_text(&self) -> String {
        format!("{:02}:{:02}:{:02}", self.hour, self.minute, self.second)
    }

    /// `YYYY-MM-DD HH:MM:SS`, the shape Oracle `DATE` binds expect.
    pub fn second_text(&self) -> String {
        format!("{} {}", self.date_text(), self.time_text())
    }

    /// `YYYY-MM-DD HH:MM:SS.fffffffff`, the shape Oracle `TIMESTAMP` binds expect.
    pub fn fraction9_text(&self) -> String {
        format!(
            "{} {}.{:09}",
            self.date_text(),
            self.time_text(),
            self.nanos
        )
    }

    /// The captured offset, defaulting to UTC (`+00:00`) for time-zone columns.
    pub fn offset_or_utc(&self) -> &str {
        self.offset.as_deref().unwrap_or("+00:00")
    }
}

/// Parse a user-typed date or date-time string. Returns `None` when the text is not a calendar
/// date/time, including an impossible date such as `2025-13-01` or `2025-02-30`.
///
/// Accepted shapes: `YYYY-MM-DD`, `YYYY/MM/DD`, `YYYY.MM.DD` (month/day may be one or two digits),
/// optionally followed by a space or `T` and `HH:MM[:SS[.fraction]]`, optionally with an `AM`/`PM`
/// suffix, and optionally with a trailing `Z` or `±HH:MM` / `±HHMM` offset.
pub fn parse_temporal(text: &str) -> Option<TemporalValue> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let (body, offset) = split_offset(text)?;
    let (date_text, time_text) = match body.find([' ', 'T', 't']) {
        Some(index) => (&body[..index], body[index + 1..].trim()),
        None => (body, ""),
    };
    let (year, month, day) = parse_date(date_text)?;
    // Calendar validation: rejects month 0/13, day 0/32 and days outside the month/leap year.
    NaiveDate::from_ymd_opt(year, u32::from(month), u32::from(day))?;
    let (hour, minute, second, nanos) = parse_time(time_text)?;
    Some(TemporalValue {
        year,
        month,
        day,
        hour,
        minute,
        second,
        nanos,
        offset,
    })
}

/// Split a trailing zone designator (`Z`, `±HH:MM` or `±HHMM` after a time) from `text`, returning
/// the remaining body and the normalized `±HH:MM` offset. A malformed offset rejects the value.
fn split_offset(text: &str) -> Option<(&str, Option<String>)> {
    if let Some(body) = text.strip_suffix(['Z', 'z']) {
        return Some((body.trim_end(), Some("+00:00".to_string())));
    }
    let bytes = text.as_bytes();
    if bytes.len() > 16 {
        let start = bytes.len() - 6;
        if matches!(bytes[start], b'+' | b'-')
            && bytes[start + 1].is_ascii_digit()
            && bytes[start + 2].is_ascii_digit()
            && bytes[start + 3] == b':'
            && bytes[start + 4].is_ascii_digit()
            && bytes[start + 5].is_ascii_digit()
        {
            let hours: u32 = text[start + 1..start + 3].parse().ok()?;
            let minutes: u32 = text[start + 4..start + 6].parse().ok()?;
            if hours > 23 || minutes > 59 {
                return None;
            }
            return Some((text[..start].trim_end(), Some(text[start..].to_string())));
        }
        if bytes.len() > 17 {
            let start = bytes.len() - 5;
            if matches!(bytes[start], b'+' | b'-')
                && bytes[start + 1..].iter().all(u8::is_ascii_digit)
            {
                let hours: u32 = text[start + 1..start + 3].parse().ok()?;
                let minutes: u32 = text[start + 3..].parse().ok()?;
                if hours > 23 || minutes > 59 {
                    return None;
                }
                let offset = format!("{}:{}", &text[start..start + 3], &text[start + 3..]);
                return Some((text[..start].trim_end(), Some(offset)));
            }
        }
    }
    Some((text, None))
}

/// Parse a `YYYY-MM-DD`, `YYYY/MM/DD` or `YYYY.MM.DD` date.
fn parse_date(text: &str) -> Option<(i32, u8, u8)> {
    let parts: Vec<&str> = text.split(['-', '/', '.']).collect();
    if parts.len() != 3 || parts[0].len() != 4 {
        return None;
    }
    if !parts[0].bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let year: i32 = parts[0].parse().ok()?;
    let month = parse_small_number(parts[1])?;
    let day = parse_small_number(parts[2])?;
    Some((year, month, day))
}

/// Parse a one- or two-digit unsigned field.
fn parse_small_number(text: &str) -> Option<u8> {
    if text.is_empty() || text.len() > 2 || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// Parse `HH:MM[:SS[.fraction]]` with an optional `AM`/`PM` suffix; empty means midnight.
fn parse_time(text: &str) -> Option<(u8, u8, u8, u32)> {
    if text.is_empty() {
        return Some((0, 0, 0, 0));
    }
    let lower = text.to_ascii_lowercase();
    let (clock, meridiem) = if let Some(rest) = lower.strip_suffix("am") {
        (&text[..rest.len()], Some(false))
    } else if let Some(rest) = lower.strip_suffix("pm") {
        (&text[..rest.len()], Some(true))
    } else {
        (text, None)
    };
    let clock = clock.trim();
    let (clock, fraction) = match clock.split_once('.') {
        Some((clock, fraction)) => (clock, fraction),
        None => (clock, ""),
    };
    if fraction.len() > 9 || !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let nanos: u32 = if fraction.is_empty() {
        0
    } else {
        format!("{fraction:0<9}").parse().ok()?
    };
    let fields: Vec<&str> = clock.split(':').collect();
    if fields.len() < 2 || fields.len() > 3 {
        return None;
    }
    if fields.iter().any(|field| field.len() > 2) {
        return None;
    }
    let mut hour = parse_small_number(fields[0])?;
    let minute = parse_small_number(fields[1])?;
    let second = match fields.get(2) {
        Some(field) => parse_small_number(field)?,
        None => 0,
    };
    if minute > 59 || second > 59 {
        return None;
    }
    match meridiem {
        Some(pm) => {
            if !(1..=12).contains(&hour) {
                return None;
            }
            hour = match (hour, pm) {
                (12, false) => 0,
                (12, true) => 12,
                (hour, false) => hour,
                (hour, true) => hour + 12,
            };
        }
        None => {
            if hour > 23 {
                return None;
            }
        }
    }
    Some((hour, minute, second, nanos))
}

/// The Oracle temporal families whose binds need an explicit conversion function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OracleTemporalKind {
    Date,
    Timestamp,
    TimestampWithTimeZone,
}

/// Classify an Oracle column type as `DATE`, `TIMESTAMP` or a time-zone timestamp.
pub fn oracle_temporal_kind(data_type: &str) -> Option<OracleTemporalKind> {
    let base = data_type.trim().to_ascii_uppercase();
    if base.starts_with("TIMESTAMP") {
        if base.contains("WITH TIME ZONE") || base.contains("WITH LOCAL TIME ZONE") {
            Some(OracleTemporalKind::TimestampWithTimeZone)
        } else {
            Some(OracleTemporalKind::Timestamp)
        }
    } else if base.split(['(', ' ']).next() == Some("DATE") {
        Some(OracleTemporalKind::Date)
    } else {
        None
    }
}

/// Normalize a temporal edit/filter/key string into the exact shape [`oracle_bind_expression`]'s
/// format models expect. An unrecognized string is returned untouched so Oracle reports it.
pub fn oracle_normalize_bind(value: &str, data_type: &str) -> String {
    let Some(kind) = oracle_temporal_kind(data_type) else {
        return value.to_string();
    };
    let Some(parsed) = parse_temporal(value) else {
        return value.to_string();
    };
    match kind {
        OracleTemporalKind::Date => parsed.second_text(),
        OracleTemporalKind::Timestamp => parsed.fraction9_text(),
        OracleTemporalKind::TimestampWithTimeZone => {
            format!("{} {}", parsed.fraction9_text(), parsed.offset_or_utc())
        }
    }
}

/// The `:index` placeholder for an Oracle bind, wrapped in the conversion function its column's
/// temporal type needs so the bound text never depends on the session's NLS formats.
pub fn oracle_bind_expression(index: usize, data_type: &str) -> String {
    let placeholder = format!(":{index}");
    match oracle_temporal_kind(data_type) {
        Some(OracleTemporalKind::TimestampWithTimeZone) => {
            format!("TO_TIMESTAMP_TZ({placeholder}, 'YYYY-MM-DD HH24:MI:SS.FF9 TZH:TZM')")
        }
        Some(OracleTemporalKind::Timestamp) => {
            format!("TO_TIMESTAMP({placeholder}, 'YYYY-MM-DD HH24:MI:SS.FF9')")
        }
        Some(OracleTemporalKind::Date) => {
            format!("TO_DATE({placeholder}, 'YYYY-MM-DD HH24:MI:SS')")
        }
        None => placeholder,
    }
}

/// Render a temporal value as an Oracle SQL literal for the column's type (the inlined form of
/// [`oracle_bind_expression`]), so the displayed filter SQL is executable regardless of the
/// session's `NLS_DATE_FORMAT`. `None` when the type is not temporal or the value cannot be
/// parsed.
pub fn oracle_temporal_literal(value: &str, data_type: &str) -> Option<String> {
    let kind = oracle_temporal_kind(data_type)?;
    let parsed = parse_temporal(value)?;
    Some(match kind {
        OracleTemporalKind::Date => format!(
            "TO_DATE('{}', 'YYYY-MM-DD HH24:MI:SS')",
            parsed.second_text()
        ),
        OracleTemporalKind::Timestamp => format!(
            "TO_TIMESTAMP('{}', 'YYYY-MM-DD HH24:MI:SS.FF9')",
            parsed.fraction9_text()
        ),
        OracleTemporalKind::TimestampWithTimeZone => format!(
            "TO_TIMESTAMP_TZ('{} {}', 'YYYY-MM-DD HH24:MI:SS.FF9 TZH:TZM')",
            parsed.fraction9_text(),
            parsed.offset_or_utc()
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_common_date_and_time_spellings() {
        let plain = parse_temporal("2025-01-02").unwrap();
        assert_eq!(plain.second_text(), "2025-01-02 00:00:00");
        assert_eq!(plain.nanos, 0);
        assert_eq!(plain.offset, None);

        let slashed = parse_temporal("2025/1/2 3:04").unwrap();
        assert_eq!(slashed.second_text(), "2025-01-02 03:04:00");

        let dotted = parse_temporal("2025.01.02T03:04:05.12Z").unwrap();
        assert_eq!(dotted.fraction9_text(), "2025-01-02 03:04:05.120000000");
        assert_eq!(dotted.offset_or_utc(), "+00:00");

        let offset = parse_temporal("2025-01-02 03:04:05 +08:30").unwrap();
        assert_eq!(offset.offset.as_deref(), Some("+08:30"));
        let compact = parse_temporal("2025-01-02T03:04:05-0500").unwrap();
        assert_eq!(compact.offset.as_deref(), Some("-05:00"));

        let evening = parse_temporal("2025-01-02 7:05:06 PM").unwrap();
        assert_eq!(evening.time_text(), "19:05:06");
        let midnight = parse_temporal("2025-01-02 12:00 AM").unwrap();
        assert_eq!(midnight.time_text(), "00:00:00");
    }

    #[test]
    fn rejects_impossible_dates_and_garbage() {
        assert!(parse_temporal("").is_none());
        assert!(parse_temporal("not a date").is_none());
        assert!(parse_temporal("2025-13-01").is_none());
        assert!(parse_temporal("2025-02-30").is_none());
        assert!(parse_temporal("2025-01-02 25:00").is_none());
        assert!(parse_temporal("2025-01-02 10:00:00 +25:00").is_none());
        assert!(parse_temporal("25-01-02").is_none());
    }

    #[test]
    fn oracle_bind_shapes_and_literals_agree() {
        assert_eq!(
            oracle_normalize_bind("2025-01-02", "DATE"),
            "2025-01-02 00:00:00"
        );
        assert_eq!(
            oracle_normalize_bind("2025/1/2 3:04:05.123", "TIMESTAMP(6)"),
            "2025-01-02 03:04:05.123000000"
        );
        assert_eq!(
            oracle_normalize_bind("2025-01-02T03:04:05+08:30", "TIMESTAMP(6) WITH TIME ZONE"),
            "2025-01-02 03:04:05.000000000 +08:30"
        );
        assert_eq!(oracle_normalize_bind("not a date", "DATE"), "not a date");
        assert_eq!(
            oracle_normalize_bind("2025-01-02", "VARCHAR2"),
            "2025-01-02"
        );

        assert_eq!(
            oracle_bind_expression(2, "DATE"),
            "TO_DATE(:2, 'YYYY-MM-DD HH24:MI:SS')"
        );
        assert_eq!(
            oracle_bind_expression(3, "TIMESTAMP WITH LOCAL TIME ZONE"),
            "TO_TIMESTAMP_TZ(:3, 'YYYY-MM-DD HH24:MI:SS.FF9 TZH:TZM')"
        );
        assert_eq!(oracle_bind_expression(4, "VARCHAR2"), ":4");

        assert_eq!(
            oracle_temporal_literal("2025/1/2", "DATE").as_deref(),
            Some("TO_DATE('2025-01-02 00:00:00', 'YYYY-MM-DD HH24:MI:SS')")
        );
        assert_eq!(
            oracle_temporal_literal("2025-01-02 03:04:05.123", "TIMESTAMP(6)").as_deref(),
            Some(
                "TO_TIMESTAMP('2025-01-02 03:04:05.123000000', \
                 'YYYY-MM-DD HH24:MI:SS.FF9')"
            )
        );
        assert_eq!(
            oracle_temporal_literal("2025-01-02T03:04:05Z", "TIMESTAMP WITH TIME ZONE").as_deref(),
            Some(
                "TO_TIMESTAMP_TZ('2025-01-02 03:04:05.000000000 +00:00', \
                 'YYYY-MM-DD HH24:MI:SS.FF9 TZH:TZM')"
            )
        );
        assert_eq!(oracle_temporal_literal("not a date", "DATE"), None);
        assert_eq!(oracle_temporal_literal("2025-01-02", "VARCHAR2"), None);
    }
}
