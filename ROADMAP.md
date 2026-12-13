# dbear 路线图

> Fork [yisier/rustgrid](https://github.com/yisier/rustgrid) 二开的 Windows 64 位 (MSVC) 数据库管理工具。
> 引擎:PostgreSQL / Oracle / MySQL / SQL Server / SQLite / Redis。
> **基准原则:以运行中的 DBeaver 26.0.2(`D:\GreenSoftware\dbeaver`)为唯一对照** —— 图标从安装版插件 jar 提取,交互逐屏实测比对;repo main 的图标是上游重设计款,永不采用。

定位:自用为主,不投入安装包 / 签名 / 自更新。

## P1 图标体系 DBeaver 化 ✓

- `3c78ac0` DBeaver 图标体系上树 + 对象列表(全彩 `img` 管线)
- `04f28bd` 图标集换成安装版 jar 的经典款(橙色实心文件夹 + 白色镂空字形,树 73 + 类型 21)
- 列节点带类型标记(123 / A-Z / 时钟 / 勾选框)

## P2 对象树与表编辑器对齐

- **P2a 表节点分类文件夹 ✓**(`c7cf90b`):展开表 → 列 / 约束(主键+唯一+check+exclude)/ 外键 / 索引(排约束索引)/ 触发器,分区表专有"分区"文件夹;元数据源 = `Connection::table_schema`,一次 fetch 共享
- **P2b 属性 Tab 补齐**(进行中):属性编辑器内左侧页面列表(列 / 约束 / 外键 / 索引 / 触发器 / 分区)+ 各页表格,列页加类型标记与默认值
- **P2c Generate SQL 右键 ✓**(`54fca03`):树上右键生成 SELECT / INSERT / UPDATE / DELETE / DDL 进 SQL 编辑器
- **P2d 各引擎元数据补齐 ✓**(0c161c8,按用户优先级 PG > SQLite > Oracle):PG 分区子句(pg_get_partkeydef);SQLite 唯一键(PRAGMA index_list origin='u')/CHECK(CREATE TABLE 文本解析)/生成列(table_xinfo hidden 2/3);Oracle 分区子句(all_part_tables + 键列/interval/composite)与触发器 timing/event;SQL Server 列注释(MS_Description)。余项归并 P6:MySQL 代理降级路径元数据、各引擎触发器 timing/event 补齐、Redis 键空间浏览、options 完整化

## P3 SQL 编辑器对齐

Ctrl+Enter 执行当前语句 / Alt+X 执行整个脚本、选中片段执行、多语句 → 多结果 Tab、EXPLAIN 树形执行计划、执行历史面板。

## P4 数据网格对齐

单元格右键过滤 / 排序、NULL 专属样式、行数与分页状态栏、导出入口(CSV / JSON / SQL / HTML / **Excel**)、LOB / JSON 查看器。

**Excel 导出**(用户 2026-12-13 点名加入):结果网格与整表导出为 `.xlsx` —— 列宽自适应、表头样式(冻结首行)、NULL 与日期/数值类型保真;大数据量走流式写入(rust_xlsxwriter),避免整表驻留内存。

## P5 主题系统(多套配色,不止浅色深色)

现状只有 Light / Dark / System 两套调色板(`theme.rs`)。目标:

- 主题 = 完整调色板 token 集,内置多套:DBeaver 浅色、默认深色,外加蓝色 / 绿色 / 暖色 / 高对比等若干套
- 设置页下拉直接选主题,选择持久化到 config;"跟随系统"在所选主题族内解析
- 主题切换全 UI 即时生效(含缓存子视图,参照现有 `sync_input_themes` 路径)
- 支持用户自定义主题文件(config 目录 JSON,选做)

## P6 六引擎逐个实测

PG ✓ → SQLite → MySQL → SQL Server → Oracle → Redis,每引擎全链路(连接 → 树 → 编辑器 → 网格)+ 引擎特有对象,各一 commit。

## P7 稳定性收尾

- gpui-fast a11y `set_focus called more than once in a single frame` 闲置崩溃排查(框架层)
- 镜像 Worker Content-Encoding 修复(待批准部署)
- README / 文档 / 产品名收尾

## 明确不做

安装包 / 签名 / 自更新、MongoDB / ClickHouse 类额外引擎、上游自动同步。
