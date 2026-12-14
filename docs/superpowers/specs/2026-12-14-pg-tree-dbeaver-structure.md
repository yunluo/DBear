# PostgreSQL 连接树对齐 DBeaver 26 结构 — 设计稿

日期:2026-12-14
状态:已确认(用户更正:管理器第三项为「锁管理器」,非职务管理器)
参考:原版 DBeaver 26.0.2 连接树截图(用户 2026-12-14 提供);`D:\Python_Work\ref\dbeaver` 源码

## 目标

把 DBear 的 PostgreSQL 连接子树对齐 DBeaver 的三段式结构(数据库 / 管理 / 系统信息),
其余引擎(MySQL、SQLite、Redis、Oracle、SQL Server、Access)本阶段保持现状。

## 目标结构(对照截图)

```
postgres-local                       (连接,现状)
├─ 数据库                             [新] 文件夹层
│  └─ postgres                       (数据库,现状,挪进文件夹)
│     ├─ 模式                         [新] 文件夹层,原内联 schema 行挪入
│     │  ├─ public                   (schema,现状,子分类不变:表/视图/函数/查询/备份)
│     │  └─ sales
│     ├─ 事件触发器                   [新] 只读目录列表
│     ├─ 扩展                         [新] 已安装扩展列表
│     ├─ 存储                         [新] 表空间列表
│     ├─ 系统信息                     [新] 该库的键值信息页
│     └─ 角色                         [新] → 复用现有「用户」管理页(pg_roles)
├─ 管理                               [新] 连接级文件夹
│  ├─ 会话管理器                      [新] pg_stat_activity 列表 + 取消/终止
│  └─ 锁管理器                        [新] pg_locks 关联 pg_stat_activity + 终止
└─ 系统信息                           [新] 连接级文件夹
   ├─ 访问方法                        [新] pg_am
   ├─ 编码                            [新] pg_encoding
   ├─ 排序规则                        [新] pg_collation
   ├─ 语言                            [新] pg_language
   └─ 可用的扩展                      [新] pg_available_extensions
```

不做:**作业**——DBeaver 的作业是它自己的任务调度器,DBear 没有调度器,没有可映射的
后端;留到以后做调度器时再补。

## 数据来源(全部只读目录查询)

| 节点 | 查询 |
|---|---|
| 事件触发器 | `SELECT evtname, evtevent, evtfunctag, evtenabled FROM pg_event_trigger` |
| 扩展 | `SELECT e.extname, e.extversion, n.nspname, d.description FROM pg_extension e JOIN pg_namespace n ON n.oid=e.extnamespace LEFT JOIN pg_description d ON d.objoid=e.oid AND d.classoid='pg_class'::regclass` |
| 存储 | `SELECT spcname, pg_get_userbyid(spcowner), pg_size_pretty(pg_tablespace_size(oid)) FROM pg_tablespace` |
| 系统信息(库) | `current_database()/current_schema()/version()/pg_encoding_to_char(encoding)/datconnlimit/pg_database_size()` 组成的键值行 |
| 角色 | 现有 `list_users`(pg 走 `pg_roles`) |
| 会话管理器 | `SELECT pid, usename, application_name, client_addr::text, state, wait_event_type, backend_start, query FROM pg_stat_activity WHERE pid <> pg_backend_pid()` |
| 取消/终止 | `pg_cancel_backend(pid)` / `pg_terminate_backend(pid)` |
| 锁管理器 | `SELECT l.pid, l.locktype, COALESCE(l.relation::regclass::text,''), l.mode, l.granted, COALESCE(a.usename,''), COALESCE(a.query,'') FROM pg_locks l LEFT JOIN pg_stat_activity a ON a.pid = l.pid WHERE a.datname = current_database() OR a.pid IS NULL`(2026-12-14 于 postgres-local 实测可用) |
| 访问方法 | `SELECT amname, amtype FROM pg_am ORDER BY 1` |
| 编码 | `SELECT DISTINCT pg_encoding_to_char(conforencoding) FROM pg_conversion ORDER BY 1`(pg_encoding 表在现代 PG 已不存在,实测改走 pg_conversion 推导,41 项) |
| 排序规则 | `SELECT collname, collprovider::text, collisdeterministic FROM pg_collation ORDER BY 1` |
| 语言 | `SELECT lanname, lanpltrusted FROM pg_language WHERE lanispl OR lanname IN ('sql','internal','c')` |
| 可用的扩展 | `SELECT name, default_version, installed_version FROM pg_available_extensions ORDER BY 1` |

## 驱动层改动(dbear-core + dbear-postgresql)

`Connection` trait 增加只读目录方法,默认返回 `Err(Error::Query("unsupported"))`,
只有 PostgreSQL 实现:

```rust
async fn list_catalog(&self, database: Option<&str>, catalog: CatalogKind)
    -> Result<CatalogList>;
async fn list_sessions(&self) -> Result<Vec<SessionInfo>>;
async fn cancel_session(&self, pid: u64) -> Result<()>;
async fn terminate_session(&self, pid: u64) -> Result<()>;
```

- `CatalogKind` 枚举:EventTriggers / Extensions / Tablespaces / AccessMethods /
  Encodings / Collations / Languages / AvailableExtensions / DatabaseInfo(键值)。
- `CatalogList` 为「列定义 + 行(CatalogCell=文本)」的通用结构,页面无需逐种建模。
- `SessionInfo { pid, user, application, client, state, wait_event, started, query }`。
- 取消/终止走连接自身的 pool(管理连接无需单独会话)。

## 树层改动(dbear-app/src/app/sidebar.rs)

1. **数据库文件夹层**:仅 schema 引擎(`DriverCapability::Schemas`)在连接节点下加
   `数据库` 文件夹行,原数据库行整体下移一层。文件夹展开状态存内存(与资源区根一致,
   重启复位为展开);`expanded_databases` 等持久化键不变(仍按连接 id → 数据库名)。
2. **模式文件夹层**:schema 引擎的数据库节点下,原内联 schema 行收进 `模式` 文件夹。
   `opened_schemas`、搜索匹配(`database.schema` 限定名)、会话恢复逻辑不动,只挪行。
3. **库级管理节点**:`数据库/{database}` 下新增 事件触发器/扩展/存储/系统信息/角色
   五个叶子行,仅 PostgreSQL(`driver == "postgresql"`)渲染。惰性:首次展开才发目录查询
   (沿用 `Loadable` 模式,挂在 `DatabaseNode` 的新字段 `catalog: BTreeMap<CatalogKind,
   Loadable<CatalogList>>`)。
4. **连接级 管理/系统信息 文件夹**:仅 PostgreSQL 连接渲染。会话管理器行打开会话页,
   锁管理器行打开锁列表页,其余行打开各自目录列表页;库级「角色」行打开现有用户管理页
   (选中该连接)。
5. **搜索**:目录行参与树搜索(名字匹配);文件夹层仅作为容器,不产生匹配行。
6. **id 方案**:沿用现有前缀风格新增 `dbfolder-{conn}`、`schemafolder-{conn}-{db}`、
   `catalog-{conn}-{db}-{kind}`、`admin-{conn}`、`sysinfo-{conn}`,不改动既有
   `conn-/group-/db-` 语义,激活路由在 `activate_tree_id` 各加一个分支。

## 页面层改动

- **通用目录列表页**(`app/catalog.rs`,新文件):`props_grid` 风格的只读表(表头 +
  行,自适应列),工具栏带 刷新;按 `CatalogKind` 提供列标题与排序。
- **会话管理器页**:同页复用,额外两列操作按钮(取消查询/终止连接),操作后刷新,
  二次确认用现有 DeleteConfirm 弹窗体系(新增 `CancelSession/TerminateSession` 变体)。
- **锁管理器页**:同页复用,行内附 终止连接 操作(复用 `terminate_session`,同样走
  确认弹窗)。
- **系统信息页**:键值两列(props_grid 复用)。
- 打开逻辑沿用管理页模式:点目录行 → 清 active_grid/active_query/active_design →
  切到该页并拉取数据;每连接每类缓存一份,刷新按钮重拉。

## 兼容性风险

- 层级 +2(数据库/模式文件夹):对象树搜索的类型跳转、书签打开(`select_table`)、
  会话恢复、拖拽等按 id/路径定位的地方需要逐一回归——集中在 `sidebar.rs` 的行构建与
  `activate_tree_id`、`select_parent_of`、typeahead。
- 展开持久化:`expanded_connections`/`expanded_databases` 键不变;文件夹层状态不持久化,
  重启后文件夹默认展开,保证老用户行为无感。
- 大目录(排序规则数千行):目录页用现有滚动虚拟化吗?props_grid 目前是全量渲染,
  pg_collation 可能上万行——首版先全量(与表属性页一致),若卡顿再把该页接入
  网格虚拟化(记录为已知项)。

## 分期

1. 驱动:trait 方法 + pg 实现 + 单测(mock/live 视情况)。
2. 树:两个文件夹层 + 库级五个叶子 + 连接级两个文件夹,含搜索/导航/激活路由回归。
3. 页面:目录列表页 + 会话管理器 + 系统信息键值页 + 取消/终止确认。
4. 六语言文案。
5. 实测(postgres-local:展开全结构、会话取消、大列表滚动)+ 回归书签/搜索/会话恢复。

## 明确不做(本阶段)

- 作业(DBeaver 调度器,无对应后端)。
- 其余引擎(MySQL/Oracle/MSSQL/SQLite/Redis/Access)的同构改造。
- 目录对象的 DDL 查看/编辑(只读)。
