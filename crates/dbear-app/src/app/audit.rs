//! The audit log: executed statements appended to a daily file under the data directory's
//! `logs/` folder — DBeaver's Query Manager "Save log to file(s)" (`qm.storeLogs` +
//! `QMLogFileWriter`), off by default and retaining `qm.historyDays` days of files.
//!
//! The format mirrors DBeaver's Eclipse-log shape: one `!ENTRY`/`!MESSAGE` block per statement,
//! the file named `dbear_sql_YYYY-MM-DD.log`, and files older than the retention window are
//! deleted at startup (`purgeOldLogs`). An audit failure is swallowed: logging must never take
//! a query down with it.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The SQL text cap per entry (DBeaver's Query Log viewer truncates at 4000 characters too).
const MAX_STATEMENT_CHARS: usize = 4000;

/// One executed statement for [`log_statement`].
pub(super) struct AuditEntry<'a> {
    /// The connection profile's display name (DBeaver logs the datasource's name).
    pub connection: &'a str,
    /// The database the statement ran in, when the run had one.
    pub database: Option<&'a str>,
    /// The statement as sent to the engine.
    pub statement: &'a str,
    /// The rows the statement returned or affected (the run's own notion, like DBeaver's
    /// fetch/update row counts).
    pub rows: u64,
    pub elapsed: Duration,
    /// The failure text when the statement failed.
    pub error: Option<&'a str>,
}

/// Append one statement to today's log file under `root/logs/`.
pub(super) fn log_statement(root: &Path, entry: AuditEntry<'_>) {
    if let Err(error) = write_entry(root, &entry) {
        // Silent but visible in the crash log channel if it ever comes to that; the audit file
        // may legitimately be unwritable (permissions, disk full) and must not block queries.
        let _ = error;
    }
}

fn write_entry(root: &Path, entry: &AuditEntry<'_>) -> std::io::Result<()> {
    let statement = entry.statement.trim();
    if statement.is_empty() {
        return Ok(());
    }
    let folder = logs_dir(root);
    std::fs::create_dir_all(&folder)?;
    let now = chrono::Local::now();
    let path = folder.join(format!("dbear_sql_{}.log", now.format("%Y-%m-%d")));
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    let mut statement: String = statement.chars().take(MAX_STATEMENT_CHARS).collect();
    if entry.statement.trim().chars().count() > MAX_STATEMENT_CHARS {
        statement.push('…');
    }
    let mut out = format!(
        "!ENTRY org.jkiss.dbeaver 4 1 {}\n!MESSAGE {statement}\n!SUBENTRY 1 {} 0 0\n",
        now.format("%Y-%m-%d %H:%M:%S%.3f"),
        entry.connection,
    );
    let database = entry
        .database
        .map(|database| database.trim())
        .filter(|database| !database.is_empty())
        .unwrap_or("-");
    match entry.error {
        Some(error) => out.push_str(&format!(
            "!MESSAGE {} ({}, {database})\n",
            error,
            format_ms(entry.elapsed)
        )),
        None => out.push_str(&format!(
            "!MESSAGE SUCCESS [{}] ({}, {database})\n",
            entry.rows,
            format_ms(entry.elapsed)
        )),
    }
    file.write_all(out.as_bytes())
}

/// Delete daily log files older than `days` days (DBeaver's `purgeOldLogs`); `0` keeps them all.
pub(super) fn purge_old_logs(root: &Path, days: u32) {
    if days == 0 {
        return;
    }
    let cutoff = (chrono::Local::now().date_naive() - chrono::Duration::days(days as i64))
        .format("%Y-%m-%d")
        .to_string();
    let Ok(entries) = std::fs::read_dir(logs_dir(root)) else {
        return;
    };
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        let Some(date) = name
            .strip_prefix("dbear_sql_")
            .and_then(|rest| rest.strip_suffix(".log"))
        else {
            continue;
        };
        if date < cutoff.as_str() {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn logs_dir(root: &Path) -> PathBuf {
    root.join("logs")
}

fn format_ms(elapsed: Duration) -> String {
    let ms = elapsed.as_millis();
    if ms < 1000 {
        format!("{ms} ms")
    } else {
        format!("{:.1} s", elapsed.as_secs_f64())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "dbear-audit-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        root
    }

    #[test]
    fn appends_one_block_per_statement_into_the_daily_file() {
        let root = temp_root("write");
        log_statement(
            &root,
            AuditEntry {
                connection: "生产主库",
                database: Some("shop"),
                statement: "UPDATE users SET name = 'x' WHERE id = 1;\n",
                rows: 1,
                elapsed: Duration::from_millis(12),
                error: None,
            },
        );
        log_statement(
            &root,
            AuditEntry {
                connection: "生产主库",
                database: Some("shop"),
                statement: "SELECT 1",
                rows: 3,
                elapsed: Duration::from_millis(1500),
                error: Some("syntax error"),
            },
        );
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        let text =
            std::fs::read_to_string(root.join("logs").join(format!("dbear_sql_{today}.log")))
                .expect("the daily audit file");
        assert_eq!(text.matches("!ENTRY").count(), 2, "{text}");
        assert!(
            text.contains("!MESSAGE UPDATE users SET name = 'x' WHERE id = 1;"),
            "{text}"
        );
        assert!(text.contains("!SUBENTRY 1 生产主库 0 0"), "{text}");
        assert!(text.contains("SUCCESS [1] (12 ms, shop)"), "{text}");
        assert!(text.contains("syntax error (1.5 s, shop)"), "{text}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn empty_statements_and_oversized_sql_follow_the_caps() {
        let root = temp_root("caps");
        log_statement(
            &root,
            AuditEntry {
                connection: "c",
                database: None,
                statement: "   \n",
                rows: 0,
                elapsed: Duration::from_millis(1),
                error: None,
            },
        );
        let long = format!("SELECT '{}'", "x".repeat(MAX_STATEMENT_CHARS + 50));
        log_statement(
            &root,
            AuditEntry {
                connection: "c",
                database: None,
                statement: &long,
                rows: 0,
                elapsed: Duration::from_millis(1),
                error: None,
            },
        );
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        let text =
            std::fs::read_to_string(root.join("logs").join(format!("dbear_sql_{today}.log")))
                .expect("the daily audit file");
        assert_eq!(
            text.matches("!ENTRY").count(),
            1,
            "empty statements are skipped: {text}"
        );
        let message = text
            .lines()
            .find(|line| line.starts_with("!MESSAGE SE"))
            .unwrap();
        assert!(
            message.ends_with('…'),
            "oversized SQL is truncated: {message}"
        );
        assert!(
            text.contains(", -)"),
            "an empty database renders as `-`: {text}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn old_daily_files_are_purged_by_the_retention_window() {
        let root = temp_root("purge");
        let folder = root.join("logs");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("dbear_sql_2020-01-01.log"), b"old").unwrap();
        std::fs::write(folder.join("other.txt"), b"keep").unwrap();
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        std::fs::write(folder.join(format!("dbear_sql_{today}.log")), b"new").unwrap();
        purge_old_logs(&root, 90);
        assert!(!folder.join("dbear_sql_2020-01-01.log").exists());
        assert!(
            folder.join("other.txt").exists(),
            "unrelated files are kept"
        );
        assert!(folder.join(format!("dbear_sql_{today}.log")).exists());
        purge_old_logs(&root, 0);
        assert!(
            folder.join(format!("dbear_sql_{today}.log")).exists(),
            "0 keeps everything"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
