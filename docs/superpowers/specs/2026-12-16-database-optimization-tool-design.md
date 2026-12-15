# 数据库优化工具设计稿（PostgreSQL 先行）

> 2026-12-16，用户确认「体检 + 一键优化」形态、PostgreSQL 先行、仅数据库右键弹出对话框。
> 对齐 DBeaver 的维护任务（Analyze/Optimize/Vacuum）并扩展为库级体检面板。

## 目标

数据库右键「数据库优化…」打开模态对话框，扫描当前 PostgreSQL 数据库的全部用户模式，
列出表膨胀/维护、统计信息、索引健康、表规模与扫描行为四类问题，给出指标依据与建议 SQL；
勾选后确认执行安全的维护操作（VACUUM / VACUUM FULL / ANALYZE / REINDEX），或生成 SQL 到新查询页签。

首版只支持 PostgreSQL；其他引擎数据库右键不显示入口。不改变既有 SQL 安全检查、备份、
运行 SQL 文件等流程。

## 架构

采用「驱动返回体检快照 + 应用层纯函数分析」：

1. `dbear-core/src/model.rs`：新增 `OptimizationSnapshot` 及表/索引/外键快照结构；
   `Connection` 增加默认返回“不支持”的 `optimization_snapshot(database)` 方法。
2. `dbear-postgresql/src/connection.rs`：用当前数据库的连接池查询系统视图返回原始指标
   （不改 `dbear-core` 的依赖边界，SQL 留在驱动层）：
   - 表：`pg_class`/`pg_namespace`/`pg_stat_user_tables` + `pg_total_relation_size` 等；
   - 索引：`pg_index`/`pg_class`/`pg_am`/`pg_stat_user_indexes`/`pg_constraint` + 键列数组；
   - 外键：`pg_constraint`（`contype='f'`）+ 列数组；
   - 数据库统计重置时间：`pg_stat_database.stats_reset`。
   - 排除 `pg_%` 系统模式与 `information_schema`；表包含普通表/分区父表（`relkind IN ('r','p')`）。
3. `dbear-app/src/app/optimize.rs`：
   - 纯函数 `analyze_snapshot` 生成 findings（可在无数据库环境下单测）；
   - 对话框状态 `OptimizeDialog` 与异步扫描/执行流程；
   - 标识符转义（`"` 双写）与建议 SQL 生成。
4. `dbear-app/src/app/dialogs.rs`：新增 `DialogKind::Optimize`，在 `sync_dialog` 中渲染；
   `widgets.rs` 数据库右键菜单加入口。

## rule 与内置阈值

每条 finding 展示对象、指标/判定依据、建议 SQL、是否可执行、是否默认勾选。

| 类别 | 规则 | 条件 | 建议 SQL | 默认 |
| --- | --- | --- | --- | --- |
| 表膨胀与维护 | 死元组偏多 | `dead_tuples >= 1000` 且死元组占 `(live+dead)` ≥10% | `VACUUM "s"."t"` | 勾选 |
| 表膨胀与维护 | 严重膨胀 | `dead_tuples >= 10000` 且占比 ≥30%（替代普通 VACUUM） | `VACUUM (FULL, ANALYZE) "s"."t"`（红色锁表警示；带 ANALYZE 刷新统计） | 不勾 |
| 统计信息 | 统计信息过期/从未分析 | `n_mod_since_analyze >= 1000` 且 ≥ 活+死元组 10%，或表有数据（活+死 ≥100）且从未 analyze/autoanalyze | `ANALYZE "s"."t"` | 勾选 |
| 索引健康 | 无效索引 | `indisvalid=false` 或 `indisready=false` | `REINDEX INDEX "s"."idx"` | 勾选 |
| 索引健康 | 未使用索引 | `idx_scan=0` 且索引 ≥1MB，非主键/唯一/约束索引，且索引有效 | `DROP INDEX "s"."idx"`（仅建议） | 不勾 |
| 索引健康 | 重复索引 | 同表、同访问方法、同有序键列/INCLUDE/谓词，非表达式索引；保留主键>唯一/约束>首个，其余标记 | `DROP INDEX "s"."idx"`（仅建议） | 不勾 |
| 索引健康 | 外键缺索引 | 外键列为引用表上无“有效非部分索引的前缀键列”匹配 | `CREATE INDEX ON "s"."t" ("a", "b")`（仅建议） | 不勾 |
| 表规模与扫描行为 | 大表顺序扫描偏多 | 表大小 ≥10MB，`seq_scan >= 100` 且 `seq_scan > idx_scan * 2` | 无 SQL（提示检查查询条件/索引） | 不可执行 |

「仅建议」项不参与「执行选中」，但可勾选后随「生成 SQL」写入新查询页签。

## UI 与交互

- 仅 PostgreSQL 数据库右键显示「数据库优化…」；对话框绑定该连接/数据库，约 960px 宽。
- 顶部：模式筛选（「全部」+ 各 schema chip，默认全选，客户端过滤）；
  「重新体检」按钮；概览行（表/索引总数、总大小、发现项数）。
- 结果按四类分区，每项一行：复选框、级别徽标（高/警告/提示/仅建议）、对象名、指标依据、
  等宽建议 SQL；严重膨胀的 VACUUM FULL 红色警示。
- 打开对话框自动开始体检（异步，显示扫描中状态；可取消/关闭）。
- 「执行选中」：仅执行勾选的可执行项；先进入对话框内确认步骤，列出全部 SQL（带锁表提醒）；
  确认后顺序执行，显示 i/N 进度与逐条日志，可取消（当前语句结束后停止）；
  失败继续执行其余项并逐条记录，结束后汇总成功/失败/耗时，并自动重新体检刷新结果。
- 「生成 SQL」：把勾选的、带 SQL 的 finding 写入新查询页签（绑定连接与数据库）。
- 工具生成的维护 SQL 直接由驱动执行，不经过 SQL 安全检查；确认步骤作为把关。
- 错误（权限不足、连接断开、扫描失败）在对话框内显示。

## 验证

- `dbear-app` 单测：阈值边界、重复索引、外键缺失前缀匹配、标识符转义、默认勾选/可执行过滤、
  SQL 生成顺序、模式过滤。
- `dbear-postgresql`：查询可编译并通过现有测试；PG18 实机造探针验证快照与 UI 全流程
  （死元组、重复/未使用/无效索引、缺失 FK 索引、ANALYZE/VACUUM/REINDEX 执行、模式筛选、
  生成 SQL、失败继续），完成后清理探针对象。
- 中英文 locale key 保持一致；`cargo fmt` 后还原噪音文件；更新对齐表并 commit+push；
  release 构建后报告 `dist\DBear.exe` 大小/SHA256。

## 已知限制

- 仅 PostgreSQL；无 pgstattuple 等扩展依赖，膨胀判定基于死元组统计估算。
- 未使用索引依赖 `idx_scan=0` 与大小阈值，历史统计重置后可能有误报；仅生成建议，不自动 DROP。
- 重复索引只检测完全重复，不处理前缀冗余/不同操作符类/不同排序方向。
- 执行期间每条语句使用连接池执行，无事务包裹；VACUUM FULL/REINDEX 可能持锁。
