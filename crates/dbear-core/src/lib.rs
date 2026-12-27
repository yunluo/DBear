pub mod capability;
pub mod descriptor;
pub mod dialect;
pub mod driver;
pub mod error;
pub mod model;
pub mod options;
pub mod output;
pub mod portable;
pub mod properties;
pub mod registry;
pub mod routine;
pub mod row_sql;
pub mod split;
pub mod temporal;
pub mod user;
pub mod view;

pub use capability::{DriverCapabilities, DriverCapability};
pub use descriptor::{
    AdvancedFields, AutoIncrementRule, ColumnLengthDefault, ColumnOnUpdateRule,
    ConnectionFieldChoice, ConnectionFieldKind, ConnectionFieldLabel, ConnectionFieldPlacement,
    ConnectionFieldSpec, ConnectionFormSpec, ConnectionHomePage, ConnectionPage,
    ConnectionStandardField, DefaultSuggestion, DesignerColumnOption, DesignerFieldColumn,
    DesignerIndexColumn, DesignerIndexKind, DesignerOptionField, DesignerTab, DriverDescriptor,
    DriverIconStyle, TableDesignerSpec, TriggerDefinition,
};
pub use descriptor::{format_member_list, is_member_list_type, is_numeric_type, parse_member_list};
pub use dialect::DriverDialect;
pub use driver::{
    Connection, DatabaseEditorSpec, DatabaseEditorTab, Driver, ScriptSession, UserEditorSpec,
    Watch, WatchEvent, WatchSpec,
};
pub use error::{Error, Result};
pub use model::{
    BackupObjectKind, CatalogKind, CatalogList, CellValue, CheckDef, CollectionDefinition,
    ColumnDef, ColumnInfo, ComplexField, ComplexType, ConnectionConfig, ConnectionProfile,
    DatabaseInfo, DatabaseOptions, DriverId, ExcludeDef, FilterCondition, FilterConjunction,
    FilterExpression, FilterGroup, FilterNode, FilterOperator, ForeignKeyDef, IndexColumnDef,
    IndexDef, LockInfo, MetadataHit, MetadataHitKind, MetadataSearch, ObjectCreate, ObjectDump,
    ObjectKind, ObjectNamespace, OptimizationForeignKeyStats, OptimizationIndexColumn,
    OptimizationIndexStats, OptimizationSnapshot, OptimizationTableStats, OracleCatalog,
    PageRequest, QueryResult, RowChanges, RowInsert, RowUpdate, RuleDef,
    SECRET_ODBC_CONNECTION_STRING, SECRET_REDIS_SENTINEL_PASSWORD, SECRET_WALLET_PASSWORD,
    SavedBackup, SavedBackupSelection, SavedQuery, SessionInfo, SortColumn, TableInfo,
    TableOptions, TablePage, TableSchema, TableStatus, TriggerDef, UniqueKeyDef,
    filter_is_effective, like_pattern, profile_secret_fields, reference_order,
    set_profile_secret_field, strip_odbc_password,
};
pub use model::{query_row_limit, set_query_row_limit};
pub use options::{
    ConnectionOptions, SqlSafetyMode, TlsMode, TlsOptions, TunnelAuth, TunnelKind, TunnelLayer,
};
pub use output::{OutputSeverity, ServerMessage};
pub use portable::{LogicalType, map_schema, map_table_name};
pub use properties::{
    PrivilegeAction, PropertyColumn, PropertyConstraint, PropertyDependency, PropertyForeignKey,
    PropertyIndex, PropertyIndexColumn, PropertyPartition, PropertyPolicy, PropertyRule,
    PropertyTrigger, TablePrivilege, TableProperties, TablePropertyChanges, TableStatistics,
};
pub use registry::{BuiltinDriverSource, DriverRegistry, DriverSource};
pub use routine::{RoutineDetails, RoutineEdit, RoutineInfo, RoutineKind};
pub use row_sql::{
    CellChange, RowChange, RowChangeKind, render_change_sql, render_literal, row_conflict_error,
};
pub use temporal::{
    OracleTemporalKind, TemporalValue, oracle_bind_expression, oracle_normalize_bind,
    oracle_temporal_kind, oracle_temporal_literal, parse_temporal,
};
pub use user::{
    AccountKind, DefaultObjectType, DefaultPrivilege, DefaultPrivilegeInfo, ObjectGrant,
    ObjectPrivilegeRow, PrivilegeCatalog, PrivilegeGroup, PrivilegeId, PrivilegeInfo,
    PrivilegePreset, PrivilegeScope, RoleMembership, SecurableClass, ServerSecurableGrant,
    UserAccount, UserDetails, UserEdit, UserEditSection, UserMapping,
};
pub use view::{ViewDetails, ViewEdit, ViewInfo};
