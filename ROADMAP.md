# DBear 路线图

> 基于上游开源项目二开的 Windows 64 位 (MSVC) 数据库管理工具（仓库：<https://gitee.com/yunluo/dbear>）。
> 引擎:PostgreSQL / Oracle / MySQL / SQL Server / SQLite / Redis / Access。
> **基准原则:以运行中的 DBeaver 26.0.2(`D:\GreenSoftware\dbeaver`)为唯一对照** —— 图标从安装版插件 jar 提取,交互逐屏实测比对;repo main 的图标是上游重设计款,永不采用。
> 定位:自用为主,不投入安装包 / 签名 / 自更新。

## 任务清单

| 阶段 | 任务 | 明细 | 状态 |
|------|------|------|------|
| P1 | 图标体系 DBeaver 化 | 树 / 对象列表换 DBeaver 经典款图标(安装版 jar 提取,橙色文件夹 + 白色镂空字形)、列节点类型标记(123 / A-Z / 时钟 / 勾选) | ✅ `3c78ac0` + `04f28bd` |
| P2a | 表节点分类文件夹 | 展开表 → 列 / 约束(主键+唯一+check+exclude)/ 外键 / 索引 / 触发器,分区表专有"分区"文件夹;元数据源 `Connection::table_schema` 一次 fetch 共享 | ✅ `c7cf90b` |
| P2b | 属性 Tab 补齐 | **全面对齐 DBeaver 表属性**:顶部属性表单(表名/表空间/所有者/描述/RLS/分区/分区依据/对象 ID/额外选项)+ 左侧 14 页(列/约束/外键/索引/依赖关系/参考/分区/触发器/规则/Policies/Statistics/权限/DDL/虚拟);PG 完整实现,其余引擎用通用 schema/status 映射,DDL 语法高亮;PG 头部表单可编辑(保存生成 COMMENT/ALTER,重命名联动 Tab/树/数据页),权限页 DBeaver 双面板(角色列表加粗标记 + 逐项勾选授权 + 全部授权/全部撤销即时执行) | ✅ `1c79dc6` + 本次 |
| P2c | Generate SQL 右键 | 树上右键生成 SELECT / INSERT / UPDATE / DELETE / DDL(视图无写类)→ 新查询 Tab | ✅ `54fca03` |
| P2d | 各引擎元数据补齐 | 按用户优先级 PG > SQLite > Oracle:PG 分区子句;SQLite 唯一键 / CHECK 解析 / 生成列;Oracle 分区子句 + 触发器 timing/event;SQL Server 列注释 | ✅ `ebdac35` + `0c161c8` |
| P3 | SQL 编辑器对齐 | Ctrl+Enter 当前语句 / Alt+X 整脚本 / 选中片段执行、多语句 → 多结果 Tab、EXPLAIN 树形执行计划、执行历史面板 | ✅ `6f06196` + `b3e7091` |
| P4 | 数据网格对齐 | 单元格右键过滤 / 排序、NULL 专属样式、行数与分页状态栏、LOB / JSON 查看器、导出 CSV / JSON / SQL / HTML / Excel | 🔄 进行中(P4.1/P4.2/P4.4 完成) |
| P4.1 | 表头排序与筛选(Excel 式,用户 2026-12-13 点名) | 表头排序徽标:升序 → 降序 → 取消三态循环,追加为多键(与排序面板同一份规则),箭头方向着色;表头漏斗按钮弹出值清单:搜索框 + 勾选行 + 全选/全不选/清除过滤,确定写成该列的 `IN` 条件走服务端过滤(与筛选构建器同一份 WHERE 树),有过滤时漏斗高亮 | ✅ 本次提交 |
| P4.2 | Excel 导出(用户 2026-12-13 点名) | 结果网格与整表导出 `.xlsx`:列宽自适应(写行时按显示宽度累计,CJK 双宽,8~60 字符夹取)、表头样式(加粗+浅灰底+细底边框)、**冻结首行**、日期/时间戳→真实 Excel 日期(带 `yyyy-mm-dd hh:mm:ss` 格式)、数值文本(numeric/decimal)→数字、NULL→真空单元格、bool 保真;大数据量走 rust_xlsxwriter `constant_memory` 流式(逐行落临时文件,不整表驻留内存);多结果集合一工作簿每结果一 sheet 同样增强 | ✅ 本次提交 |
| P4.3 | Ctrl+D 向下填充(Excel 式,用户 2026-12-13 点名) | 对齐 DBeaver 后确认:上游 Ctrl+D 已是"复制行"(Duplicate Row),与 DBeaver 一致,不再抢占;Excel 式填充已由选区右下角的填充手柄(序列推断:数字/日期递增、文本重复)覆盖 | ✅ 已对齐(无需另做) |
| P4.4 | Bool 列点击切换(用户 2026-12-13 点名) | 可编辑网格的布尔单元格单击直接切换:true → false → NULL(可空列)→ true,对齐 DBeaver 三态;auto-save 开启时立即落库,否则走暂存 + 保存流程;只读结果集不响应 | ✅ 本次提交 |
| P5 | 主题系统(不止浅色深色) | 多套完整配色(DBeaver 浅色 / 默认深色 / 蓝 / 绿 / 暖 / 高对比)、设置页下拉选择 + 持久化、"跟随系统"在所选主题族内解析、切换全 UI 即时生效、自定义主题文件(选做) | ✅ 本次提交(参考 Winc:Tokens→统一推导、按外观分组的主题清单 + 缩略图、JSON 用户主题文件) |
| P6 | 六引擎逐个实测 | 顺序 PG ✓ → SQLite ✓ → Oracle → MySQL → SQL Server → Redis:每引擎全链路(连接 → 树 → 编辑器 → 网格)+ 特有对象,各一 commit;P2d 余项在此收(MySQL 代理降级路径元数据、PG/SQLite/MSSQL 触发器 timing/event、Redis 键空间浏览、options 完整化) | 🔄 进行中 2/6 |
| P7 | 稳定性收尾 | gpui-fast a11y `set_focus called more than once` 闲置崩溃排查(框架层)、镜像 Worker Content-Encoding 修复(待批准部署)、README / 文档 / 产品名收尾 | ⬜ 待做 |

## 明确不做

| 项 | 原因 |
|------|------|
| 安装包 / 签名 / 自更新 | 自用定位,`DBear.exe` 直接运行 |
| MongoDB / ClickHouse 类额外引擎 | 引擎集合已定(六引擎),不再扩 |
| 上游自动同步 | 锁定二开基线,不追上游 main |
| 旧数据兼容 | 新项目不保留旧配置目录 / 旧备份扩展名；配置固定 `%APPDATA%\dbear`，备份格式 `.dbbak` |
