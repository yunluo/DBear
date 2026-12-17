# DBear × DBeaver 功能对齐表

> 对比基准:DBeaver Community **26.0.2**(安装版 `D:\GreenSoftware\dbeaver`,参考源码
> `D:\Python_Work\ref\dbeaver`,浅克隆仅作界面对照)。
> 对齐对象:DBear `main` 分支(2026-12-15,版本 0.1.23 之后)。
>
> 图例:✅ 已对齐 ｜ 🔶 部分对齐 ｜ ⏳ 计划中/可做 ｜ ➖ 定位外不做
>
> 提交号指 `main` 分支上的实现提交,方便回溯。每完成一块对齐改造,更新对应行;
> 「⏳」项排期时移入对应设计稿(docs/superpowers/specs/),实现后改 ✅。

## 定位差异(不计入"未对齐")

DBear 定位是 **Windows 64 位自用工具**:单 exe、驱动静态链接、支持 PostgreSQL / Oracle /
MySQL / SQLServer / SQLite / DuckDB / Redis / Access 八种数据库。DBeaver 是插件化 Java 全家桶
(40+ 数据库、任务调度、Mock 数据、云集成、团队协作),超出该定位的部分在文末「明确不做」
一节集中列出,不再逐条标注 ➖。

## 1. 连接管理

| DBeaver 功能 | DBear | 状态 | 备注 |
| --- | --- | --- | --- |
| 多数据库驱动 | 八库 + ODBC 通用网关 | ✅ | 驱动全部静态链接进单 exe(DuckDB 引擎 v2.0.1 及 JSON/Parquet 扩展由 cc 静态编译) |
| DuckDB 文件型驱动 | 嵌入式 `.duckdb` 文件连接(缺失路径自动建库、只读/初始化 SQL),模式树(隐藏系统模式),完整网格编辑/排序/筛选/分页,表设计器,视图,事务提交/回滚,EXPLAIN,SQL 安全预检,导出/导入,元数据搜索,SQL 脚本拆分 (`deaad5e`) | ✅ | 复用 SQLite 文件型连接路径(拖放/文件选择器/命令行);带显式索引表的改列/重命名由驱动自动 drop/重建索引,`save_table_schema` 以事务执行 DDL |
| 连接向导 + 高级参数 | 连接表单(查询超时/连接超时/keepalive/只读安全模式) | ✅ | `form.advanced.*` |
| 测试连接 | 测试连接 | ✅ | `form.test_connection` |
| 密码加密存储 | 加密存储 | ✅ | dbear-config |
| SSH 隧道 | SSH 隧道 | ✅ | dbear-tunnel |
| 连接复制 | 复制连接(预填全部参数) | ✅ | `connection.copy` |
| 连接备注 | 连接级 + 库级备注(树中灰字显示、可搜索、右键设置) | ✅ | #79 库级;连接级同架构(`6a46e57`) |
| 连接颜色标记 | 环境色:整棵子树着色 + 选中左缘色条(右键颜色子菜单) | ✅ | 参考 Navicat |
| 连接分组文件夹 | 树分组 + 组内新建/改名/拖拽整理 | ✅ | `groups` |
| 连接删除保护 | 删除确认对话框(清理备注/页签/展开状态) | ✅ | |
| 单击/双击打开 | 可选(`single_click_open`) | ✅ | DBeaver 双击 |
| 连接级/表级注释覆盖 | 连接级 + 库级 + 表/视图级备注(树中灰字、tooltip、可搜索、右键设置,仅存本地) | ✅ | 库级 #79;表级 `0944dc4` |

## 2. 连接树 / 导航器

| DBeaver 功能 | DBear | 状态 | 备注 |
| --- | --- | --- | --- |
| 连接 ▸ 库 ▸ 模式 ▸ 表三段式树 | PG 按此结构:「数据库」文件夹 ▸ 库 ▸「模式」文件夹(2026-12-14 设计稿);DuckDB 连接 ▸ 库(文件) ▸ 模式(`main` + 用户模式,隐藏 `information_schema`/`pg_catalog`) | ✅ | |
| Oracle 导航树 | 连接直挂 DBeaver 结构:「模式 / 全局元数据 / 存储 / 安全」文件夹;模式内 表/视图/物化视图/索引/序列/队列/类型/包/存储过程/函数/同义词/模式触发器/表触发器/数据库链接/Java/作业/调度器/回收站,目录项懒加载为只读列表 (`e59056a`) | ✅ | 目录按当前账号可见的数据字典视图查询 |
| 管理 / 系统信息节点 | 连接级「管理(会话管理器/锁管理器)」+「系统信息」两个文件夹 | ✅ | PG 专属 |
| 数据库级目录节点 | 事件触发器/扩展/存储/角色 + 访问方法/编码/排序规则/语言/可用扩展 | ✅ | 真实目录查询,全部 psycopg2 实测过 |
| 分区展示 | 树「分区」文件夹 + 表属性页分区信息(分区键/子句/父表) | ✅ | |
| Redis 命名空间树 | 键前缀命名空间文件夹 | ✅ | KeyValue 能力驱动 |
| 树内搜索 | 树搜索(高亮、强制展开、命中库/连接/表/备注) | ✅ | |
| 树多选 + 批量右键 | 多选(Ctrl/Shift)+ 组菜单 | ✅ | |
| 拖拽整理(组/连接) | 连接拖入组、组排序 | ✅ | |
| 展开/收起状态记忆 | 会话恢复(`expanded_connections`/`expanded_databases` + `restore_session`) | ✅ | |
| 表/视图/函数对象列表 | 表/视图/函数主页签(带列布局、字段筛选) | ✅ | DBeaver 无此栏,DBear 保留 Navicat 风格 |
| 元数据全局搜索 | 工具栏「数据库搜索」:连接+库范围、类型勾选、点击结果打开表/例程 (`bfeada3`) | ✅ | PG/MySQL/SQLServer/Oracle/SQLite/DuckDB;Redis/Access/ODBC 提示不支持 |
| 作业(调度任务)节点 | — | ➖ | 无调度后端 |

## 3. 数据网格

| DBeaver 功能 | DBear | 状态 | 备注 |
| --- | --- | --- | --- |
| 单行底部状态栏 | 单行合并:刷新 ▸ 保存修改 ▸ 取消修改(独立醒目带文字按钮) ▸ 行操作 ▸ 分页 ▸ 行数标签 ▸ 选中统计 ▸ 已获取状态 | ✅ | 底部 SQL 状态栏移除,Show SQL 按 DBeaver 位置放在网格顶栏最左侧(弹层只读可复制 SQL 编辑器,待提交 UPDATE/DELETE 实时预览);同栏新增结果过滤 SQL 表达式输入(Enter/▶ 应用,✕ 清空,生成真实 WHERE);网格可视面积最大化;菜单/工具栏/筛选/字段/表头/标签高度压缩(行高与数据可视行数不变) |
| 行数标签(千分位、`+` 截断) | `10,000` / `10,000+` / 没有数据 | ✅ | 同上 |
| 状态文本「N 行已获取 - 耗时」 | `{n} 行已获取 - {耗时}` | ✅ | 同上 |
| 选中统计「行数/列数/单元格数」 | `行数: X, 列数: Y, 单元格数: Z` | ✅ | 同上 |
| 单元格值对齐(数值/时间右对齐) | `GridColumnAlign` 按类型推导,列头随动(`e8e1954`) | ✅ | |
| 布尔列勾选框渲染 | 12px 勾选框(true/false/NULL) | ✅ | 同上 |
| NULL 显示 | 留白(与 DBeaver 默认一致) | ✅ | |
| 行号列 + 点击整行选中 | 行号列,宽度随位数自适应 | ✅ | 同上 |
| 行数上限(fetch size) | 进程级 `QUERY_ROW_LIMIT`(默认 10000,设置可改/不限),超出截断提示 | ✅ | DBeaver 叫 segment size,逐段加载;DBear 按页 |
| 结果分页 | 首页/上一页/页码/下一页/末页 + 每页行数 | ✅ | DBeaver 无分页概念,DBear 按大表场景保留 |
| 单元格原地编辑 | 原地编辑 + 暂存 + 保存/取消 + 未保存计数 | ✅ | 虚拟/生成列只读(可复制,不可编辑),粘贴/填充/设 NULL 跳过 (`e754745`);Oracle 无主键表以 ROWID 作行标识,DATE/TIMESTAMP 按绑定格式归一化,空值新增行用 `VALUES (DEFAULT, …)` (`e754745`);Oracle 数字列按原生类型绑定,不受 `NLS_NUMERIC_CHARACTERS` 影响,超长 NUMBER 精确往返,BINARY_FLOAT 最短文本显示 (`c799573`) |
| 单元格自动保存开关 | **恒手动保存**(2026-12-15 移除自动保存):编辑/删除/新增全部暂存,仅 保存(✓)/Ctrl+S 写库 | ➖ | 用户要求必须手动确认;DBeaver 的对应偏好不引入 |
| 网格编辑撤销 | 暂存步骤撤销栈(保存/刷新时清空) | ✅ | |
| 添加/复制/删除行 | 右键菜单 + 工具栏;删除为暂存标记(整行红底 + `×`),新增行绿底 + `*`,保存时一次提交 | ✅ | 暂存模型,比 DBeaver 的即时删除多一层确认 |
| 网格右键菜单 | 删除记录/复制/复制为 INSERT/粘贴/刷新 + 生成 SQL 子菜单(SELECT/UPDATE/DELETE,`db51df0`) | ✅ | 整行语句、按主键定位、方言感知引号 |
| 列头值过滤器 | 列头弹窗值列表过滤(搜索/全选/反选/清空/应用),弹窗贴对应列头下方 (`27e8d3f`) | ✅ | `grid_value_filter` |
| 条件过滤构建器 | 双模式:顶栏结果过滤 SQL 表达式输入(DBeaver 的 `Enter a SQL expression to filter results`,Enter/▶ 应用,✕ 清空;支持 `AND`/`OR` 等原始 SQL 条件)+ 可视化过滤构建器(且/或、分组、日期选择器、可调宽度);栏位下拉贴字段下方,列表带类型图标/字段名/数据类型,支持搜索、方向键/Enter/Esc、点击外部关闭、单击选中即应用 (`2d5d83f`) | ✅ | 对齐 DBeaver 表达式/面板双模式;两者互斥替换,Show SQL 与实际查询均带上表达式 WHERE |
| 字段筛选(列布局) | 字段筛选 + 搜索内全选/反选 | ✅ | |
| 排序构建器 | 排序面板(启用/方向/拖拽排序/增删) | ✅ | |
| 选中区域数值求和 | 求和(Excel 风格,多选矩形去重) | ✅ | |
| 只读网格标识 | 只读标签 | ✅ | |
| 记录(表单)视图 | 编辑表单(行表单 + JSON 文档视图、字段高度记忆、密码显隐) | ✅ | |
| 表格/记录视图切换(Grid/Record) | 记录视图:选中行转置为列(左列字段名、右列各记录值,表头 `行 #N`),支持编辑/选择/复制/粘贴/设为 NULL/删除/Calc 统计,底栏按钮 + 右键菜单 + Ctrl+Alt+F7 (`7c66178`) | ✅ | 对齐 DBeaver 26.0.2 Toggle Grid/Record view;DBeaver 用 Tab,DBear 的 Tab 是下一单元格,改用 Ctrl+Alt+F7 |
| 列头注释/类型显示 | 列头内联字段类型图标(123/A-Z 等,DBeaver 风格默认显示,不增加表头高度)+ `grid_show_comments` / `grid_show_types` 开关 | ✅ | |
| 值查看器(大文本/JSON) | 值查看器(F2 面板):表示页签 文本(可编辑)/ JSON(高亮 + 格式化开关,自动识别)/ 十六进制(8KB 转储,二进制自动识别);记录表单含日期选择、JSON 文档视图 | ✅ | 表示页签 `b80f161`(对齐 DBeaver 的 Text/JSON/Hex 表示);单元格内编辑齐全 |
| 计算列统计(分布) | Calc 面板:选中区域本地聚合 9 种函数(计数/去重计数/空值计数/求和/平均值/最小值/最大值/中位数/众数),函数添加/移除/重置,按列分组,数字/字符串比较切换,底栏 Σ 按钮 + Ctrl+Alt+F6 (`ad0ae14`) | ✅ | 对齐 DBeaver Calc 面板;DBeaver 另有独立的 Grouping(GROUP BY) 面板待做 |
| 数据着色(行/列规则) | 自定义颜色:每表持久化规则(列、操作符 =/<>/>/>=/</<=/LIKE/NOT LIKE/ILIKE/REGEX 或数值区间渐变,整行/仅当前列,前景/背景色 #RRGGBB + 快捷色板),网格与记录视图实时着色,右键单元格/列头入口 (`a9881b1`, 复核 `30f9d0e`) | ✅ | 对齐 DBeaver 26.0.2 Color Settings;规则存 settings.json(`grid_color_rules`,设置版本 22),查询结果按连接+SQL 记忆 |
| 引用表导航(References) | 引用导航:右键单元格/列头「引用导航」子菜单列当前表外键(跳转到被引用表并按关联列过滤,支持复合外键/SQLite 隐式主键/多选行 OR 过滤)与「引用本表的表…」弹窗(后台扫描引用当前表的表,点击跳转并按关联列过滤);外键单元格显示 ↗ 跳转按钮(DBeaver value hint);目标表复用/新开数据页签自动切到数据子页并应用过滤,脏数据走未保存确认;可编辑查询结果网格同样加载外键 (`91dc3c4`, 复核 `30f9d0e`) | ✅ | 对齐 DBeaver 26.0.2 Navigate Foreign Key/References;DBeaver 反向引用在菜单内嵌,DBear 用列表弹窗 |
| 虚拟键(虚拟唯一键/虚拟外键) | 虚拟结构:右键网格/列头「虚拟结构」子菜单与表属性「虚拟」页可编辑;虚拟唯一键(名称+列勾选)为无主键表提供行标识,保存 UPDATE/DELETE 与生成 SQL 改用第一个可用虚拟键作 WHERE 条件;虚拟外键(名称/目标表/源列/目标列,逗号分隔按序对应)并入引用导航(网格 ↗ 图标、引用导航子菜单、引用本表反向扫描);存 settings.json `grid_virtual_structures`(设置版本 23,按连接/库/表) (`c1e887d`, 复核 `30f9d0e`) | ✅ | 对齐 DBeaver 26.0.2 Virtual Structure 的 Virtual Unique Keys / Virtual Foreign Keys;虚拟表达式列未做,列映射按顺序对应 |
| 虚拟列(表达式) | — | ⏳ | 对齐 DBeaver Virtual Columns(JEXL 客户端表达式列) |

## 4. SQL 编辑器与执行

| DBeaver 功能 | DBear | 状态 | 备注 |
| --- | --- | --- | --- |
| 语法高亮 | DBear 自研 SQL lexer 着色(注释/字符串边界语义正确) | ✅ | |
| 自动补全 | 补全(表/列/关键字,作用域感知) | ✅ | |
| 多语句多结果页签 | 多结果页签 | ✅ | |
| 受影响行数提示 | `受影响行数:{count}` | ✅ | |
| 多语句上限/出错停止 | `max_statements_per_run` / `stop_on_error` | ✅ | |
| SQL 安全检查(危险 SQL 拦截) | Options → 安全页 11 条规则(关闭/确认/禁止,默认开启)+ 连接高级 继承/启用/关闭;SQL 编辑器、组查询、解释执行计划、运行 SQL 文件执行前全量预检,命中汇总弹窗,禁止级不发送 (`0287df4`, 复核 `a737293`) | ✅ | DBA 视角规则:无条件 UPDATE/DELETE、WHERE 恒真、删库/对象、TRUNCATE、ALTER TABLE、账号权限、实例管理(含 SET @@GLOBAL/PERSIST)、服务器文件访问(含 COPY 文件、LOAD_FILE、pg_read_file、UTL_FILE)与可选无界 SELECT;sqlparser 解析 + 词法兜底,无法解析按确认;确认按页签稳定 id 恢复;不拦截设计器/Sync/导入等 UI 生成 SQL,Redis 不纳入 |
| 执行计划 | 各库方言 EXPLAIN:PG/MySQL 原生、DuckDB `EXPLAIN` 原始结果网格、SQLite `EXPLAIN QUERY PLAN`、Oracle `EXPLAIN PLAN FOR`+DBMS_XPLAN、SQLServer `SHOWPLAN_ALL`;PG/Oracle/SQLServer 解析成节点树表 (`8cdacd4`) | ✅ | Redis/Access/ODBC 提示不支持 |
| 格式化 SQL | 菜单「格式化 SQL」 | ✅ | |
| 生成 SQL(SELECT/UPDATE) | 对象级「生成 SQL → 新查询」+ 网格选中行生成四种语句 | ✅ | `db51df0` |
| 多光标 | 编辑器多光标 + 「选中所有出现」(快捷键可配) | ✅ | `query.select_all_occurrences` |
| 撤销/重做 | 编辑器撤销/重做 | ✅ | |
| 自动换行 | `editor_word_wrap` 开关 | ✅ | |
| 行号 | `editor_line_numbers` 开关 | ✅ | |
| Ctrl+滚轮字号 | `editor_ctrl_wheel_zoom` | ✅ | |
| 查询历史(Query Manager) | History 主页签(执行过的语句) | ✅ | |
| 保存的查询(书签) | Queries 主页签(本地查询文件) + 查询资源书签 | ✅ | |
| 编辑器内查找/替换 | Ctrl+F 查找 / Ctrl+H 替换 / Esc 关闭(gpui-kit 内置) | ✅ | 无头回归测试验证(`1e5d527`) |
| 事务模式(自动/手动提交) | 查询页签工具栏 自动提交/手动提交 开关;手动模式语句跑在同一钉住会话的事务里(方言 `BEGIN`,Oracle 隐式),工具栏 提交/回滚 + 「事务进行中」指示;关页签/断开连接自动回滚,事务中禁切连接/库/模式 (`661eb6b`) | ✅ | PG/MySQL/SQLite/DuckDB/Oracle;SQLServer/Redis/Access/ODBC 不提供;网格编辑仍走暂存-保存(不进事务) |
| SQL 模板/自动替换 | — | ⏳ | — |
| 参数绑定(:var) | 执行前「绑定参数」对话框:`:name` 按方言绑定为字符串字面量(MySQL 转义反斜杠,PostgreSQL 用 `E'...'`),`${name}` 原样替换;值按页签记忆预填,参数在编辑器/信息日志着色;仅 SQL 页签生效(Redis/文档命令不扫描);字符串/注释/dollar 引文/`::` 转换/数字时钟/数组切片 `arr[:2]`/PG `E'...'` 转义串内不误识别;组查询按目标方言分别绑定,参数扫描取全部实时目标方言并集 (`eb480ab`, `d95b379`, `742bc59`) | ✅ | |

## 5. 对象信息与 DDL

| DBeaver 功能 | DBear | 状态 | 备注 |
| --- | --- | --- | --- |
| 对象属性页(详细信息) | 属性页(表状态/库选项/服务器信息) | ✅ | |
| DDL 源码页 | 属性面板 DDL 视图:**只读编辑器,可选中、Ctrl+C 复制**(`ead81e6`) | ✅ | |
| 表/列注释编辑 | 表设计器 Comment 页签 | ✅ | |
| 权限查看/编辑 | 权限管理器(privilege_manager,只读 SQL 预览) | 🔶 | 按库有差异 |

## 6. 表设计器

| DBeaver 功能 | DBear | 状态 | 备注 |
| --- | --- | --- | --- |
| 列/索引/外键/唯一键/检查约束/触发器编辑 | Fields/Indexes/ForeignKeys/UniqueKeys/Checks/Excludes/Rules/Triggers 页签,全部内联编辑 | ✅ | PG 另有排除约束 |
| 类型默认长度、ON UPDATE CURRENT_TIMESTAMP | #84/#89 | ✅ | |
| 设计器撤销 | `designer.undo` | ✅ | |
| ER 图 | — | ⏳ | — |
| 设计器 DDL 预览/同步脚本 | 设计器 `readonly` SQL 预览 | 🔶 | 同步脚本生成见 dbear-sync(Sync 页签) |

## 7. 视图 / 例程编辑器

| DBeaver 功能 | DBear | 状态 | 备注 |
| --- | --- | --- | --- |
| 视图编辑器(定义/预览) | 新建/编辑/保存/预览/删除视图 + 只读 SQL 预览 | ✅ | `view.rs` |
| 视图执行计划 | `explain_view` 页签 | ✅ | |
| 存储过程/函数编辑器 | 例程编辑器:定义页 = 完整可编辑 SQL 编辑器(高亮/补全/查找),保存 = drop 原例程 + 执行 `CREATE`,Ctrl+S 同效;信息页含属性/时间戳/definer/安全模式 | ✅ | 基线自带 (`5aabc80`);MySQL/PG/Oracle/SQLServer 全生命周期测试 `live_routine.rs`;SQLite/DuckDB/Redis/Access 无存储过程;DBeaver 的参数表格可视化编辑未做(定义编辑是主路径) |
| 触发器编辑 | 设计器 Triggers 页签 | ✅ | |

## 8. 会话 / 锁 / 系统信息(PostgreSQL)

| DBeaver 功能 | DBear | 状态 | 备注 |
| --- | --- | --- | --- |
| 会话管理器(pg_stat_activity) | 会话列表 + 取消查询/终止连接(确认对话框 + toast) | ✅ | 2026-12-14 |
| 锁管理器(pg_locks) | 锁列表 + 终止连接 | ✅ | 同上 |
| 数据库优化(体检 + 一键优化) | 数据库右键「数据库优化…」: PostgreSQL 库级体检模态对话框,模式筛选,四类体检(表膨胀与死元组/统计信息/索引健康/大表顺序扫描),勾选后确认执行 VACUUM/ANALYZE/REINDEX 或生成 SQL (`f659850`) | ✅ | 对齐 DBeaver Analyze/Vacuum/Optimize 维护任务的库级体检扩展;VACUUM FULL 默认不勾且红色锁表警示;DROP/CREATE INDEX 仅建议不自动执行;失败继续逐条日志,执行后自动复检;首版仅 PostgreSQL |
| 数据库信息(版本/编码/排序规则/大小) | DatabaseInfo 目录页 | ✅ | |
| 表空间/扩展/语言等目录 | 目录页逐类呈现 | ✅ | |
| 作业管理器 | — | ➖ | 无调度后端 |

## 9. 用户与权限

| DBeaver 功能 | DBear | 状态 | 备注 |
| --- | --- | --- | --- |
| 用户管理(建号/改密/配额/SSL) | Users 主页签 + 创建向导(默认对象/表空间/连接限制) | ✅ | MySQL/PG 为主 |
| 权限矩阵编辑 | 权限管理器 | 🔶 | |

## 10. 数据传输 / 备份

| DBeaver 功能 | DBear | 状态 | 备注 |
| --- | --- | --- | --- |
| 数据导出 | 导出向导(整表/当前页):xlsx/csv/sql/txt/json/markdown/html/xml;表格网格导出携带当前筛选/排序(「全部筛选记录」分页导出,主键作并列 tiebreaker,当前页快照保持所见即所得;无效筛选节点按驱动规则剪枝) | ✅ | JSON/MD `82c212a`;HTML/XML `e536a18`(输出形状对齐 DBeaver 的 HTML/XML exporter);筛选导出 `7815bc5`,评审修正 `d95b379`;已选来源导出不再重复选表 `db8a447` |
| 数据导入 | 导入向导(可从网格发起;xlsx/csv):CSV 自动识别分隔符/编码,自动建表按目标引擎映射类型并规范化日期时间 | 🔶 | 格式少于 DBeaver;Excel/CSV 修复与引擎类型映射 `db381b4`(PostgreSQL 18 实机导入验证) |
| 备份/恢复(mysqldump 等) | Backups 主页签(备份配置/文件,dump/还原) | ✅ | dbear-backup/dump |
| 任务调度(定时备份) | — | ➖ | 无调度后端 |
| 数据比较/同步 | Sync 主页签(传输配置、隐藏相同行) | 🔶 | DBeaver 无对应功能,来源为 Navicat 定位 |

## 11. Redis 工具

| DBeaver 功能 | DBear | 状态 | 备注 |
| --- | --- | --- | --- |
| 键浏览/命名空间 | 键树(命名空间文件夹)+ 键页签 | ✅ | |
| 键值编辑(string/list/hash/set/zset/json) | 按类型编辑 + 只读 SQL 预览 | ✅ | |
| TTL 管理 | TTL 对话框 | ✅ | |
| 命令行/MONITOR | Redis 工具页(命令 + MONITOR 提示) | ✅ | |

## 12. 通知与交互

| DBeaver 功能 | DBear | 状态 | 备注 |
| --- | --- | --- | --- |
| Toast 通知 | toast(已复制/保存失败/查询已取消/连接已终止…) | ✅ | |
| 危险操作确认 | 删除连接/库/行、取消查询、终止连接、放弃未保存更改 | ✅ | |
| 复制反馈 | 复制按钮变绿勾 +「已复制」1.5s | ✅ | |

## 13. 设置 / 偏好

| DBeaver 功能 | DBear | 状态 | 备注 |
| --- | --- | --- | --- |
| Preferences 分页 | Options 窗口:常规/数据/编辑器/安全/快捷键/表格/关于 | ✅ | |
| 主题(暗色/亮色)+ 自定义 | 主题选择器(#82)+ 自定义主题 | ✅ | |
| 界面字体 | 导航字体、界面字号 | ✅ | |
| 编辑器字体 | 字体族/字号(网格、编辑器独立) | ✅ | |
| 界面语言 | 英文 + 简体中文(`f80842b`);旧配置语言值安全回退英文 | ✅ | DBeaver 20+ 种 ➖ |
| 快捷键自定义 | Options → 快捷键(keymap 覆盖) | ✅ | |
| 会话恢复 | `restore_session` | ✅ | |
| 对象搜索记忆 | `preserve_object_search` | ✅ | |
| 查询行数上限 | `query_max_rows`(设置页可改) | ✅ | |

## 14. 界面与工程

| 项 | 状态 | 备注 |
| --- | --- | --- |
| 主窗口状态栏 | ✅ 面板开关/对象面包屑(连接 ▸ 库 ▸ 表)/各页签计数 | |
| 信息面板开关/宽度 | ✅ 右侧属性面板可开合 | |
| 内存占用 | ✅ mimalloc 全局分配器(`e6139fe`)+ tokio 4 线程;查询行数上限防大结果撑爆 | |
| 产物体积 | ✅ 单 exe 77.65 MB(74.06 MiB);体积大头 = gpui UI 渲染栈 ≈12 MiB + sqlparser + DuckDB 内置引擎/JSON/Parquet 扩展 ≈33 MiB + 其余驱动 | |
| 构建速度 | ✅ harness profile(无 LTO)供日常工具链快速重建 | |

## 15. ⏳ 待办汇总(按建议优先级)

1. 虚拟列(表达式)、SQL 模板、Grouping(GROUP BY) 面板
2. ER 图(工作量最大,放最后)

## 16. 明确不做(DBeaver 有,定位外)

插件体系与扩展市场、云数据库集成、团队协作/共享连接、Mock 数据生成器、任务调度器、
Visual Query Builder、40+ 数据库支持(含 MongoDB/ClickHouse 已随 fork 移除)、
Lua/JS 脚本扩展、Firebird/DB2/达梦等遗留库、20+ 界面语言。
