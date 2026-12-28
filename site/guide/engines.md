# Supported engines

DBear ships native drivers, an Access driver that rides the system ACE ODBC driver, and one generic ODBC driver, all behind the same UI. Each driver declares what it can do, so actions an engine cannot perform are hidden instead of failing at the end.

![Choose an engine when creating a connection](./assets/en/engines.png)

## Engines and capabilities

| Connection | Server versions | What you get |
| --- | --- | --- |
| **MySQL / MariaDB** | MySQL 5.1+ / MariaDB 10.0+ | Tables, views, stored functions and procedures, accounts and privileges, table designer and `.dbbak` backup. |
| **PostgreSQL** | 9.3+ | Schemas, tables, views, functions / procedures, roles and ACLs, table designer and backup. Object names are schema-qualified. |
| **SQL Server** | 2016+ | Schemas, tables, views, procedures / functions, logins and roles, table designer and backup. Windows authentication is available in Windows builds. |
| **Oracle** | 19c+ (19c / 21c / 26ai tested) | Schemas, tables, views, functions / procedures / packages / triggers, users and roles, designer and backup. Connect with a service name, SID or TNS alias. |
| **SQLite** | SQLite 3.x | A single database file. No server accounts, routines or events. |
| **Redis** | 2.8+ (streams 5.0+, ACL 6.0+) | Numbered databases, key namespaces, strings, hashes, lists, sets, sorted sets and streams. Every key opens its own page with TTL and memory. |
| **Access** | ACE / Jet (`.mdb` / `.accdb`) | Tables and views (Access's saved queries show up as views), an editable grid, filter and export. A single database file; no server accounts or routines. |
| **ODBC** | Depends on the installed driver | Any installed ODBC driver; the table designer is disabled because a generic driver cannot reproduce indexes and options faithfully. |

Version notes:

- **SQL Server** 2012/2014 can connect (Tiberius speaks their TDS versions), but object drops and
  backup/restore use `DROP … IF EXISTS`, which SQL Server 2016 introduced. 2016+ is the supported
  minimum; 2012/2014 can browse, query and edit.
- **Redis** works over RESP2 from 2.8, so that is the floor; streams need 5.0 and ACLs need 6.0.
- **Access** opens both the classic `.mdb` (Jet) and the current `.accdb` (ACE) format through the
  machine's ACE ODBC driver — `Microsoft Access Driver (*.mdb, *.accdb)`, shipped with Access or the
  Access Database Engine Redistributable. An encrypted file takes its password in the connection.
- **MySQL** 5.1 / **MariaDB** 10.0 are the oldest protocol versions the driver handles; newer
  MySQL 8.x/9.x and MariaDB 11.x are supported.

The generic ODBC driver is a fallback for engines without a native Rust driver — DB2, Dameng (达梦) and others. It reads the engine from the connection's `odbc.engine` setting and then uses that engine's quoting, paging and literal rules.

## How the tree differs

- **Schema engines** — SQL Server, PostgreSQL and Oracle show database → schema → tables / views / functions / queries / backups.
- **Schema-less engines** — MySQL, MariaDB, SQLite and Access go straight from database to objects.
- **Redis** replaces SQL categories with namespace folders, and a database row itself is the all-keys view.

## Capability-driven UI

The Users, Functions, Backup and designer tabs only appear when the connected driver supports them. The same rule hides edit actions on a read-only grid:

- A query result that maps to one table is editable; one that joins several tables is read-only and opens a cell viewer on double-click.
- Redis key pages have their own editors instead of the SQL grid; streams and ReJSON keys are read-only.

## Connection fields

Each driver declares its own connection form. The General page carries the standard host / port / user / password fields, and the engine adds what it needs: Oracle's service name, SID or TNS alias; SQL Server authentication and application name; SQLite's file path and encryption mode; Access's `.mdb` / `.accdb` path and Jet password; Redis's key limit.

See [Connections](./connections.html) for the form, TLS and tunnel pages, and [Table designer](./table-designer.html) for the per-engine designer tabs.
