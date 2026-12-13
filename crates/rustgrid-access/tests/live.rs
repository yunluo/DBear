//! Live tests against the local ACE ODBC driver (`cargo test -p rustgrid-access -- --ignored`).
//! They need `Microsoft Access Driver (*.mdb, *.accdb)` and the test file the temp script
//! builds (`D:\Python_Work\ref\access_test.accdb`), so they are `#[ignore]`d everywhere else.

#![cfg(windows)]

use std::collections::BTreeMap;

use rustgrid_access::AccessDriver;
use rustgrid_core::{Connection, Driver, DriverId, PageRequest};

const TEST_FILE: &str = r"D:\Python_Work\ref\access_test.accdb";

fn config() -> rustgrid_core::ConnectionConfig {
    rustgrid_core::ConnectionConfig {
        driver: DriverId::new("access"),
        host: String::new(),
        port: 0,
        username: String::new(),
        password: None,
        database: Some(TEST_FILE.to_string()),
        options: BTreeMap::new(),
        settings: Default::default(),
    }
}

#[tokio::test]
#[ignore]
async fn connects_and_pages() {
    let connection = AccessDriver::new()
        .connect(&config())
        .await
        .expect("connect through ACE");
    let page = connection
        .fetch_page("", "customers", PageRequest::new(0, 2))
        .await
        .expect("page 0");
    println!(
        "page 0: {} rows, columns {:?}",
        page.rows.len(),
        page.columns
            .iter()
            .map(|column| &column.name)
            .collect::<Vec<_>>()
    );
    let page = connection
        .fetch_page("", "customers", PageRequest::new(1, 2))
        .await
        .expect("page 1");
    println!("page 1: {} rows", page.rows.len());
    let tables = connection.list_tables("").await.expect("tables");
    println!(
        "tables: {:?}",
        tables.iter().map(|table| &table.name).collect::<Vec<_>>()
    );
}
