# 数据网格保存:真正单事务 + 乐观并发(P1-6 调研)

> 状态:**调研文档,未实现**。对应路线图 P1(数据安全与性能)第 6 项「网格保存真正单事务 + 乐观并发」。
> 外部项目数据按 2026-12-27 通过 GitHub API 抓取的热度与 README/源码整理(星标会变动)。
> DBeaver 部分全部出自本地 `ref/dbeaver` 源码(第一原则:机械翻译对齐),dbear 部分全部出自本仓源码,路径行号以当前 main 为准。

---

## 1. 目标

1. **真正单事务**:一次「保存」(inserts + updates + deletes 全部暂存改动)要么全部成功提交,要么整体回滚——消除现在的「半提交」窗口。
2. **乐观并发**:保存时能感知行已被其他会话修改/删除(至少不再静默 0 行受影响),对齐 DBeaver 的冲突提示行为。

---

## 2. dbear 现状(源码证据)

### 2.1 保存路径:三阶段三次独立调用

`crates/dbear-app/src/app/grid_commit.rs`:

- `save_grid`(grid_commit.rs:67)→ 校验新增行必填列 → `collect_inserts/collect_updates/collect_deletes` → `flush_changes`(grid_commit.rs:284)。
- `flush_changes` 在后台 runtime 里按 **inserts → updates → deletes** 顺序调用三个独立方法(grid_commit.rs:314-337):

```rust
connection.insert_rows(&database, &table, &inserts).await.map_err(FlushError::Insert)?;
connection.update_rows(&database, &table, &updates).await.map_err(FlushError::Update)?;
connection.delete_rows(&database, &table, &deletes).await.map_err(FlushError::Delete)?;
```

- 失败时按 `WriteStage` **手工清除已提交阶段的暂存**来补偿(grid_commit.rs:356-372):update 阶段失败 → 清 inserts;delete 阶段失败 → 清 inserts + edits。注释原话「Clear the phases that already committed before the failure」。

**问题**:这是补偿而非回滚。update 阶段失败的瞬间,inserts 已经落库提交——事务边界在阶段之间断了。若应用在补偿前崩溃,数据库留下半批改动,且暂存已丢,用户无法重试或撤销。

### 2.2 驱动内部:每阶段一个独立事务

各驱动的 `update_rows` / `insert_rows` / `delete_rows` 内部都自己 `begin() … commit()`(阶段内多行原子):

| 驱动 | 证据 |
| --- | --- |
| PostgreSQL | `crates/dbear-postgresql/src/connection.rs:790`(update)、:839(insert)、delete 同构:`pool.begin()` … `transaction.commit()` |
| SQLite | `crates/dbear-sqlite/src/connection.rs:467/505/546` |
| MySQL | `crates/dbear-mysql/src/connection.rs:1172/1262/1343`(`connection.begin()`) |
| SQL Server | `crates/dbear-sqlserver/src/connection.rs:686/792`(`client.begin_transaction()`) |
| Oracle | `crates/dbear-oracle/src/connection.rs:877-908`(逐行 `execute` + `connection.commit()`) |
| ODBC / Redis | 各自实现,同样按阶段独立 |

即:**阶段内原子,阶段间不原子**——三个事务,不是一个事务。

### 2.3 乐观并发:完全缺失

- 行写入方法签名返回 `Result<()>`,**不统计 affected rows**:`query.execute(&mut *transaction).await?` 把 sqlx 的返回值直接丢弃(PostgreSQL `connection.rs:818-821` 等)。
- 后果:`UPDATE … WHERE 键=旧值` 命中 0 行(行已被别人删/改键)时**静默成功**,网格刷新后用户改动凭空消失,没有任何提示。
- WHERE 只有键列,不含旧值列 → 并发修改同一行时**最后写入获胜**,他人的列改动被无声覆盖。
- 键定位本身已做好:`row_keys`(grid_commit.rs:247)优先驱动行标识(Oracle `ROWID`、`state.row_keys`),回退主键,再回退全列。

---

## 3. DBeaver 26.x 实现(机械翻译依据)

### 3.1 管线总览

`ResultSetViewer`(plugins/org.jkiss.dbeaver.ui.editors.data/src/org/jkiss/dbeaver/ui/controls/resultset/ResultSetViewer.java):

```
applyChanges(monitor, settings)            ← :4803
  ├─ RESULT_SET_CONFIRM_BEFORE_SAVE / 连接类型 confirmDataChange
  │    → generateChangesReport() + SavePreviewDialog(保存前预览 SQL 报告)
  ├─ saveChanges()                          ← :4842
  │    ├─ createDataPersister()             ← :4961
  │    │    有删除或更新行时 persister.checkEntityIdentifiers() 先校验唯一键
  │    └─ executeChanges() → persister.prepareStatements() + persister.execute()
  │         → DataUpdaterJob(后台 job)      ← DataUpdaterJob.java:60
```

### 3.2 语句准备:`DBDResultSetDataUpdater`(model/…/data/resultset/DBDResultSetDataUpdater.java)

- `collectChanges`(:578):改动行按 `DBDRowIdentifier`(唯一键)分组;变更列必须能挂到唯一键上,否则保存直接失败——ResultSetPersister.java:565 `"Attribute … was changed but it hasn't associated unique key"`。
- **顺序:deletes → inserts → updates**(`executeStatements` :393/416/449)。注意与 dbear 相反(dbear 是 inserts→updates→deletes)。先删后插让「改键」场景(旧行删掉、新键插入)可以落在同一事务里。
- UPDATE(:119-161):SET=变更列,WHERE=键列;**键列自身被改时,WHERE 用旧值**(collectUpdateChanges 比对)。
- INSERT(:171-198):全部非虚拟列;自增列为 NULL 时 `setKeysRequired(true)` 回读生成键(KeyDataReceiver)。
- DELETE(:221-253):默认行标识符;驱动支持引用完整性且开启 `deleteCascade` 时级联(prepareDeleteCascade)。
- **批处理**:每阶段语句经 `DBSDataManipulator.deleteData/insertData/updateData` 拿到 `ExecuteBatch`,`batch.add(多行)` 后一次 `batch.execute(session)`(:400-440)——驱动层 JDBC batch,多行一次网络往返,而非逐行往返。

### 3.3 事务:会话事务状态 + savepoint + 智能提交(重点)

DBeaver 不硬编码 `BEGIN/COMMIT`,而是组合三层:

1. **记录会话事务状态**(:369-380):`this.autocommit = txnManager.isAutoCommit()`(ResultSetPersister 构造时先置 `autocommit = false` 占位)。
2. **手动事务 + savepoint 兜底**(:382-390, :480-489, :528-546):若非自动提交且驱动支持 savepoint → 保存开始前 `setSavepoint`;任一语句失败 → `rollbackChanges` 中 `txnManager.rollback(session, savepoint)` 回滚到保存起点(不吞掉用户事务里之前的操作);结束 `releaseSavepoint`。
3. **智能提交(Smart Commit)**(:340-347):`DBCSmartTransactionManager.isSmartAutoCommit()` 为真且底层处于自动提交时,保存前临时 `setAutoCommit(false)`——**整批写操作被包进一个事务**。之后由智能提交机制在适当时机提交并恢复自动提交(SQLQueryJob.java:597-614 同一机制,执行前切换、异常时立即恢复)。
   - 开关来源:`ModelPreferences.TRANSACTIONS_SMART_COMMIT`,回退到连接类型 `ConnectionType.isSmartCommit()`(DatabaseDataEditor.java:72-85);DBeaver 默认连接类型多数开启。
   - 智能提交失败语义:保存期间任一语句失败,由于已切手动模式,`rollbackChanges` 生效 → **整批回滚**。这就是 DBeaver「保存 = 单事务」的真实实现。

### 3.4 乐观并发:受影响行数探测(无版本列)

- `hasZeroRowChanges |= statistics.getRowsUpdated() == 0`(ResultSetPersister.java:492):每次批执行累积统计。
- 保存完成后(processReflectChanges :592-614):
  - 有 0 行受影响 → 状态栏警告 `controls_resultset_viewer_status_save_zero_rows` + `CONFIRM_RS_SAVE_ZERO_ROWS` 确认弹窗;
  - 无错误 → 状态栏「Inserted n, Deleted n, Updated n」。
- 失败时**保留暂存**(仅 `isAutoCommitEnabled() || error == null` 时才 `reflectChanges()` 推进基线,:581),用户修正后重试。
- **没有**版本列/时间戳/全列比对机制:UPDATE/DELETE 的 WHERE 只带键 → 行内容被并发修改时最后写入获胜,只有「键消失 → 0 行受影响」这条探测线。

### 3.5 保存后刷新

- `FEATURE_DATA_REFRESH_AFTER_UPDATE` 支持的驱动整页刷新(:4856-4865);否则按偏好 `RS_EDIT_REFRESH_AFTER_UPDATE` 只回读受影响行(persister.refreshInsertedRows)。

### 3.6 参考源码清单

| 文件 | 内容 |
| --- | --- |
| `plugins/org.jkiss.dbeaver.model/src/org/jkiss/dbeaver/model/data/resultset/DBDResultSetDataUpdater.java` | 保存引擎基类:语句准备、批执行、savepoint、回滚 |
| 同目录 `DataUpdaterJob.java` | 后台 job 包装 |
| 同目录 `DBCSmartTransactionManager.java` | 智能提交接口(isSmartAutoCommit) |
| 同目录 `ResultSetSaveSettings.java` | 保存设置:deleteCascade/deepCascade/useFullyQualifiedNames |
| `plugins/org.jkiss.dbeaver.ui.editors.data/src/org/jkiss/dbeaver/ui/controls/resultset/ResultSetPersister.java` | 结果集侧:变更收集、0 行受影响警告、完成回显 |
| 同目录 `ResultSetViewer.java`(:4803-4982) | applyChanges/saveChanges/createDataPersister 管线 |
| `plugins/org.jkiss.dbeaver.ui.editors.data/src/org/jkiss/dbeaver/ui/editors/data/DatabaseDataEditor.java`(:72) | 智能提交开关来源 |
| `plugins/org.jkiss.dbeaver.model/src/org/jkiss/dbeaver/model/exec/DBCTransactionManager.java` | setAutoCommit/commit/rollback/setSavepoint 接口 |

---

## 4. 同类开源工具对比(热度与实现,2026-12-27)

### 4.1 星标(GitHub API,2026-12-27)

| 项目 | 星标 | 语言/形态 | 备注 |
| --- | ---: | --- | --- |
| dbeaver/dbeaver | 52,823 | Java/RCP | 本仓第一原则参照 |
| beekeeper-studio/beekeeper-studio | 24,013 | Electron/Vue | MySQL/PG/SQLite/MSSQL/ClickHouse |
| vrana/adminer | 8,006 | PHP 单文件 | Web 管理工具 |
| phpmyadmin/phpmyadmin | 7,997 | PHP | MySQL/MariaDB 专用 |
| Sequel-Ace/Sequel-Ace | 7,574 | Objective-C | macOS MySQL 客户端 |
| dbgate/dbgate | 7,429 | Node.js | MySQL/PG/MSSQL/Mongo/SQLite |
| hibernate/hibernate-orm | 6,493 | Java ORM | 乐观锁(@Version)参照实现 |
| HeidiSQL/HeidiSQL | 6,368 | Delphi | Windows 多引擎客户端 |
| pgadmin-org/pgadmin4 | 3,985 | Python/Flask + React | PG 官方管理工具 |
| yisier/rustgrid | 1,075 | Rust/GPUI | dbear 的 fork 基线 |

### 4.2 实现机制小结

(待补:外部工具逐个确认保存 SQL 形态、事务边界、乐观并发处理。)

---

## 5. 乐观并发的技术路线

| 路线 | 机制 | 优点 | 代价 | 采用者 |
| --- | --- | --- | --- | --- |
| A. 受影响行数探测 | UPDATE/DELETE 后检查 affected rows == 0 → 警告「行已被删除或修改」 | 零表结构依赖、零额外开销;与 DBeaver 对齐 | 只能发现「键消失」,发现不了「同键内容被改」 | DBeaver |
| B. WHERE 全旧列比对 | WHERE 带全部列的旧值,0 行受影响 = 内容被并发修改过 | 能发现内容级冲突;无表结构要求 | 宽行/大字段(BLOB)不可比对、WHERE 巨长、浮点/时区相等性坑 | 各类 ORM 手写乐观更新 |
| C. 版本列 | 表加 `version`(或 updated_at)列,`SET version=+1 WHERE version=旧` | 判定精确、代价低 | 需要改表结构;导入导出/第三方工具兼容性 | Hibernate `@Version`(JPA 标准) |
| D. 引擎原生乐观锁原语 | PG `xmin`、SQL Server `rowversion`、Oracle `ORA_ROWSCN` 直接进 WHERE | 精确且零建列 | 每引擎一套;MySQL 无原生等价物(只能 A/B) | PG/SQLServer 生态工具 |

**建议**:A 必做(对齐 DBeaver、改动最小);D 作为 PG/SQLServer/Oracle 的增强档;B/C 不做(收益不抵复杂度,与 DBeaver 对齐优先)。

---

## 6. dbear 落地建议(草案,未排期)

1. **core 单事务入口**:`Connection` 增加(或改造)一个阶段聚合方法,如
   `async fn apply_changes(&self, database, table, inserts: &[RowInsert], updates: &[RowUpdate], deletes: &[Vec<...>]) -> Result<ChangeStats>`
   - 每驱动内部 **一个事务**(对 SQL Server/Oracle 无 BEGIN 语句的引擎用驱动事务对象/`SET IMPLICIT_TRANSACTIONS` 等价物;Redis/MongoDB 等无事务引擎保持现状按序执行,文档注明);
   - 顺序对齐 DBeaver:**deletes → inserts → updates**(改键场景落进同一事务);
   - 返回每阶段 affected rows(`ChangeStats { inserted, updated, deleted }`),替代现在被丢弃的 sqlx 结果;
   - 失败整体回滚;`flush_changes` 的 `WriteStage` 补偿逻辑(grid_commit.rs:356-372)随之删除。
2. **UI 乐观冲突提示**:任一阶段 affected rows == 预期行数的缺口 → 警告 toast/状态栏(对齐 DBeaver 的 zero-rows 警告),不阻断;消息指明「n 行已被删除或修改」。
3. **增强档(可选设置)**:PG(`xmin`)、SQL Server(`rowversion`)、Oracle(`ORA_ROWSCN`)在 update/delete WHERE 追加原语条件,冲突时报错并保留暂存;默认关闭。
4. **性能注意**:阶段内保持现有逐行 `execute`(驱动已在一个事务里);后续可升级驱动级批(一次往返多行),与单事务改造解耦,本轮不做。
5. **测试**:core 层每个驱动补「阶段失败整体回滚」单测(不能用真连库端到端 gpui 测试,见既有约束);app 层测 WriteStage 补偿删除后 `flush_changes` 的失败分支只报错不清暂存。

---

*文档生成于 2026-12-27;DBeaver 行号基于 `ref/dbeaver` HEAD(38bf9de7 附近);dbear 行号基于 main(ebef298)。*
