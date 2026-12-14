use async_trait::async_trait;
use dbear_core::{
    Connection, ConnectionConfig, ConnectionFormSpec, ConnectionHomePage, DatabaseEditorSpec,
    Driver, DriverCapabilities, DriverDescriptor, DriverDialect, DriverIconStyle, DriverId, Error,
    Result, TableDesignerSpec,
};

/// The ODBC driver name the Access DSN is built from: the ACE engine, which covers both the
/// classic `.mdb` (Jet) and the current `.accdb` (ACE) file formats. It ships with Access or the
/// "Microsoft Access Database Engine Redistributable"; a machine with only the legacy Jet ODBC
/// driver has the `.mdb`-only name instead.
pub(crate) const ACE_DRIVER_NAME: &str = "Microsoft Access Driver (*.mdb, *.accdb)";

/// The Microsoft Access driver. Access has no native Rust driver, so the connection goes through
/// the system's installed ACE ODBC driver, and every catalog operation reuses the generic ODBC
/// kernel. Like SQLite it is a file-based engine: the profile's `database` field holds the
/// `.mdb`/`.accdb` file path, and there is no server or user account.
#[derive(Debug, Default)]
pub struct AccessDriver;

impl AccessDriver {
    pub fn new() -> Self {
        Self
    }
}

/// Build the ACE connection string: the driver name, the file (`DBQ`) and — for an encrypted
/// database — the Jet password. Exposed for the tests.
pub(crate) fn access_connection_string(path: &str, password: Option<&str>) -> String {
    let mut string = format!(
        "Driver={{{ACE_DRIVER_NAME}}};DBQ={};",
        dbear_odbc::escape_attribute_value(path)
    );
    // An encrypted .mdb/.accdb takes the password through the Jet `PWD` attribute; the empty
    // password is omitted so a blank field never overrides the driver's default.
    if let Some(password) = password.filter(|password| !password.is_empty()) {
        string.push_str(&format!(
            "PWD={};",
            dbear_odbc::escape_attribute_value(password)
        ));
    }
    string
}

#[async_trait]
impl Driver for AccessDriver {
    fn id(&self) -> DriverId {
        DriverId::new("access")
    }

    fn display_name(&self) -> String {
        "Access".to_string()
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

    fn database_editor(&self) -> DatabaseEditorSpec {
        DatabaseEditorSpec::default()
    }

    fn descriptor(&self) -> DriverDescriptor {
        DriverDescriptor {
            // The ODBC catalog cannot reproduce a table's full definition (the designer would
            // save wrong DDL), so — like the generic ODBC driver — Access keeps the default
            // designer shape and stays read-only in the object tree.
            table_designer: TableDesignerSpec::default(),
            id: DriverId::new("access"),
            display_name: "Access".to_string(),
            default_port: 0,
            is_file_based: true,
            icon: "icons/drivers/access.png",
            icon_style: DriverIconStyle::FullColor,
            capabilities: DriverCapabilities::none(),
            database_editor: DatabaseEditorSpec::default(),
            // A file-based engine: the 常规 page edits one database file. Access has no extra
            // options — the ACE driver reads everything from the connection string — so there is
            // no 高级 tab either. An encrypted `.accdb` takes a password, so the 常规 page keeps
            // the standard password field.
            connection_form: ConnectionFormSpec {
                home: ConnectionHomePage::File,
                tabs: Vec::new(),
                optional_fields: Vec::new(),
                labels: Vec::new(),
                options: Vec::new(),
                file_credentials: true,
                tls_default: Default::default(),
                advanced: Default::default(),
            },
            order: 45,
        }
    }

    fn dialect(&self) -> DriverDialect {
        DriverDialect::Generic
    }

    async fn connect(&self, config: &ConnectionConfig) -> Result<Box<dyn Connection>> {
        // The file path is carried in `database`; fall back to `host` so a hand-made profile
        // still resolves.
        let path = config
            .database
            .as_deref()
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .or_else(|| {
                let host = config.host.trim();
                (!host.is_empty()).then_some(host)
            })
            .ok_or_else(|| {
                Error::Connection("an Access database file (.mdb/.accdb) is required".to_string())
            })?;
        let string = access_connection_string(path, config.password.as_deref());

        dbear_odbc::connect_with(config, string)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    use dbear_core::ConnectionOptions;

    #[test]
    fn the_connection_string_points_the_ace_driver_at_the_file() {
        let string = access_connection_string(r"D:\db\erp.accdb", None);
        assert_eq!(
            string,
            "Driver={Microsoft Access Driver (*.mdb, *.accdb)};DBQ=D:\\db\\erp.accdb;"
        );
    }

    #[test]
    fn an_encrypted_file_carries_the_password() {
        let string = access_connection_string(r"D:\db\erp.accdb", Some("p;wd}"));
        assert!(string.contains("PWD={p;wd}}};"), "{string}");
    }

    #[test]
    fn a_blank_password_is_omitted() {
        let string = access_connection_string(r"D:\db\erp.accdb", Some(""));
        assert!(!string.contains("PWD="), "{string}");
    }

    /// `connect` resolves the file from `database`, then from `host`, then fails clearly.
    #[tokio::test]
    async fn a_missing_file_is_a_connection_error() {
        // `dyn Connection` is not `Debug`, so the error is picked out by hand instead of with
        // `expect_err`.
        let Error::Connection(message) = AccessDriver::new()
            .connect(&config(None))
            .await
            .err()
            .expect("no file given must fail")
        else {
            panic!("expected a connection error");
        };
        assert!(message.contains("Access database file"), "{message}");
    }

    fn config(database: Option<&str>) -> ConnectionConfig {
        ConnectionConfig {
            driver: DriverId::new("access"),
            host: String::new(),
            port: 0,
            username: String::new(),
            password: None,
            database: database.map(str::to_string),
            options: BTreeMap::new(),
            settings: ConnectionOptions::default(),
        }
    }
}
