use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

/// DBeaver's object marks (Apache-2.0), extracted from the installed DBeaver 26.0.2 model jar so
/// the marks match the app the user compares us against (classic family: orange folders with white
/// cut-outs). The white paths are glyphs inside coloured bodies, so they are kept as-is; the marks
/// render in full colour through [`crate::app::tree_img`].
const DBEAVER_ICONS: &[(&str, &[u8])] = &[
    (
        "icons/dbeaver/database.svg",
        include_bytes!("../assets/icons/dbeaver/database.svg"),
    ),
    (
        "icons/dbeaver/schema.svg",
        include_bytes!("../assets/icons/dbeaver/schema.svg"),
    ),
    (
        "icons/dbeaver/schema_system.svg",
        include_bytes!("../assets/icons/dbeaver/schema_system.svg"),
    ),
    (
        "icons/dbeaver/folder.svg",
        include_bytes!("../assets/icons/dbeaver/folder.svg"),
    ),
    (
        "icons/dbeaver/folder_database.svg",
        include_bytes!("../assets/icons/dbeaver/folder_database.svg"),
    ),
    (
        "icons/dbeaver/folder_schema.svg",
        include_bytes!("../assets/icons/dbeaver/folder_schema.svg"),
    ),
    (
        "icons/dbeaver/folder_table.svg",
        include_bytes!("../assets/icons/dbeaver/folder_table.svg"),
    ),
    (
        "icons/dbeaver/folder_view.svg",
        include_bytes!("../assets/icons/dbeaver/folder_view.svg"),
    ),
    (
        "icons/dbeaver/folder_key.svg",
        include_bytes!("../assets/icons/dbeaver/folder_key.svg"),
    ),
    (
        "icons/dbeaver/folder_constraint.svg",
        include_bytes!("../assets/icons/dbeaver/folder_constraint.svg"),
    ),
    (
        "icons/dbeaver/folder_info.svg",
        include_bytes!("../assets/icons/dbeaver/folder_info.svg"),
    ),
    (
        "icons/dbeaver/folder_link.svg",
        include_bytes!("../assets/icons/dbeaver/folder_link.svg"),
    ),
    (
        "icons/dbeaver/table.svg",
        include_bytes!("../assets/icons/dbeaver/table.svg"),
    ),
    (
        "icons/dbeaver/table_external.svg",
        include_bytes!("../assets/icons/dbeaver/table_external.svg"),
    ),
    (
        "icons/dbeaver/partition.svg",
        include_bytes!("../assets/icons/dbeaver/partition.svg"),
    ),
    (
        "icons/dbeaver/view.svg",
        include_bytes!("../assets/icons/dbeaver/view.svg"),
    ),
    (
        "icons/dbeaver/view_shared.svg",
        include_bytes!("../assets/icons/dbeaver/view_shared.svg"),
    ),
    (
        "icons/dbeaver/column.svg",
        include_bytes!("../assets/icons/dbeaver/column.svg"),
    ),
    (
        "icons/dbeaver/columns.svg",
        include_bytes!("../assets/icons/dbeaver/columns.svg"),
    ),
    (
        "icons/dbeaver/attribute.svg",
        include_bytes!("../assets/icons/dbeaver/attribute.svg"),
    ),
    (
        "icons/dbeaver/key.svg",
        include_bytes!("../assets/icons/dbeaver/key.svg"),
    ),
    (
        "icons/dbeaver/unique_constraint.svg",
        include_bytes!("../assets/icons/dbeaver/unique_constraint.svg"),
    ),
    (
        "icons/dbeaver/constraint.svg",
        include_bytes!("../assets/icons/dbeaver/constraint.svg"),
    ),
    (
        "icons/dbeaver/foreign_key.svg",
        include_bytes!("../assets/icons/dbeaver/foreign_key.svg"),
    ),
    (
        "icons/dbeaver/foreign_key_column.svg",
        include_bytes!("../assets/icons/dbeaver/foreign_key_column.svg"),
    ),
    (
        "icons/dbeaver/index.svg",
        include_bytes!("../assets/icons/dbeaver/index.svg"),
    ),
    (
        "icons/dbeaver/sequence.svg",
        include_bytes!("../assets/icons/dbeaver/sequence.svg"),
    ),
    (
        "icons/dbeaver/function.svg",
        include_bytes!("../assets/icons/dbeaver/function.svg"),
    ),
    (
        "icons/dbeaver/procedure.svg",
        include_bytes!("../assets/icons/dbeaver/procedure.svg"),
    ),
    (
        "icons/dbeaver/trigger.svg",
        include_bytes!("../assets/icons/dbeaver/trigger.svg"),
    ),
    (
        "icons/dbeaver/package.svg",
        include_bytes!("../assets/icons/dbeaver/package.svg"),
    ),
    (
        "icons/dbeaver/synonym.svg",
        include_bytes!("../assets/icons/dbeaver/synonym.svg"),
    ),
    (
        "icons/dbeaver/reference.svg",
        include_bytes!("../assets/icons/dbeaver/reference.svg"),
    ),
    (
        "icons/dbeaver/server.svg",
        include_bytes!("../assets/icons/dbeaver/server.svg"),
    ),
    (
        "icons/dbeaver/user.svg",
        include_bytes!("../assets/icons/dbeaver/user.svg"),
    ),
    (
        "icons/dbeaver/tablespace.svg",
        include_bytes!("../assets/icons/dbeaver/tablespace.svg"),
    ),
    (
        "icons/dbeaver/data_type.svg",
        include_bytes!("../assets/icons/dbeaver/data_type.svg"),
    ),
    (
        "icons/dbeaver/types/abc.svg",
        include_bytes!("../assets/icons/dbeaver/types/abc.svg"),
    ),
    (
        "icons/dbeaver/types/any.svg",
        include_bytes!("../assets/icons/dbeaver/types/any.svg"),
    ),
    (
        "icons/dbeaver/types/array.svg",
        include_bytes!("../assets/icons/dbeaver/types/array.svg"),
    ),
    (
        "icons/dbeaver/types/binary.svg",
        include_bytes!("../assets/icons/dbeaver/types/binary.svg"),
    ),
    (
        "icons/dbeaver/types/boolean.svg",
        include_bytes!("../assets/icons/dbeaver/types/boolean.svg"),
    ),
    (
        "icons/dbeaver/types/datetime.svg",
        include_bytes!("../assets/icons/dbeaver/types/datetime.svg"),
    ),
    (
        "icons/dbeaver/types/document.svg",
        include_bytes!("../assets/icons/dbeaver/types/document.svg"),
    ),
    (
        "icons/dbeaver/types/image.svg",
        include_bytes!("../assets/icons/dbeaver/types/image.svg"),
    ),
    (
        "icons/dbeaver/types/json.svg",
        include_bytes!("../assets/icons/dbeaver/types/json.svg"),
    ),
    (
        "icons/dbeaver/types/lob.svg",
        include_bytes!("../assets/icons/dbeaver/types/lob.svg"),
    ),
    (
        "icons/dbeaver/types/number.svg",
        include_bytes!("../assets/icons/dbeaver/types/number.svg"),
    ),
    (
        "icons/dbeaver/types/object.svg",
        include_bytes!("../assets/icons/dbeaver/types/object.svg"),
    ),
    (
        "icons/dbeaver/types/reference.svg",
        include_bytes!("../assets/icons/dbeaver/types/reference.svg"),
    ),
    (
        "icons/dbeaver/types/rowid.svg",
        include_bytes!("../assets/icons/dbeaver/types/rowid.svg"),
    ),
    (
        "icons/dbeaver/types/string.svg",
        include_bytes!("../assets/icons/dbeaver/types/string.svg"),
    ),
    (
        "icons/dbeaver/types/struct.svg",
        include_bytes!("../assets/icons/dbeaver/types/struct.svg"),
    ),
    (
        "icons/dbeaver/types/sum.svg",
        include_bytes!("../assets/icons/dbeaver/types/sum.svg"),
    ),
    (
        "icons/dbeaver/types/text.svg",
        include_bytes!("../assets/icons/dbeaver/types/text.svg"),
    ),
    (
        "icons/dbeaver/types/unknown.svg",
        include_bytes!("../assets/icons/dbeaver/types/unknown.svg"),
    ),
    (
        "icons/dbeaver/types/uuid.svg",
        include_bytes!("../assets/icons/dbeaver/types/uuid.svg"),
    ),
    (
        "icons/dbeaver/types/xml.svg",
        include_bytes!("../assets/icons/dbeaver/types/xml.svg"),
    ),
];

fn dbeaver_icon(path: &str) -> Option<&'static [u8]> {
    DBEAVER_ICONS
        .iter()
        .find(|(name, _)| *name == path)
        .map(|(_, bytes)| *bytes)
}

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = dbeaver_icon(path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        let bytes: Option<&'static [u8]> = match path {
            "logo.png" => Some(include_bytes!("../assets/logo.png")),
            "icons/drivers/postgresql.png" => {
                Some(include_bytes!("../assets/icons/drivers/postgresql.png"))
            }
            "icons/drivers/mysql.png" => Some(include_bytes!("../assets/icons/drivers/mysql.png")),
            "icons/drivers/oracle.png" => {
                Some(include_bytes!("../assets/icons/drivers/oracle.png"))
            }
            "icons/drivers/sqlite.png" => {
                Some(include_bytes!("../assets/icons/drivers/sqlite.png"))
            }
            "icons/drivers/sqlserver.png" => {
                Some(include_bytes!("../assets/icons/drivers/sqlserver.png"))
            }
            "icons/drivers/redis.png" => Some(include_bytes!("../assets/icons/drivers/redis.png")),
            "icons/drivers/access.png" => {
                Some(include_bytes!("../assets/icons/drivers/access.png"))
            }
            "icons/drivers/odbc.png" => Some(include_bytes!("../assets/icons/drivers/odbc.png")),
            "icons/connection.svg" => Some(include_bytes!("../assets/icons/connection.svg")),
            "icons/new_connection.svg" => {
                Some(include_bytes!("../assets/icons/new_connection.svg"))
            }
            "icons/mysql.svg" => Some(include_bytes!("../assets/icons/mysql.svg")),
            "icons/mariadb.svg" => Some(include_bytes!("../assets/icons/mariadb.svg")),
            "icons/sqlite.svg" => Some(include_bytes!("../assets/icons/sqlite.svg")),
            "icons/sqlserver.svg" => Some(include_bytes!("../assets/icons/sqlserver.svg")),
            "icons/postgresql.svg" => Some(include_bytes!("../assets/icons/postgresql.svg")),
            "icons/oracle.svg" => Some(include_bytes!("../assets/icons/oracle.svg")),
            "icons/redis.svg" => Some(include_bytes!("../assets/icons/redis.svg")),
            "icons/access.svg" => Some(include_bytes!("../assets/icons/access.svg")),
            "icons/mongodb.svg" => Some(include_bytes!("../assets/icons/mongodb.svg")),
            "icons/database.svg" => Some(include_bytes!("../assets/icons/database.svg")),
            "icons/tables.svg" => Some(include_bytes!("../assets/icons/tables.svg")),
            "icons/design_table.svg" => Some(include_bytes!("../assets/icons/design_table.svg")),
            "icons/add_field.svg" => Some(include_bytes!("../assets/icons/add_field.svg")),
            "icons/insert_field.svg" => Some(include_bytes!("../assets/icons/insert_field.svg")),
            "icons/delete_field.svg" => Some(include_bytes!("../assets/icons/delete_field.svg")),
            "icons/primary_key.svg" => Some(include_bytes!("../assets/icons/primary_key.svg")),
            "icons/new_table.svg" => Some(include_bytes!("../assets/icons/new_table.svg")),
            "icons/delete_table.svg" => Some(include_bytes!("../assets/icons/delete_table.svg")),
            "icons/import.svg" => Some(include_bytes!("../assets/icons/import.svg")),
            "icons/export.svg" => Some(include_bytes!("../assets/icons/export.svg")),
            "icons/user.svg" => Some(include_bytes!("../assets/icons/user.svg")),
            "icons/users.svg" => Some(include_bytes!("../assets/icons/users.svg")),
            "icons/role.svg" => Some(include_bytes!("../assets/icons/role.svg")),
            "icons/views.svg" => Some(include_bytes!("../assets/icons/views.svg")),
            "icons/functions.svg" => Some(include_bytes!("../assets/icons/functions.svg")),
            "icons/function.svg" => Some(include_bytes!("../assets/icons/function.svg")),
            "icons/calc.svg" => Some(include_bytes!("../assets/icons/calc.svg")),
            "icons/record-view.svg" => Some(include_bytes!("../assets/icons/record-view.svg")),
            "icons/grouping.svg" => Some(include_bytes!("../assets/icons/grouping.svg")),
            "icons/percent.svg" => Some(include_bytes!("../assets/icons/percent.svg")),
            "icons/edit_columns.svg" => Some(include_bytes!("../assets/icons/edit_columns.svg")),
            "icons/copy.svg" => Some(include_bytes!("../assets/icons/copy.svg")),
            "icons/reference.svg" => Some(include_bytes!("../assets/icons/reference.svg")),
            "icons/link.svg" => Some(include_bytes!("../assets/icons/link.svg")),
            "icons/find/close.svg" => Some(include_bytes!("../assets/icons/find/close.svg")),
            "icons/find/open_replace.svg" => {
                Some(include_bytes!("../assets/icons/find/open_replace.svg"))
            }
            "icons/find/close_replace.svg" => {
                Some(include_bytes!("../assets/icons/find/close_replace.svg"))
            }
            "icons/find/find_next.svg" => {
                Some(include_bytes!("../assets/icons/find/find_next.svg"))
            }
            "icons/find/find_prev.svg" => {
                Some(include_bytes!("../assets/icons/find/find_prev.svg"))
            }
            "icons/find/match_case.svg" => {
                Some(include_bytes!("../assets/icons/find/match_case.svg"))
            }
            "icons/find/match_word.svg" => {
                Some(include_bytes!("../assets/icons/find/match_word.svg"))
            }
            "icons/find/march_regex.svg" => {
                Some(include_bytes!("../assets/icons/find/march_regex.svg"))
            }
            "icons/find/match_in_selection.svg" => Some(include_bytes!(
                "../assets/icons/find/match_in_selection.svg"
            )),
            "icons/find/filter.svg" => Some(include_bytes!("../assets/icons/find/filter.svg")),
            "icons/find/replace.svg" => Some(include_bytes!("../assets/icons/find/replace.svg")),
            "icons/find/replace_all.svg" => {
                Some(include_bytes!("../assets/icons/find/replace_all.svg"))
            }
            "icons/procedure.svg" => Some(include_bytes!("../assets/icons/procedure.svg")),
            "icons/view-detail.svg" => Some(include_bytes!("../assets/icons/view-detail.svg")),
            "icons/form.svg" => Some(include_bytes!("../assets/icons/form.svg")),
            "icons/view-grid.svg" => Some(include_bytes!("../assets/icons/view-grid.svg")),
            "icons/queries.svg" => Some(include_bytes!("../assets/icons/queries.svg")),
            "icons/bookmark.svg" => Some(include_bytes!("../assets/icons/bookmark.svg")),
            "icons/dashboard.svg" => Some(include_bytes!("../assets/icons/dashboard.svg")),
            "icons/new_query.svg" => Some(include_bytes!("../assets/icons/new_query.svg")),
            "icons/backups.svg" => Some(include_bytes!("../assets/icons/backups.svg")),
            "icons/events.svg" => Some(include_bytes!("../assets/icons/events.svg")),
            "icons/chevron-right.svg" => Some(include_bytes!("../assets/icons/chevron-right.svg")),
            "icons/chevron-down.svg" => Some(include_bytes!("../assets/icons/chevron-down.svg")),
            // DBeaver navigator overlays and filter-toolbar marks (copied verbatim).
            "icons/over_success.svg" => Some(include_bytes!("../assets/icons/over_success.svg")),
            "icons/over_error.svg" => Some(include_bytes!("../assets/icons/over_error.svg")),
            "icons/filter_all.svg" => Some(include_bytes!("../assets/icons/filter_all.svg")),
            "icons/filter_connected.svg" => {
                Some(include_bytes!("../assets/icons/filter_connected.svg"))
            }
            "icons/filter_connections.svg" => {
                Some(include_bytes!("../assets/icons/filter_connections.svg"))
            }
            "icons/filter_containers.svg" => {
                Some(include_bytes!("../assets/icons/filter_containers.svg"))
            }
            "icons/filter_objects.svg" => {
                Some(include_bytes!("../assets/icons/filter_objects.svg"))
            }
            "icons/arrow-up.svg" => Some(include_bytes!("../assets/icons/arrow-up.svg")),
            "icons/arrow-down.svg" => Some(include_bytes!("../assets/icons/arrow-down.svg")),
            "icons/update.svg" => Some(include_bytes!("../assets/icons/update.svg")),
            "icons/undo.svg" => Some(include_bytes!("../assets/icons/undo.svg")),
            "icons/sort-none.svg" => Some(include_bytes!("../assets/icons/sort-none.svg")),
            "icons/tab-prev.svg" => Some(include_bytes!("../assets/icons/tab-prev.svg")),
            "icons/tab-next.svg" => Some(include_bytes!("../assets/icons/tab-next.svg")),
            "icons/tab-list.svg" => Some(include_bytes!("../assets/icons/tab-list.svg")),
            "icons/warning.svg" => Some(include_bytes!("../assets/icons/warning.svg")),
            "icons/warning_mark.svg" => Some(include_bytes!("../assets/icons/warning_mark.svg")),
            "icons/circle-x.svg" => Some(include_bytes!("../assets/icons/circle-x.svg")),
            "icons/transaction.svg" => Some(include_bytes!("../assets/icons/transaction.svg")),
            "icons/text.svg" => Some(include_bytes!("../assets/icons/text.svg")),
            "icons/filter.svg" => Some(include_bytes!("../assets/icons/filter.svg")),
            "icons/field_filter.svg" => Some(include_bytes!("../assets/icons/field_filter.svg")),
            "icons/drag_handle.svg" => Some(include_bytes!("../assets/icons/drag_handle.svg")),
            "icons/sort.svg" => Some(include_bytes!("../assets/icons/sort.svg")),
            "icons/refresh.svg" => Some(include_bytes!("../assets/icons/refresh.svg")),
            "icons/locate.svg" => Some(include_bytes!("../assets/icons/locate.svg")),
            "icons/collapse-all.svg" => Some(include_bytes!("../assets/icons/collapse-all.svg")),
            "icons/stop.svg" => Some(include_bytes!("../assets/icons/stop.svg")),
            "icons/plus.svg" => Some(include_bytes!("../assets/icons/plus.svg")),
            "icons/minus.svg" => Some(include_bytes!("../assets/icons/minus.svg")),
            "icons/check.svg" => Some(include_bytes!("../assets/icons/check.svg")),
            "icons/checked.svg" => Some(include_bytes!("../assets/icons/checked.svg")),
            "icons/unchecked.svg" => Some(include_bytes!("../assets/icons/unchecked.svg")),
            "icons/checked_null.svg" => Some(include_bytes!("../assets/icons/checked_null.svg")),
            "icons/cross.svg" => Some(include_bytes!("../assets/icons/cross.svg")),
            "icons/first.svg" => Some(include_bytes!("../assets/icons/first.svg")),
            "icons/prev.svg" => Some(include_bytes!("../assets/icons/prev.svg")),
            "icons/next.svg" => Some(include_bytes!("../assets/icons/next.svg")),
            "icons/last.svg" => Some(include_bytes!("../assets/icons/last.svg")),
            "icons/resultset_first.svg" => {
                Some(include_bytes!("../assets/icons/resultset_first.svg"))
            }
            "icons/resultset_previous.svg" => {
                Some(include_bytes!("../assets/icons/resultset_previous.svg"))
            }
            "icons/resultset_next.svg" => {
                Some(include_bytes!("../assets/icons/resultset_next.svg"))
            }
            "icons/resultset_last.svg" => {
                Some(include_bytes!("../assets/icons/resultset_last.svg"))
            }
            "icons/resultset_fetch_page.svg" => {
                Some(include_bytes!("../assets/icons/resultset_fetch_page.svg"))
            }
            "icons/resultset_fetch_all.svg" => {
                Some(include_bytes!("../assets/icons/resultset_fetch_all.svg"))
            }
            "icons/row_add.svg" => Some(include_bytes!("../assets/icons/row_add.svg")),
            "icons/row_copy.svg" => Some(include_bytes!("../assets/icons/row_copy.svg")),
            "icons/row_delete.svg" => Some(include_bytes!("../assets/icons/row_delete.svg")),
            "icons/row_edit.svg" => Some(include_bytes!("../assets/icons/row_edit.svg")),
            "icons/configuration.svg" => Some(include_bytes!("../assets/icons/configuration.svg")),
            "icons/compile.svg" => Some(include_bytes!("../assets/icons/compile.svg")),
            "icons/sql_exec.svg" => Some(include_bytes!("../assets/icons/sql_exec.svg")),
            "icons/sql_exec_new.svg" => Some(include_bytes!("../assets/icons/sql_exec_new.svg")),
            "icons/sql_script_exec.svg" => {
                Some(include_bytes!("../assets/icons/sql_script_exec.svg"))
            }
            "icons/sql_script_exec_new.svg" => {
                Some(include_bytes!("../assets/icons/sql_script_exec_new.svg"))
            }
            "icons/sql_plan.svg" => Some(include_bytes!("../assets/icons/sql_plan.svg")),
            "icons/sql_cancel.svg" => Some(include_bytes!("../assets/icons/sql_cancel.svg")),
            "icons/page_data_grid.svg" => {
                Some(include_bytes!("../assets/icons/page_data_grid.svg"))
            }
            "icons/page_explain_plan.svg" => {
                Some(include_bytes!("../assets/icons/page_explain_plan.svg"))
            }
            "icons/page_output.svg" => Some(include_bytes!("../assets/icons/page_output.svg")),
            "icons/page_output_alert.svg" => {
                Some(include_bytes!("../assets/icons/page_output_alert.svg"))
            }
            "icons/page_error.svg" => Some(include_bytes!("../assets/icons/page_error.svg")),
            "icons/variable.svg" => Some(include_bytes!("../assets/icons/variable.svg")),
            "icons/toggle_outline.svg" => {
                Some(include_bytes!("../assets/icons/toggle_outline.svg"))
            }
            "icons/gear.svg" => Some(include_bytes!("../assets/icons/gear.svg")),
            "icons/settings.svg" => Some(include_bytes!("../assets/icons/settings.svg")),
            "icons/code.svg" => Some(include_bytes!("../assets/icons/code.svg")),
            "icons/keyboard.svg" => Some(include_bytes!("../assets/icons/keyboard.svg")),
            "icons/table.svg" => Some(include_bytes!("../assets/icons/table.svg")),
            "icons/info.svg" => Some(include_bytes!("../assets/icons/info.svg")),
            "icons/github.svg" => Some(include_bytes!("../assets/icons/github.svg")),
            "icons/sun.svg" => Some(include_bytes!("../assets/icons/sun.svg")),
            "icons/moon.svg" => Some(include_bytes!("../assets/icons/moon.svg")),
            "icons/monitor.svg" => Some(include_bytes!("../assets/icons/monitor.svg")),
            "icons/folder.svg" => Some(include_bytes!("../assets/icons/folder.svg")),
            "icons/search.svg" => Some(include_bytes!("../assets/icons/search.svg")),
            "icons/row_marker.svg" => Some(include_bytes!("../assets/icons/row_marker.svg")),
            "icons/save.svg" => Some(include_bytes!("../assets/icons/save.svg")),
            "icons/save_as.svg" => Some(include_bytes!("../assets/icons/save_as.svg")),
            "icons/load.svg" => Some(include_bytes!("../assets/icons/load.svg")),
            "icons/file.svg" => Some(include_bytes!("../assets/icons/file.svg")),
            "icons/pages.svg" => Some(include_bytes!("../assets/icons/pages.svg")),
            "icons/panel_value.svg" => Some(include_bytes!("../assets/icons/panel_value.svg")),
            "icons/format_sql.svg" => Some(include_bytes!("../assets/icons/format_sql.svg")),
            "icons/query_builder.svg" => Some(include_bytes!("../assets/icons/query_builder.svg")),
            "icons/explain.svg" => Some(include_bytes!("../assets/icons/explain.svg")),
            "icons/panel-left.svg" => Some(include_bytes!("../assets/icons/panel-left.svg")),
            "icons/panel-right.svg" => Some(include_bytes!("../assets/icons/panel-right.svg")),
            "icons/maximize.svg" => Some(include_bytes!("../assets/icons/maximize.svg")),
            "icons/restore.svg" => Some(include_bytes!("../assets/icons/restore.svg")),
            "icons/run.svg" => Some(include_bytes!("../assets/icons/run.svg")),
            "icons/activity.svg" => Some(include_bytes!("../assets/icons/activity.svg")),
            "icons/lock.svg" => Some(include_bytes!("../assets/icons/lock.svg")),
            "icons/sql_commit.svg" => Some(include_bytes!("../assets/icons/sql_commit.svg")),
            "icons/sql_rollback.svg" => Some(include_bytes!("../assets/icons/sql_rollback.svg")),
            "icons/txn_auto.svg" => Some(include_bytes!("../assets/icons/txn_auto.svg")),
            "icons/txn_log.svg" => Some(include_bytes!("../assets/icons/txn_log.svg")),
            "icons/sql_readonly.svg" => Some(include_bytes!("../assets/icons/sql_readonly.svg")),
            "icons/tree_unlocked.svg" => Some(include_bytes!("../assets/icons/tree_unlocked.svg")),
            "icons/script.svg" => Some(include_bytes!("../assets/icons/script.svg")),
            "icons/sql_script_recent.svg" => {
                Some(include_bytes!("../assets/icons/sql_script_recent.svg"))
            }
            "icons/sql_script_create.svg" => {
                Some(include_bytes!("../assets/icons/sql_script_create.svg"))
            }
            "icons/sql_console.svg" => Some(include_bytes!("../assets/icons/sql_console.svg")),
            "icons/zap.svg" => Some(include_bytes!("../assets/icons/zap.svg")),
            _ => None,
        };
        match bytes {
            Some(bytes) => Ok(Some(Cow::Borrowed(bytes))),
            None => gpui_kit::assets::Assets.load(path),
        }
    }

    fn list(&self, _path: &str) -> Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}
