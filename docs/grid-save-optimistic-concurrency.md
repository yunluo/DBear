# 数据网格保存:真正单事务 + 乐观并发(P1-6)

> 状态:**已实现**(commit `d1a3320`,2026-12-27)。本文件是最初的调研稿,实施时的最终设计与本文草案的差异以下文「实现定稿」为准。
> DBeaver 部分出自本地 `ref/dbeaver` 源码(第一原则:机械翻译对齐),dbear 部分出自本仓源码。

## 1. 目标

1. **真正单事务**:一次「保存」(inserts + updates + deletes 全部暂存改动)要么全部成功提交,要么整体回滚——消除原来的「半提交」窗口(三阶段三次独立事务,`WriteStage` 手工补偿)。
2. **乐观并发**:保存时能感知行已被其他会话修改/删除,不再静默 0 行受影响。

## 2. 实现定稿(与调研草案的差异)

- **入口**:`Connection::apply_row_changes(database, table, &RowChanges)`(core `driver.rs`);`RowChanges { deletes, inserts, updates }` 按照调研结论采用 DBeaver `DBDResultSetDataUpdater#prepareStatements` 的顺序 **deletes → inserts → updates**(草案第 6.1 条建议被采纳),主键可在行间移动。`RowChanges` 定义在 core `model.rs`。
- **单事务**:每个 SQL 驱动在自己的 `run_row_changes`(或等价私有方法)里用一条池化连接开一个事务跑完全部三段:PostgreSQL/SQLite(sqlx)、MySQL(prepared 与文本协议两条路径都包事务;StarRocks 无事务,按序执行)、SQL Server(insert 原先不进事务的洞一并修掉)、Oracle(隐式事务,全部语句成功后一次 commit,`with_conn` 出错回滚)、ODBC(`SQL_ATTR_AUTOCOMMIT` 关闭失败时回退逐句 autocommit,注释注明非原子)。Redis 走 trait 默认实现按序前转。
- **乐观并发**:每条 `UPDATE`/`DELETE` 校验受影响行数,`== 0` 即 `row_conflict_error(kind)`(core `row_sql.rs`)——**硬冲突中止整批**(草案 6.2 的「不阻断、软警告」未采纳;路线图标题即「乐观并发」,DBeaver 26.x 只有零行软警告文案,此处超出 DBeaver,错误文案沿用其原文)。`> 1` 行与 DBeaver 一致不校验。
- **UI**:`flush_changes` 单次调用;`WriteStage` 半提交补偿删除;失败什么都不清(整批回滚,暂存原样保留供重试)。
- **每语句独立调用**(`update_rows`/`insert_rows`/`delete_rows`)保留为 trait 方法,全部改为委托给同一单事务实现(唯一语句形状来源);Redis 字符串键保存仍走 `update_rows`。
- **测试**:SQLite 端到端(sqlite `tests/sqlite.rs::apply_row_changes_is_atomic_and_locks_optimistically`):冲突 UPDATE 回滚之前的 INSERT、0 行 DELETE 冲突、第二会话并发删除后的过期 UPDATE 冲突;MySQL 手写线协议 fixture 适配事务(`BEGIN`/`COMMIT`,OK 包 `SERVER_STATUS_IN_TRANS`)。

## 3. DBeaver 规格依据(摘要)

- 顺序 deletes → inserts → updates(`DBDResultSetDataUpdater` :393-477)。
- WHERE 恒用行标识**原始值**(键列被改时用旧值;`ResultSetRow.changes` 存旧值),NULL → `IS NULL`。
- 行标识优先级:主键 → 唯一索引/约束 → ROWID 伪列 → 虚拟键(全列)(`DBExecUtils.getBestIdentifier`)。
- 失败:savepoint 回滚整批(事务模式);自动提交模式不回滚。
- 0 行受影响:仅状态栏警告 + 确认弹窗(`CONFIRM_RS_SAVE_ZERO_ROWS`,"The database reported 0 affected rows…")。
