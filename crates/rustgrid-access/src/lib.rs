//! A Microsoft Access driver for RustGrid.
//!
//! Access has no native Rust driver, so this driver connects through the system's installed
//! ODBC driver — `Microsoft Access Driver (*.mdb, *.accdb)` (the ACE engine, shipped with
//! Access or the Access Database Engine Redistributable) — reusing the generic ODBC kernel
//! ([`rustgrid_odbc`]) for the connection and every catalog operation. Like the ODBC driver
//! manager itself, the system driver is only required when a connection is actually opened.

mod driver;

pub use driver::AccessDriver;
