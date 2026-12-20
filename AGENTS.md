# AGENTS.md

DBear —— Rust + gpui-kit 数据库管理工具,fork 自 yisier/rustgrid。**UI 全面对齐 DBeaver Community 26.0.2**(安装版在 `D:\GreenSoftware\dbeaver`)。

## 第一原则

- 开发任何功能前,先查看 DBeaver 源码实现(`D:\Python_Work\ref\dbeaver`,只读浅克隆;绝不 build / 修改 / 提交 `ref/` 下任何内容),转译为 Rust:先机械翻译,实现对齐。
- **性能是第一关键**(用户强调):渲染热路径零多余分配/克隆,重活全部后台化。

## 产品基线

- Windows 64 位单 exe,驱动静态链接:不拆 DLL、不做插件系统、不用 UPX;交付产物以 `dist\DBear.exe` 为准。
- **本地不做 release、不更新 dist,只 debug 构建 + 测试验证**(用户指令,长期有效;release 由用户自产)。
- 引擎:PostgreSQL / Oracle / MySQL(含 MariaDB)/ SQL Server / SQLite / Redis / Access + ODBC 网关;不自行新增引擎。
- locale:`crates/dbear-app/locales/en.yml` 与 `zh-CN.yml`,扁平点号键,**两文件键一致**;用户可见文案一律走 `t!`(返回 `Cow<str>`,进 gpui 元素前 `.to_string()`);驱动 crate 不写 UI 文案(原样返回服务器消息,或返回结构化 Error 变体由 app 渲染)。
- 对齐表 `docs/dbeaver-alignment.md` 是活文档:每完成一个功能更新对应行(status + commit hash);写行前先核实代码现状。

## 架构边界

- `crates/dbear-core`:引擎无关领域层(`Driver`/`Connection` trait、模型、`Error`、`DriverRegistry`)。**禁 sqlx / GPUI / OS 依赖**。
- UI 只依赖 `dbear_core` 的 trait 与模型,绝不碰驱动具体类型或裸 SQL;每个驱动独立 crate,经 `DriverRegistry` + `DriverSource` 注册。
- workspace 依赖版本统一在根 `Cargo.toml` 的 `[workspace.dependencies]`,成员 crate 用 `dep.workspace = true`。
- `dbear-app/src/app/` 按功能拆 `impl AppView` 子模块(tree/sidebar/grid_view/query_editor/…);**新代码进对应子模块,不进 mod.rs**;多视图共享的 chrome 进 `src/app/ui/`(设计系统 + gpui-kit 包装层),功能代码不放一次性手绘控件。
- 大子树是独立 Entity 视图(ObjectPane/TabBar/TreePane/GridView),经 `WeakEntity<AppView>` + `notify_*` 失效;新的复杂子树沿用该模式。

## UI 惯例

- gpui-kit 组件优先(`gpui_kit::component::*`);缺构件时优先接 kit 而非移植;确需移植的代码放 `src/app/ui/` 并保留 Apache-2.0 署名。
- 颜色一律 `rgb(theme.field)`,禁硬编码调色值;新 SVG 注册到 `Assets::load`(`src/assets.rs`)后用 `svg().path(...)` 加载——未注册且非 Lucide 的路径静默加载失败。
- 浮层/弹出面板必须用 `ui::popup_panel`(`.occlude()` 防滚动穿透);指针菜单用 kit `PopupMenu` + `ui::popup_menu_layer`;对话框由 Root 管理(AppView 持状态,`sync_dialog` 经 `window.open_dialog` 开关),不复活手绘 overlay/对话框机制。
- TextInput 惯例:外层容器自己画框时输入一律 `bare: true`;新单行输入用 `ui::TextInput`,不手写 EntityInputHandler。
- 快捷键是命令:加进 `keymap.rs` 的 `Command`(id 存 settings.json、可搜索可重绑),不硬编码 KeyBinding。
- SQL 高亮/执行/脚本拆分共用 `sql_lex.rs` 一个扫描器;SQL 语言工作用 `sqlparser` + `sqlformat`,不自研词法器/格式化器。
- 配置存储只用 `dbear_config::ConfigStore`;schema 变更时 bump 对应版本号并扩 `migrate()`;**密码永不入 profile**(密文在 secrets.json,按 profile id)。

## 命令

- 每次代码改动收尾前:先 `cargo fmt --all`,然后 `cargo build`(debug 直接跑;本机链接器由 gitignored 的 `.cargo/config.toml` 指定 rust-lld,该文件不提交)。
- **fmt 噪声文件,fmt 后一律 checkout 还原**(真实改动需还原后手工重插该行):
  - `crates/dbear-app/src/app/resources.rs`
  - `crates/dbear-config/src/resources.rs`
  - `crates/dbear-app/src/app/ui/text_input.rs`
- 测试:`cargo test --workspace`;零警告要求(`cargo clippy --workspace --all-targets -- -D warnings`)。
- live 集成测试默认 ignored,用真实环境变量跑:`DBEAR_MYSQL_PASSWORD` / `DBEAR_PG_PASSWORD` / `DBEAR_SQLSERVER_PASSWORD` / `DBEAR_ORACLE_PASSWORD` / `DBEAR_ODBC_CONNECTION_STRING` + `cargo test -p <crate> -- --ignored`。
- 不用 sqlx 宏(`query!` / `macros` feature),统一运行时 API;动态 SQL 包 `sqlx::AssertSqlSafe`。`Cargo.lock` 提交;无 CI。
- **绝不自行 bump 版本号 / 打标签 / 发 release**——只在用户要求时;版本变更时 `CHANGELOG.md` 与 `CHANGELOG_zh.md` 同 commit 各记一段(各用各的语言,一行一条用户可见结果,不写实现细节)。

## Git

- commit:英文主题自然夹中文术语(`feat(app): 全局搜索 dialog over the new search_metadata`)。
- 远程:origin = gitee.com:yunluo/dbear,github = github.com:yunluo/DBear,分支 main;**push origin 与 github 分开跑**。
- 多行 commit message 一律 `git commit -F <文件>`(cmd.exe 多行 `-m` 会被截断)。
- `build.cmd` 永不提交。

## 测试红线

- 测试绝不写真实 `%APPDATA%\dbear\config`(只读取证可以;不读/不写 secrets.json 与 secret.key 内容,不提交密码)。
- 测试配置用 `ConfigStore::with_root(temp)` 隔离;fixture 的 connections.json 在隔离目录**根**且必须 `{"version":2,"profiles":[…]}` 包装。
- **勿写连库的 AppView 端到端 gpui 测试**:gpui 测试调度器检测到真 tokio 线程活动即 panic「test is not deterministic」(AppView::connect 固定 runtime.spawn);完整 AppView 的 chrome 对 try_find/find_all 也不生效。
- gpui 自绘 UI 的自动化:合成输入无效,UI 眼验交用户手动;自动化截图用 PrintWindow(`PW_RENDERFULLCONTENT`)+ PIL,子进程 env 必须 `os.environ | {"DBEAR_CONFIG_DIR": …}`(单变量 dict 丢 SystemRoot,启动即退)。

## 关键坑(仍然生效)

- sqlx future 在 gpui 任务里必须经 `Runtime::spawn`;拥有池连接的值(ScriptSession 等)必须 drop 在 runtime 上(gpui 线程 drop 直接 panic)。
- Windows 下 key-down 监听器不得对可打印键 `stop_propagation`——会吞掉 `WM_CHAR`;只有处理器自己插入文本时才可认领字符。
- 实体的事件监听器内不得再 update 同一实体(二次借用直接 abort);跨实体动作 defer 一个 effect cycle。
- gpui-fast 0.1.14+ 不 notify 不重绘:状态变更必须 `cx.notify()`。
- gpui-kit stateful 构件(InputState 等)构造要 `&mut Window`:`ui/` 包装层在首帧创建内部状态并排队 setter;新构件沿用 lazy wrapper 模式。
- 网格写入按主键定位行,无主键回退全列;NULL 键渲染 `IS NULL`,绝不绑空串(MySQL 1292)。MySQL DDL 必须文本协议 `raw_sql(AssertSqlSafe)`(`query` 预编译被拒 1295)。
- `[profile.release]`(panic="abort" + opt-level z + lto + strip)绝不覆盖;`[profile.dev] debug = "line-tables-only"` 勿调回(默认值会把 target/debug 撑到 43GB)。
- `gpui-kit` 与 `gpui` 别名(`gpui-fast`)两行**必须同步 bump**(错位 = 两个 GPUI 内核、元素类型不兼容);patch 版 `cargo update -p gpui-fast -p gpui-kit`,破坏性升级的影响面集中在 `ui/` 包装层。
- 依赖策略:成熟稳定 crate 优先,不重复造轮子;保持依赖树小,sqlx 只开实际用到的 feature。

## 范围

- 布局对齐 DBeaver:左侧连接树 + 右侧内容/属性面板;不做对齐表之外的提前抽象。
- 故意留空的 stub(查询编辑器的 Query Builder、Snippets 等)保持 disabled,除非用户点名要做。
