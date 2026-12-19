//! The 管理/系统信息 catalog pages opened from the connection tree's PostgreSQL nodes:
//! the session manager (会话管理器), the lock manager (锁管理器) and the read-only catalog
//! listings (事件触发器/扩展/存储/访问方法/编码/排序规则/语言/可用的扩展/库信息). The tree
//! rows themselves are static labels; a page's data loads lazily the first time it opens.

use super::*;

/// Which server view a catalog page shows. `List` covers the plain read-only listings; the
/// sessions and locks pages add per-row actions.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CatalogView {
    Sessions,
    Locks,
    List(CatalogKind),
}

impl CatalogView {
    /// The stable id used in tree row ids (`catalog-{conn}-{db}-{id}`).
    pub(super) fn id(self) -> &'static str {
        match self {
            CatalogView::Sessions => "sessions",
            CatalogView::Locks => "locks",
            CatalogView::List(kind) => catalog_kind_id(kind),
        }
    }

    fn label_key(self) -> &'static str {
        match self {
            CatalogView::Sessions => "catalog.sessions",
            CatalogView::Locks => "catalog.locks",
            CatalogView::List(kind) => catalog_kind_label_key(kind),
        }
    }

    pub(super) fn icon(self) -> &'static str {
        match self {
            CatalogView::Sessions => "icons/monitor.svg",
            CatalogView::Locks => "icons/lock.svg",
            CatalogView::List(kind) => catalog_kind_icon(kind),
        }
    }

    /// The label the tree row shows. The per-database 系统信息 leaf and the connection-level
    /// 系统信息 folder share the same label, as in DBeaver.
    pub(super) fn tree_label_key(self) -> &'static str {
        match self {
            CatalogView::List(CatalogKind::DatabaseInfo) => "catalog.folder.system",
            view => view.label_key(),
        }
    }

    pub(super) fn from_id(id: &str) -> Option<Self> {
        match id {
            "sessions" => return Some(CatalogView::Sessions),
            "locks" => return Some(CatalogView::Locks),
            _ => {}
        }
        catalog_kind_from_id(id).map(CatalogView::List)
    }

    /// The localized column headers of the view (plain listings only).
    fn columns(self) -> &'static [&'static str] {
        match self {
            CatalogView::List(kind) => catalog_kind_columns(kind),
            _ => &[],
        }
    }

    /// The relative cell widths of the view's columns (plain listings only).
    fn widths(self) -> &'static [f32] {
        match self {
            CatalogView::List(kind) => catalog_kind_widths(kind),
            _ => &[],
        }
    }
}

pub(super) fn catalog_kind_id(kind: CatalogKind) -> &'static str {
    match kind {
        CatalogKind::EventTriggers => "event-triggers",
        CatalogKind::Extensions => "extensions",
        CatalogKind::Tablespaces => "tablespaces",
        CatalogKind::AccessMethods => "access-methods",
        CatalogKind::Encodings => "encodings",
        CatalogKind::Collations => "collations",
        CatalogKind::Languages => "languages",
        CatalogKind::AvailableExtensions => "available-extensions",
        CatalogKind::DatabaseInfo => "database-info",
        CatalogKind::Oracle(kind) => oracle_catalog_id(kind),
    }
}

pub(super) fn catalog_kind_from_id(id: &str) -> Option<CatalogKind> {
    if let Some(kind) = oracle_catalog_from_id(id) {
        return Some(CatalogKind::Oracle(kind));
    }
    let kind = match id {
        "event-triggers" => CatalogKind::EventTriggers,
        "extensions" => CatalogKind::Extensions,
        "tablespaces" => CatalogKind::Tablespaces,
        "access-methods" => CatalogKind::AccessMethods,
        "encodings" => CatalogKind::Encodings,
        "collations" => CatalogKind::Collations,
        "languages" => CatalogKind::Languages,
        "available-extensions" => CatalogKind::AvailableExtensions,
        "database-info" => CatalogKind::DatabaseInfo,
        _ => return None,
    };
    Some(kind)
}

/// Stable tree/catalog page id suffix for one Oracle catalog folder.
pub(super) fn oracle_catalog_id(kind: OracleCatalog) -> &'static str {
    match kind {
        OracleCatalog::MaterializedViews => "oracle-materialized-views",
        OracleCatalog::Indexes => "oracle-indexes",
        OracleCatalog::Sequences => "oracle-sequences",
        OracleCatalog::Queues => "oracle-queues",
        OracleCatalog::Types => "oracle-types",
        OracleCatalog::Packages => "oracle-packages",
        OracleCatalog::Procedures => "oracle-procedures",
        OracleCatalog::Functions => "oracle-functions",
        OracleCatalog::Synonyms => "oracle-synonyms",
        OracleCatalog::SchemaTriggers => "oracle-schema-triggers",
        OracleCatalog::TableTriggers => "oracle-table-triggers",
        OracleCatalog::DatabaseLinks => "oracle-database-links",
        OracleCatalog::JavaClasses => "oracle-java-classes",
        OracleCatalog::Jobs => "oracle-jobs",
        OracleCatalog::SchedulerJobs => "oracle-scheduler-jobs",
        OracleCatalog::SchedulerPrograms => "oracle-scheduler-programs",
        OracleCatalog::RecycleBin => "oracle-recycle-bin",
        OracleCatalog::GlobalTypes => "oracle-global-types",
        OracleCatalog::PublicSynonyms => "oracle-public-synonyms",
        OracleCatalog::PublicDatabaseLinks => "oracle-public-database-links",
        OracleCatalog::UserRecycleBin => "oracle-user-recycle-bin",
        OracleCatalog::Tablespaces => "oracle-tablespaces",
        OracleCatalog::Users => "oracle-users",
        OracleCatalog::Roles => "oracle-roles",
        OracleCatalog::Profiles => "oracle-profiles",
    }
}

/// Reverse of [`oracle_catalog_id`].
pub(super) fn oracle_catalog_from_id(id: &str) -> Option<OracleCatalog> {
    let kind = match id {
        "oracle-materialized-views" => OracleCatalog::MaterializedViews,
        "oracle-indexes" => OracleCatalog::Indexes,
        "oracle-sequences" => OracleCatalog::Sequences,
        "oracle-queues" => OracleCatalog::Queues,
        "oracle-types" => OracleCatalog::Types,
        "oracle-packages" => OracleCatalog::Packages,
        "oracle-procedures" => OracleCatalog::Procedures,
        "oracle-functions" => OracleCatalog::Functions,
        "oracle-synonyms" => OracleCatalog::Synonyms,
        "oracle-schema-triggers" => OracleCatalog::SchemaTriggers,
        "oracle-table-triggers" => OracleCatalog::TableTriggers,
        "oracle-database-links" => OracleCatalog::DatabaseLinks,
        "oracle-java-classes" => OracleCatalog::JavaClasses,
        "oracle-jobs" => OracleCatalog::Jobs,
        "oracle-scheduler-jobs" => OracleCatalog::SchedulerJobs,
        "oracle-scheduler-programs" => OracleCatalog::SchedulerPrograms,
        "oracle-recycle-bin" => OracleCatalog::RecycleBin,
        "oracle-global-types" => OracleCatalog::GlobalTypes,
        "oracle-public-synonyms" => OracleCatalog::PublicSynonyms,
        "oracle-public-database-links" => OracleCatalog::PublicDatabaseLinks,
        "oracle-user-recycle-bin" => OracleCatalog::UserRecycleBin,
        "oracle-tablespaces" => OracleCatalog::Tablespaces,
        "oracle-users" => OracleCatalog::Users,
        "oracle-roles" => OracleCatalog::Roles,
        "oracle-profiles" => OracleCatalog::Profiles,
        _ => return None,
    };
    Some(kind)
}

/// The tree row's label key (also the page title's).
pub(super) fn catalog_kind_label_key(kind: CatalogKind) -> &'static str {
    match kind {
        CatalogKind::EventTriggers => "catalog.kind.event_triggers",
        CatalogKind::Extensions => "catalog.kind.extensions",
        CatalogKind::Tablespaces => "catalog.kind.tablespaces",
        CatalogKind::AccessMethods => "catalog.kind.access_methods",
        CatalogKind::Encodings => "catalog.kind.encodings",
        CatalogKind::Collations => "catalog.kind.collations",
        CatalogKind::Languages => "catalog.kind.languages",
        CatalogKind::AvailableExtensions => "catalog.kind.available_extensions",
        CatalogKind::DatabaseInfo => "catalog.kind.database_info",
        CatalogKind::Oracle(kind) => oracle_catalog_label_key(kind),
    }
}

pub(super) fn oracle_catalog_label_key(kind: OracleCatalog) -> &'static str {
    match kind {
        OracleCatalog::MaterializedViews => "catalog.oracle.materialized_views",
        OracleCatalog::Indexes => "catalog.oracle.indexes",
        OracleCatalog::Sequences => "catalog.oracle.sequences",
        OracleCatalog::Queues => "catalog.oracle.queues",
        OracleCatalog::Types => "catalog.oracle.types",
        OracleCatalog::Packages => "catalog.oracle.packages",
        OracleCatalog::Procedures => "catalog.oracle.procedures",
        OracleCatalog::Functions => "catalog.oracle.functions",
        OracleCatalog::Synonyms => "catalog.oracle.synonyms",
        OracleCatalog::SchemaTriggers => "catalog.oracle.schema_triggers",
        OracleCatalog::TableTriggers => "catalog.oracle.table_triggers",
        OracleCatalog::DatabaseLinks => "catalog.oracle.database_links",
        OracleCatalog::JavaClasses => "catalog.oracle.java_classes",
        OracleCatalog::Jobs => "catalog.oracle.jobs",
        OracleCatalog::SchedulerJobs => "catalog.oracle.scheduler_jobs",
        OracleCatalog::SchedulerPrograms => "catalog.oracle.scheduler_programs",
        OracleCatalog::RecycleBin => "catalog.oracle.recycle_bin",
        OracleCatalog::GlobalTypes => "catalog.oracle.global_types",
        OracleCatalog::PublicSynonyms => "catalog.oracle.public_synonyms",
        OracleCatalog::PublicDatabaseLinks => "catalog.oracle.public_database_links",
        OracleCatalog::UserRecycleBin => "catalog.oracle.user_recycle_bin",
        OracleCatalog::Tablespaces => "catalog.oracle.tablespaces",
        OracleCatalog::Users => "catalog.oracle.users",
        OracleCatalog::Roles => "catalog.oracle.roles",
        OracleCatalog::Profiles => "catalog.oracle.profiles",
    }
}

pub(super) fn catalog_kind_icon(kind: CatalogKind) -> &'static str {
    match kind {
        CatalogKind::EventTriggers => "icons/dbeaver/trigger.svg",
        CatalogKind::Extensions => "icons/dbeaver/package.svg",
        CatalogKind::Tablespaces => "icons/dbeaver/tablespace.svg",
        CatalogKind::AccessMethods => "icons/dbeaver/index.svg",
        CatalogKind::Encodings => "icons/text.svg",
        CatalogKind::Collations => "icons/sort.svg",
        CatalogKind::Languages => "icons/code.svg",
        CatalogKind::AvailableExtensions => "icons/dbeaver/package.svg",
        CatalogKind::DatabaseInfo => "icons/info.svg",
        CatalogKind::Oracle(kind) => oracle_catalog_icon(kind),
    }
}

fn oracle_catalog_icon(kind: OracleCatalog) -> &'static str {
    match kind {
        OracleCatalog::MaterializedViews => "icons/dbeaver/folder_view.svg",
        OracleCatalog::Indexes => "icons/dbeaver/index.svg",
        OracleCatalog::Sequences => "icons/dbeaver/sequence.svg",
        OracleCatalog::Queues => "icons/dbeaver/folder.svg",
        OracleCatalog::Types => "icons/dbeaver/data_type.svg",
        OracleCatalog::Packages => "icons/dbeaver/package.svg",
        OracleCatalog::Procedures => "icons/dbeaver/procedure.svg",
        OracleCatalog::Functions => "icons/dbeaver/function.svg",
        OracleCatalog::Synonyms => "icons/dbeaver/synonym.svg",
        OracleCatalog::SchemaTriggers | OracleCatalog::TableTriggers => "icons/dbeaver/trigger.svg",
        OracleCatalog::DatabaseLinks
        | OracleCatalog::PublicDatabaseLinks
        | OracleCatalog::UserRecycleBin
        | OracleCatalog::Jobs
        | OracleCatalog::SchedulerJobs
        | OracleCatalog::SchedulerPrograms
        | OracleCatalog::Profiles => "icons/dbeaver/folder.svg",
        OracleCatalog::JavaClasses => "icons/code.svg",
        OracleCatalog::RecycleBin => "icons/dbeaver/folder_info.svg",
        OracleCatalog::GlobalTypes => "icons/dbeaver/data_type.svg",
        OracleCatalog::PublicSynonyms => "icons/dbeaver/synonym.svg",
        OracleCatalog::Tablespaces => "icons/dbeaver/tablespace.svg",
        OracleCatalog::Users => "icons/dbeaver/user.svg",
        OracleCatalog::Roles => "icons/role.svg",
    }
}

/// The localized column headers of a listing, in row-cell order.
fn catalog_kind_columns(kind: CatalogKind) -> &'static [&'static str] {
    match kind {
        CatalogKind::EventTriggers => &[
            "catalog.col.name",
            "catalog.col.event",
            "catalog.col.enabled",
        ],
        CatalogKind::Extensions => &[
            "catalog.col.name",
            "catalog.col.version",
            "catalog.col.schema",
            "catalog.col.description",
        ],
        CatalogKind::Tablespaces => &["catalog.col.name", "catalog.col.owner", "catalog.col.size"],
        CatalogKind::AccessMethods => &["catalog.col.name", "catalog.col.type"],
        CatalogKind::Encodings => &["catalog.col.encoding"],
        CatalogKind::Collations => &["catalog.col.name", "catalog.col.provider"],
        CatalogKind::Languages => &["catalog.col.name", "catalog.col.trusted"],
        CatalogKind::AvailableExtensions => &[
            "catalog.col.name",
            "catalog.col.default_version",
            "catalog.col.installed",
        ],
        // The key/value page supplies its own two headers (键/值).
        CatalogKind::DatabaseInfo => &["catalog.col.key", "catalog.col.value"],
        CatalogKind::Oracle(kind) => oracle_catalog_columns(kind),
    }
}

fn oracle_catalog_columns(kind: OracleCatalog) -> &'static [&'static str] {
    match kind {
        OracleCatalog::MaterializedViews => &[
            "catalog.col.name",
            "catalog.col.refresh_mode",
            "catalog.col.refresh_method",
        ],
        OracleCatalog::Indexes => &[
            "catalog.col.name",
            "catalog.col.table",
            "catalog.col.unique",
            "catalog.col.type",
        ],
        OracleCatalog::Sequences => &[
            "catalog.col.name",
            "catalog.col.min",
            "catalog.col.max",
            "catalog.col.increment",
        ],
        OracleCatalog::Queues => &["catalog.col.name", "catalog.col.table", "catalog.col.type"],
        OracleCatalog::Types | OracleCatalog::GlobalTypes => {
            &["catalog.col.name", "catalog.col.type"]
        }
        OracleCatalog::Packages | OracleCatalog::Procedures | OracleCatalog::Functions => {
            &["catalog.col.name", "catalog.col.status"]
        }
        OracleCatalog::Synonyms | OracleCatalog::PublicSynonyms => {
            &["catalog.col.name", "catalog.col.owner", "catalog.col.table"]
        }
        OracleCatalog::SchemaTriggers => {
            &["catalog.col.name", "catalog.col.type", "catalog.col.status"]
        }
        OracleCatalog::TableTriggers => &[
            "catalog.col.name",
            "catalog.col.table",
            "catalog.col.status",
        ],
        OracleCatalog::DatabaseLinks | OracleCatalog::PublicDatabaseLinks => {
            &["catalog.col.name", "catalog.col.user", "catalog.col.host"]
        }
        OracleCatalog::JavaClasses => {
            &["catalog.col.name", "catalog.col.type", "catalog.col.status"]
        }
        OracleCatalog::Jobs => &["catalog.col.name", "catalog.col.user", "catalog.col.status"],
        OracleCatalog::SchedulerJobs => &[
            "catalog.col.name",
            "catalog.col.type",
            "catalog.col.enabled",
            "catalog.col.state",
        ],
        OracleCatalog::SchedulerPrograms => &[
            "catalog.col.name",
            "catalog.col.type",
            "catalog.col.enabled",
        ],
        OracleCatalog::RecycleBin | OracleCatalog::UserRecycleBin => &[
            "catalog.col.name",
            "catalog.col.original",
            "catalog.col.type",
            "catalog.col.dropped",
        ],
        OracleCatalog::Tablespaces => {
            &["catalog.col.name", "catalog.col.status", "catalog.col.type"]
        }
        OracleCatalog::Users => &[
            "catalog.col.name",
            "catalog.col.status",
            "catalog.col.tablespace",
            "catalog.col.profile",
        ],
        OracleCatalog::Roles | OracleCatalog::Profiles => &["catalog.col.name"],
    }
}

/// Relative cell widths of a listing's columns (`0.0` = stretch), matching `catalog_kind_columns`.
fn catalog_kind_widths(kind: CatalogKind) -> &'static [f32] {
    match kind {
        CatalogKind::EventTriggers => &[240.0, 160.0, 80.0],
        CatalogKind::Extensions => &[200.0, 110.0, 150.0, 0.0],
        CatalogKind::Tablespaces => &[220.0, 160.0, 0.0],
        CatalogKind::AccessMethods => &[240.0, 80.0],
        CatalogKind::Encodings => &[0.0],
        CatalogKind::Collations => &[280.0, 0.0],
        CatalogKind::Languages => &[240.0, 90.0],
        CatalogKind::AvailableExtensions => &[220.0, 130.0, 130.0],
        CatalogKind::DatabaseInfo => &[200.0, 0.0],
        CatalogKind::Oracle(kind) => oracle_catalog_widths(kind),
    }
}

fn oracle_catalog_widths(kind: OracleCatalog) -> &'static [f32] {
    match kind {
        OracleCatalog::MaterializedViews => &[240.0, 130.0, 130.0],
        OracleCatalog::Indexes => &[240.0, 200.0, 90.0, 140.0],
        OracleCatalog::Sequences => &[240.0, 100.0, 100.0, 100.0],
        OracleCatalog::Queues => &[240.0, 200.0, 140.0],
        OracleCatalog::Types | OracleCatalog::GlobalTypes => &[260.0, 140.0],
        OracleCatalog::Packages | OracleCatalog::Procedures | OracleCatalog::Functions => {
            &[260.0, 100.0]
        }
        OracleCatalog::Synonyms | OracleCatalog::PublicSynonyms => &[240.0, 160.0, 200.0],
        OracleCatalog::SchemaTriggers => &[240.0, 140.0, 90.0],
        OracleCatalog::TableTriggers => &[240.0, 200.0, 90.0],
        OracleCatalog::DatabaseLinks | OracleCatalog::PublicDatabaseLinks => &[240.0, 140.0, 0.0],
        OracleCatalog::JavaClasses => &[260.0, 110.0, 90.0],
        OracleCatalog::Jobs => &[100.0, 160.0, 90.0],
        OracleCatalog::SchedulerJobs => &[240.0, 130.0, 80.0, 100.0],
        OracleCatalog::SchedulerPrograms => &[240.0, 130.0, 80.0],
        OracleCatalog::RecycleBin | OracleCatalog::UserRecycleBin => &[220.0, 220.0, 110.0, 160.0],
        OracleCatalog::Tablespaces => &[240.0, 110.0, 140.0],
        OracleCatalog::Users => &[200.0, 130.0, 160.0, 160.0],
        OracleCatalog::Roles | OracleCatalog::Profiles => &[0.0],
    }
}

/// The state of the 管理/系统信息 page currently shown in the main area. `None` when no
/// catalog page is open (opening any object/tab hides it, like the dashboard page).
#[derive(Clone)]
pub(super) struct CatalogPageState {
    pub(super) connection: usize,
    /// The database a per-database listing is scoped to (`None` for connection-level views).
    pub(super) database: Option<String>,
    /// The schema a schema-scoped listing (Oracle's schema folders) is narrowed to.
    pub(super) schema: Option<String>,
    pub(super) view: CatalogView,
    pub(super) data: Loadable<CatalogData>,
}

/// The fetched payload behind one catalog page.
#[derive(Clone)]
pub(super) enum CatalogData {
    List(CatalogList),
    Sessions(Vec<SessionInfo>),
    Locks(Vec<LockInfo>),
}

impl AppView {
    /// Whether a tree folder row (数据库/模式/管理/系统信息) is expanded. Folders start collapsed
    /// and the set holds the ones the user opened; it is persisted in settings
    /// (`tree_folders_open`), so the next launch restores the tree as it was left.
    pub(super) fn tree_folder_open(&self, id: &str) -> bool {
        self.tree_folders_open.contains(id)
    }

    pub(super) fn toggle_tree_folder(&mut self, id: &str, cx: &mut Context<'_, Self>) {
        if !self.tree_folders_open.remove(id) {
            self.tree_folders_open.insert(id.to_string());
        }
        self.schedule_settings_save(cx);
        cx.notify();
    }

    /// Open one catalog view in the main area and fetch its data. Like the dashboard page, an
    /// open catalog page hides the object grid/query/design it replaced.
    pub(super) fn open_catalog_view(
        &mut self,
        connection: usize,
        database: Option<String>,
        schema: Option<String>,
        view: CatalogView,
        cx: &mut Context<'_, Self>,
    ) {
        self.active_grid = None;
        self.active_query = None;
        self.active_design = None;
        self.main_tab = MainTab::Tables;
        self.catalog_page = Some(CatalogPageState {
            connection,
            database: database.clone(),
            schema,
            view,
            data: Loadable::Loading,
        });
        self.fetch_catalog(cx);
        cx.notify();
    }

    /// Re-fetch the open catalog page's data (刷新 button, or after a session action).
    pub(super) fn refresh_catalog_page(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(page) = self.catalog_page.as_mut() {
            page.data = Loadable::Loading;
        }
        self.fetch_catalog(cx);
        cx.notify();
    }

    fn fetch_catalog(&mut self, cx: &mut Context<'_, Self>) {
        let Some(page) = self.catalog_page.as_ref() else {
            return;
        };
        let connection_index = page.connection;
        let database = page.database.clone();
        let schema = page.schema.clone();
        let view = page.view;
        let Some(connection) = self.connection_arc(connection_index) else {
            if let Some(page) = self.catalog_page.as_mut() {
                page.data = Loadable::Failed(t!("info.not_connected").to_string());
            }
            cx.notify();
            return;
        };
        let runtime = self.runtime.clone();
        let task_database = database.clone();
        let task_schema = schema.clone();
        cx.spawn(async move |this, cx| {
            let result = runtime
                .spawn(async move {
                    match view {
                        CatalogView::Sessions => {
                            connection.list_sessions().await.map(CatalogData::Sessions)
                        }
                        CatalogView::Locks => connection.list_locks().await.map(CatalogData::Locks),
                        CatalogView::List(kind) => {
                            if let Some(schema) = task_schema.as_deref() {
                                connection
                                    .list_schema_catalog(
                                        task_database.as_deref().unwrap_or_default(),
                                        schema,
                                        kind,
                                    )
                                    .await
                                    .map(CatalogData::List)
                            } else {
                                connection
                                    .list_catalog(task_database.as_deref(), kind)
                                    .await
                                    .map(CatalogData::List)
                            }
                        }
                    }
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                let Some(page) = app.catalog_page.as_mut() else {
                    return;
                };
                // Another open replaced this page while the fetch was in flight: drop the result.
                if page.connection != connection_index
                    || page.database != database
                    || page.schema != schema
                    || page.view != view
                {
                    return;
                }
                page.data = match result {
                    Ok(Ok(data)) => Loadable::Loaded(data),
                    Ok(Err(error)) => Loadable::Failed(error.to_string()),
                    Err(error) => Loadable::Failed(Error::other(error).to_string()),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Queue the confirm dialog for a session action; the actual signal runs from the confirm
    /// execution (see `DeleteConfirm::BackendAction`).
    pub(super) fn request_backend_action(
        &mut self,
        pid: u64,
        cancel: bool,
        cx: &mut Context<'_, Self>,
    ) {
        self.delete_confirm = Some(DeleteConfirm::BackendAction { pid, cancel });
        cx.notify();
    }

    /// Cancel or terminate one backend session from the sessions/locks page. The page refreshes
    /// afterwards, so the row disappears (or the failure shows as a toast).
    pub(super) fn catalog_backend_action(
        &mut self,
        pid: u64,
        cancel: bool,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(page) = self.catalog_page.as_ref() else {
            return;
        };
        let Some(connection) = self.connection_arc(page.connection) else {
            return;
        };
        let runtime = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let result = runtime
                .spawn(async move {
                    if cancel {
                        connection.cancel_session(pid).await
                    } else {
                        connection.terminate_session(pid).await
                    }
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                match result {
                    Ok(Ok(())) => {
                        let key = if cancel {
                            "catalog.toast.cancelled"
                        } else {
                            "catalog.toast.terminated"
                        };
                        app.toast(ToastKind::Success, t!(key).to_string(), cx);
                    }
                    Ok(Err(error)) => app.toast(ToastKind::Error, error.to_string(), cx),
                    Err(error) => app.toast(ToastKind::Error, Error::other(error).to_string(), cx),
                }
                app.refresh_catalog_page(cx);
            });
        })
        .detach();
    }

    /// The 库级「角色」row: open the existing 用户 management page bound to that connection by
    /// selecting the tree row it hangs under, so `users_connection_index` resolves to it.
    pub(super) fn open_catalog_roles(
        &mut self,
        connection: usize,
        database: usize,
        cx: &mut Context<'_, Self>,
    ) {
        let id = format!("catalog-{connection}-{database}-roles");
        self.tree_pane
            .update(cx, |tree, cx| tree.select_row(&id, cx));
        self.select_main_tab(MainTab::Users, cx);
        self.active_grid = None;
        self.active_query = None;
        self.active_design = None;
        cx.notify();
    }

    // ----- Rendering -------------------------------------------------------------------------

    /// The main-area page behind the tree's 管理/系统信息 nodes.
    pub(super) fn render_catalog_page(
        &self,
        _window: &Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let Some(page) = self.catalog_page.as_ref() else {
            return div().into_any_element();
        };
        let connection_name = self
            .connections
            .get(page.connection)
            .map(|node| node.profile.name.clone())
            .unwrap_or_default();
        let title = t!(page.view.tree_label_key()).to_string();

        let body: AnyElement = match &page.data {
            Loadable::Idle | Loadable::Loading => {
                tree_message(t!("common.loading").to_string(), 8.0, theme.text_muted)
                    .into_any_element()
            }
            Loadable::Failed(error) => {
                tree_message(error.clone(), 8.0, theme.danger).into_any_element()
            }
            Loadable::Loaded(data) => match data {
                CatalogData::List(list) => {
                    if page.view == CatalogView::List(CatalogKind::DatabaseInfo) {
                        Self::render_catalog_rows(
                            theme,
                            &["catalog.col.key", "catalog.col.value"],
                            &[200.0, 0.0],
                            &list.rows,
                            &|text| catalog_info_key_label(text),
                        )
                    } else {
                        Self::render_catalog_rows(
                            theme,
                            page.view.columns(),
                            page.view.widths(),
                            &list.rows,
                            &|text| text.to_string(),
                        )
                    }
                }
                CatalogData::Sessions(sessions) => Self::render_sessions_table(theme, sessions, cx),
                CatalogData::Locks(locks) => Self::render_locks_table(theme, locks, cx),
            },
        };

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .flex_none()
                    .h(px(40.0))
                    .px_3()
                    .border_b_1()
                    .border_color(rgb(theme.border))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(tree_img(page.view.icon()))
                            .child(div().font_weight(FontWeight::MEDIUM).child(title.clone())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(rgb(theme.text_muted))
                            .child({
                                let mut path = connection_name.clone();
                                if let Some(database) = page.database.as_ref() {
                                    path.push_str(" ▸ ");
                                    path.push_str(database);
                                }
                                if let Some(schema) = page.schema.as_ref() {
                                    path.push_str(" ▸ ");
                                    path.push_str(schema);
                                }
                                path
                            }),
                    )
                    .child(ui::button(
                        "catalog-refresh",
                        t!("catalog.action.refresh").to_string(),
                        ui::ButtonKind::Normal,
                        theme,
                        cx.listener(|this, _event, _window, cx| {
                            this.refresh_catalog_page(cx);
                        }),
                    )),
            )
            .child(body)
            .into_any_element()
    }

    fn render_catalog_rows(
        theme: Theme,
        column_keys: &[&'static str],
        widths: &[f32],
        rows: &[Vec<String>],
        translate_cell: &dyn Fn(&str) -> String,
    ) -> AnyElement {
        let mut page = div()
            .id("catalog-rows")
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_y_scroll()
            .overflow_x_scroll()
            .text_size(px(12.0));
        page = page.child(Self::catalog_header_row(theme, column_keys, widths));
        if rows.is_empty() {
            return page
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .py_8()
                        .text_color(rgb(theme.text_muted))
                        .child(t!("grid.no_rows").to_string()),
                )
                .into_any_element();
        }
        for row in rows {
            let mut row_element = div()
                .flex()
                .flex_row()
                .flex_none()
                .h(px(24.0))
                .items_center()
                .border_b_1()
                .border_color(rgb(theme.grid_line))
                .hover(move |style| style.bg(rgb(theme.tree_hover_bg)));
            for (index, width) in widths.iter().enumerate() {
                let text = row
                    .get(index)
                    .map(|text| translate_cell(text))
                    .unwrap_or_default();
                row_element = row_element.child(catalog_cell(text, *width, index != 0));
            }
            page = page.child(row_element);
        }
        page.into_any_element()
    }

    fn catalog_header_row(theme: Theme, column_keys: &[&'static str], widths: &[f32]) -> Div {
        let mut header = div()
            .flex()
            .flex_row()
            .flex_none()
            .h(px(26.0))
            .items_center()
            .bg(rgb(theme.header_bg))
            .text_color(rgb(theme.text_muted))
            .border_b_1()
            .border_color(rgb(theme.border));
        for (index, key) in column_keys.iter().enumerate() {
            let width = widths.get(index).copied().unwrap_or(0.0);
            header = header.child(
                catalog_cell_width(width)
                    .text_size(px(11.5))
                    .child(t!(*key).to_string()),
            );
        }
        header
    }

    /// The 会话管理器 table: one row per other backend, with 取消查询/终止连接 actions.
    fn render_sessions_table(
        theme: Theme,
        sessions: &[SessionInfo],
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let column_keys: &[&'static str] = &[
            "catalog.col.pid",
            "catalog.col.user",
            "catalog.col.application",
            "catalog.col.client",
            "catalog.col.state",
            "catalog.col.wait",
            "catalog.col.started",
            "catalog.col.query",
        ];
        let widths = [70.0, 100.0, 170.0, 120.0, 80.0, 80.0, 150.0, 0.0];
        let mut page = div()
            .id("catalog-sessions")
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_y_scroll()
            .overflow_x_scroll()
            .text_size(px(12.0));
        page = page.child(Self::catalog_header_row(theme, column_keys, &widths));
        if sessions.is_empty() {
            return page
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .py_8()
                        .text_color(rgb(theme.text_muted))
                        .child(t!("catalog.no_sessions").to_string()),
                )
                .into_any_element();
        }
        for session in sessions {
            let mut row = div()
                .flex()
                .flex_row()
                .flex_none()
                .h(px(26.0))
                .items_center()
                .border_b_1()
                .border_color(rgb(theme.grid_line))
                .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                .child(catalog_cell(session.pid.to_string(), widths[0], false))
                .child(catalog_cell(session.user.clone(), widths[1], true))
                .child(catalog_cell(session.application.clone(), widths[2], true))
                .child(catalog_cell(session.client.clone(), widths[3], true))
                .child(catalog_cell(
                    catalog_state_label(&session.state),
                    widths[4],
                    true,
                ))
                .child(catalog_cell(session.wait_event.clone(), widths[5], true))
                .child(catalog_cell(session.started.clone(), widths[6], true));
            row = row.child(
                catalog_cell_width(widths[7])
                    .truncate()
                    .when(session.query.is_empty(), |cell| {
                        cell.text_color(rgb(theme.text_muted))
                    })
                    .child(session.query.clone()),
            );
            let pid = session.pid;
            let weak = cx.weak_entity();
            let cancel_weak = weak.clone();
            row = row.child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .when(session.state == "active", |actions| {
                        actions.child(ui::popup_button(
                            SharedString::from(format!("session-cancel-{pid}")),
                            t!("catalog.action.cancel_query").to_string(),
                            false,
                            theme,
                            move |_event, _window, app| {
                                let _ = cancel_weak.update(app, |this, cx| {
                                    this.request_backend_action(pid, true, cx);
                                });
                            },
                        ))
                    })
                    .child(ui::popup_button(
                        SharedString::from(format!("session-kill-{pid}")),
                        t!("catalog.action.terminate").to_string(),
                        false,
                        theme,
                        move |_event, _window, app| {
                            let _ = weak.update(app, |this, cx| {
                                this.request_backend_action(pid, false, cx);
                            });
                        },
                    )),
            );
            page = page.child(row);
        }
        page.into_any_element()
    }

    /// The 锁管理器 table: one row per lock, waiters first, with a 终止连接 action.
    fn render_locks_table(
        theme: Theme,
        locks: &[LockInfo],
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let column_keys: &[&'static str] = &[
            "catalog.col.pid",
            "catalog.col.lock_type",
            "catalog.col.target",
            "catalog.col.mode",
            "catalog.col.granted",
            "catalog.col.user",
            "catalog.col.query",
        ];
        let widths = [70.0, 110.0, 220.0, 150.0, 90.0, 100.0, 0.0];
        let _ = cx;
        let mut page = div()
            .id("catalog-locks")
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_y_scroll()
            .overflow_x_scroll()
            .text_size(px(12.0));
        page = page.child(Self::catalog_header_row(theme, column_keys, &widths));
        if locks.is_empty() {
            return page
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .py_8()
                        .text_color(rgb(theme.text_muted))
                        .child(t!("catalog.no_locks").to_string()),
                )
                .into_any_element();
        }
        for lock in locks {
            let mut row = div()
                .flex()
                .flex_row()
                .flex_none()
                .h(px(26.0))
                .items_center()
                .border_b_1()
                .border_color(rgb(theme.grid_line))
                .hover(move |style| style.bg(rgb(theme.tree_hover_bg)))
                .child(catalog_cell(lock.pid.to_string(), widths[0], false))
                .child(catalog_cell(lock.lock_type.clone(), widths[1], true))
                .child(catalog_cell(lock.target.clone(), widths[2], true))
                .child(catalog_cell(lock.mode.clone(), widths[3], true))
                .child(catalog_cell(
                    t!(if lock.granted {
                        "catalog.granted.held"
                    } else {
                        "catalog.granted.waiting"
                    })
                    .to_string(),
                    widths[4],
                    true,
                ))
                .child(catalog_cell(lock.user.clone(), widths[5], true));
            row = row.child(
                catalog_cell_width(widths[6])
                    .truncate()
                    .when(lock.query.is_empty(), |cell| {
                        cell.text_color(rgb(theme.text_muted))
                    })
                    .child(lock.query.clone()),
            );
            let pid = lock.pid;
            let weak = cx.weak_entity();
            row = row.child(div().flex().flex_none().items_center().px_2().child(
                ui::popup_button(
                    SharedString::from(format!("lock-kill-{pid}")),
                    t!("catalog.action.terminate").to_string(),
                    false,
                    theme,
                    move |_event, _window, app| {
                        let _ = weak.update(app, |this, cx| {
                            this.request_backend_action(pid, false, cx);
                        });
                    },
                ),
            ));
            page = page.child(row);
        }
        page.into_any_element()
    }
}

/// One fixed-width (or stretching) grid cell of a catalog page.
fn catalog_cell(text: String, width: f32, muted: bool) -> impl IntoElement {
    catalog_cell_width(width)
        .truncate()
        .when(muted, |cell| cell.opacity(0.75))
        .child(text)
}

fn catalog_cell_width(width: f32) -> Div {
    if width > 0.0 {
        div().flex_none().w(px(width)).px_2()
    } else {
        div().flex_1().min_w(px(0.0)).px_2()
    }
}

/// The key column of the per-database 系统信息 page: known keys localize, unknown pass through.
fn catalog_info_key_label(key: &str) -> String {
    let localized = match key {
        "Version" => "catalog.info.version",
        "ServerEncoding" => "catalog.info.server_encoding",
        "Collation" => "catalog.info.collation",
        "Size" => "catalog.info.size",
        "Owner" => "catalog.info.owner",
        "AllowConnection" => "catalog.info.allow_connection",
        "ConnectionLimit" => "catalog.info.connection_limit",
        _ => return key.to_string(),
    };
    t!(localized).to_string()
}

/// The session-state column: the engine's English states localize, unknown ones pass through.
fn catalog_state_label(state: &str) -> String {
    let localized = match state {
        "active" => "catalog.state.active",
        "idle" => "catalog.state.idle",
        "idle in transaction" => "catalog.state.idle_in_transaction",
        "idle in transaction (aborted)" => "catalog.state.idle_aborted",
        "fastpath function call" => "catalog.state.fastpath",
        "disabled" => "catalog.state.disabled",
        _ => return state.to_string(),
    };
    t!(localized).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORACLE_CATALOGS: [OracleCatalog; 25] = [
        OracleCatalog::MaterializedViews,
        OracleCatalog::Indexes,
        OracleCatalog::Sequences,
        OracleCatalog::Queues,
        OracleCatalog::Types,
        OracleCatalog::Packages,
        OracleCatalog::Procedures,
        OracleCatalog::Functions,
        OracleCatalog::Synonyms,
        OracleCatalog::SchemaTriggers,
        OracleCatalog::TableTriggers,
        OracleCatalog::DatabaseLinks,
        OracleCatalog::JavaClasses,
        OracleCatalog::Jobs,
        OracleCatalog::SchedulerJobs,
        OracleCatalog::SchedulerPrograms,
        OracleCatalog::RecycleBin,
        OracleCatalog::GlobalTypes,
        OracleCatalog::PublicSynonyms,
        OracleCatalog::PublicDatabaseLinks,
        OracleCatalog::UserRecycleBin,
        OracleCatalog::Tablespaces,
        OracleCatalog::Users,
        OracleCatalog::Roles,
        OracleCatalog::Profiles,
    ];

    #[test]
    fn oracle_catalog_ids_icons_and_columns_are_consistent() {
        for kind in ORACLE_CATALOGS {
            let catalog = CatalogKind::Oracle(kind);
            let id = catalog_kind_id(catalog);
            assert_eq!(oracle_catalog_from_id(id), Some(kind), "{kind:?}");
            assert_eq!(catalog_kind_from_id(id), Some(catalog), "{kind:?}");
            assert_eq!(
                catalog_kind_columns(catalog).len(),
                catalog_kind_widths(catalog).len(),
                "{kind:?}: columns and widths disagree"
            );
            assert!(!catalog_kind_label_key(catalog).is_empty());
            assert!(!catalog_kind_icon(catalog).is_empty());
            assert_eq!(
                CatalogView::List(catalog).tree_label_key(),
                catalog_kind_label_key(catalog)
            );
        }
    }
}
