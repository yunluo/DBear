//! Server output (DBeaver's `org.jkiss.dbeaver.model.exec.output`): the messages a database
//! server sends back while running statements — PostgreSQL notices, SQL Server `PRINT` text,
//! MySQL warnings, Oracle `DBMS_OUTPUT` lines. The query editor's 输出 panel lists them.

/// The severity a server message was reported with. PostgreSQL distinguishes all six
/// (`PostgreOutputSeverity`); the other engines use the subset their protocol has: MySQL `Note` /
/// `Warning` / `Error`, SQL Server informational messages against errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum OutputSeverity {
    Debug,
    Log,
    Info,
    Notice,
    Warning,
    Error,
}

impl OutputSeverity {
    /// Every severity in PostgreSQL's order, least to most severe.
    pub const ALL: [OutputSeverity; 6] = [
        OutputSeverity::Debug,
        OutputSeverity::Log,
        OutputSeverity::Info,
        OutputSeverity::Notice,
        OutputSeverity::Warning,
        OutputSeverity::Error,
    ];

    /// The locale key of the name shown in the output filter (DBeaver `DBCOutputSeverity#getName`).
    pub fn label_key(self) -> &'static str {
        match self {
            OutputSeverity::Debug => "output.severity.debug",
            OutputSeverity::Log => "output.severity.log",
            OutputSeverity::Info => "output.severity.info",
            OutputSeverity::Notice => "output.severity.notice",
            OutputSeverity::Warning => "output.severity.warning",
            OutputSeverity::Error => "output.severity.error",
        }
    }
}

/// One line of server output (a `DBCOutputWriter#println` call in DBeaver).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerMessage {
    /// `None` when the engine reports its output without a severity (Oracle `DBMS_OUTPUT` lines,
    /// ODBC driver notes).
    pub severity: Option<OutputSeverity>,
    pub text: String,
}

impl ServerMessage {
    pub fn new(severity: impl Into<Option<OutputSeverity>>, text: impl Into<String>) -> Self {
        Self {
            severity: severity.into(),
            text: text.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn severities_are_ordered_from_debug_to_error() {
        let mut sorted = OutputSeverity::ALL;
        sorted.sort_unstable();
        assert_eq!(sorted, OutputSeverity::ALL);
        assert!(OutputSeverity::Debug < OutputSeverity::Error);
    }

    #[test]
    fn every_severity_has_its_own_label_key() {
        let keys: std::collections::HashSet<&str> = OutputSeverity::ALL
            .iter()
            .map(|severity| severity.label_key())
            .collect();
        assert_eq!(keys.len(), OutputSeverity::ALL.len());
    }

    #[test]
    fn messages_take_an_optional_severity() {
        let plain = ServerMessage::new(None, "line");
        let warned = ServerMessage::new(OutputSeverity::Warning, "w");
        assert_eq!(plain.severity, None);
        assert_eq!(warned.severity, Some(OutputSeverity::Warning));
        assert_eq!(plain.text, "line");
    }
}
