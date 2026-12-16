use async_trait::async_trait;
use dbear_core::{
    AdvancedFields, AutoIncrementRule, Connection, ConnectionConfig, ConnectionFieldLabel,
    ConnectionFormSpec, ConnectionHomePage, ConnectionPage, ConnectionStandardField,
    DatabaseEditorSpec, DefaultSuggestion, DesignerColumnOption, DesignerFieldColumn,
    DesignerIndexColumn, DesignerIndexKind, DesignerTab, Driver, DriverCapabilities,
    DriverCapability, DriverDescriptor, DriverDialect, DriverIconStyle, DriverId, Error, Result,
    TableDesignerSpec,
};
use duckdb::{AccessMode, Config, Connection as DuckConnection};

use crate::connection::DuckDbConnection;

/// The DuckDB driver. DuckDB is an embedded file-based engine: a database is a single `.duckdb`
/// file, with no server, accounts or passwords. Missing files are created on connect.
#[derive(Debug, Default)]
pub struct DuckDbDriver;

impl DuckDbDriver {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl Driver for DuckDbDriver {
    fn id(&self) -> DriverId {
        DriverId::new("duckdb")
    }

    fn display_name(&self) -> String {
        "DuckDB".to_string()
    }

    fn default_port(&self) -> u16 {
        0
    }

    fn is_file_based(&self) -> bool {
        true
    }

    fn supports_database_management(&self) -> bool {
        false
    }

    fn supports_users(&self) -> bool {
        false
    }

    fn supports_routines(&self) -> bool {
        false
    }

    fn supports_schemas(&self) -> bool {
        true
    }

    fn database_editor(&self) -> DatabaseEditorSpec {
        DatabaseEditorSpec::default()
    }

    fn descriptor(&self) -> DriverDescriptor {
        DriverDescriptor {
            // DuckDB supports columns, indexes, foreign keys, checks and views. Table-level
            // comments/options and triggers are not modelled; the designer's SQL preview covers
            // everything it generates.
            table_designer: TableDesignerSpec {
                tabs: vec![
                    DesignerTab::Fields,
                    DesignerTab::Indexes,
                    DesignerTab::ForeignKeys,
                    DesignerTab::Checks,
                    DesignerTab::Sql,
                ],
                column_options: vec![DesignerColumnOption::Default],
                field_columns: vec![
                    DesignerFieldColumn::Length,
                    DesignerFieldColumn::Decimals,
                    DesignerFieldColumn::NotNull,
                    DesignerFieldColumn::Key,
                ],
                option_fields: Vec::new(),
                default_suggestions: vec![
                    DefaultSuggestion::for_types(
                        "CURRENT_TIMESTAMP",
                        &["timestamp", "timestamptz", "datetime", "varchar", "text"],
                    ),
                    DefaultSuggestion::for_types("CURRENT_DATE", &["date", "varchar", "text"]),
                    DefaultSuggestion::for_types("CURRENT_TIME", &["time", "varchar", "text"]),
                    DefaultSuggestion::for_types(
                        "0",
                        &[
                            "tinyint",
                            "smallint",
                            "integer",
                            "bigint",
                            "hugeint",
                            "utinyint",
                            "usmallint",
                            "uinteger",
                            "ubigint",
                            "float",
                            "double",
                            "real",
                            "decimal",
                            "numeric",
                        ],
                    ),
                    DefaultSuggestion::for_types("''", &["varchar", "char", "text", "string"]),
                    DefaultSuggestion::for_types("true", &["boolean", "bool"]),
                    DefaultSuggestion::for_types("false", &["boolean", "bool"]),
                    DefaultSuggestion::every("NULL"),
                ],
                on_update: None,
                length_default: None,
                auto_increment: AutoIncrementRule::default(),
                index_columns: vec![DesignerIndexColumn::Sort],
                // DuckDB's CREATE [UNIQUE] INDEX has no method/type clause.
                index_kinds: vec![
                    DesignerIndexKind {
                        label: "NORMAL",
                        unique: false,
                        types: None,
                    },
                    DesignerIndexKind {
                        label: "UNIQUE",
                        unique: true,
                        types: None,
                    },
                ],
                index_comment: false,
                trigger_definition: Default::default(),
            },
            id: DriverId::new("duckdb"),
            display_name: "DuckDB".to_string(),
            default_port: 0,
            is_file_based: true,
            icon: "icons/drivers/duckdb.png",
            icon_style: DriverIconStyle::FullColor,
            capabilities: DriverCapabilities::none()
                .with(DriverCapability::Schemas)
                .with(DriverCapability::Transactions),
            database_editor: DatabaseEditorSpec::default(),
            connection_form: ConnectionFormSpec {
                home: ConnectionHomePage::File,
                tabs: vec![ConnectionPage::Advanced],
                optional_fields: Vec::new(),
                labels: vec![ConnectionFieldLabel {
                    field: ConnectionStandardField::File,
                    label_key: "form.database_file",
                    hint_key: Some("form.database_file_duckdb_hint"),
                    visible_when: None,
                    required: true,
                }],
                options: Vec::new(),
                file_credentials: false,
                tls_default: Default::default(),
                advanced: AdvancedFields {
                    read_only: true,
                    init_sql: true,
                    ..AdvancedFields::NONE
                },
            },
            order: 42,
        }
    }

    fn dialect(&self) -> DriverDialect {
        DriverDialect::DuckDb
    }

    async fn connect(&self, config: &ConnectionConfig) -> Result<Box<dyn Connection>> {
        // The file path is carried in `database`; fall back to `host` for hand-made profiles.
        let path = config
            .database
            .clone()
            .filter(|path| !path.trim().is_empty())
            .or_else(|| (!config.host.trim().is_empty()).then(|| config.host.trim().to_string()))
            .ok_or_else(|| Error::Connection("a DuckDB database file is required".to_string()))?;

        let mut duck_config = Config::default();
        if config.settings.read_only {
            duck_config = duck_config
                .access_mode(AccessMode::ReadOnly)
                .map_err(|error| Error::Connection(error.to_string()))?;
        }
        // A missing path is created by DuckDB itself (the form warns that typos create an empty
        // database, matching DuckDB's native open behavior).
        let connection = DuckConnection::open_with_flags(&path, duck_config)
            .map_err(|error| Error::Connection(error.to_string()))?;
        let init_sql = config.settings.init_sql.trim();
        if !init_sql.is_empty() {
            connection
                .execute_batch(init_sql)
                .map_err(|error| Error::Connection(error.to_string()))?;
        }
        Ok(Box::new(DuckDbConnection::new(connection)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_form_is_file_based_and_has_no_credentials() {
        let descriptor = DuckDbDriver::new().descriptor();
        let form = &descriptor.connection_form;
        assert_eq!(form.home, ConnectionHomePage::File);
        assert!(!form.file_credentials);
        assert!(form.options.is_empty());
        assert!(form.advanced.read_only);
        assert!(form.advanced.init_sql);
        assert!(!form.advanced.query_timeout);
        assert!(!form.advanced.keepalive);
        assert_eq!(descriptor.id.as_str(), "duckdb");
        assert!(descriptor.capabilities.has(DriverCapability::Schemas));
        assert!(descriptor.capabilities.has(DriverCapability::Transactions));
    }

    #[tokio::test]
    async fn connect_requires_a_path() {
        let config = ConnectionConfig {
            driver: DriverId::new("duckdb"),
            host: String::new(),
            port: 0,
            username: String::new(),
            password: None,
            database: None,
            options: std::collections::BTreeMap::new(),
            settings: dbear_core::ConnectionOptions::default(),
        };
        let error = DuckDbDriver::new()
            .connect(&config)
            .await
            .err()
            .expect("missing file must fail");
        assert!(error.to_string().contains("DuckDB database file"));
    }
}
