# AGENTS.md

DBear —— Rust + gpui-kit 数据库工具,fork 自 rustgrid,UI 对齐 DBeaver Community 26.0.2。

## 第一原则

D:\Python_Work\ref\dbeaver 这里是dbeaver 源代码,后续开发本项目的第一原则是必须查看dbeaver源代码实现,UI实现,翻译为rust,先按照机械翻译转换,实现对齐(ref/ 只读,绝不改/提交,可以 git pull)。性能第一:渲染热路径零多余分配/克隆,重活后台化。

- Windows 64 位单 exe,驱动静态链接,不用 UPX、不拆 DLL、不做插件;**本地只 debug 构建+测试验证**,release/dist 由用户自产/GitHub ci,不自行 bump 版本号/打标签。
- 引擎:PostgreSQL / Oracle / MySQL(含 MariaDB)/ SQL Server / SQLite / Redis / Access + ODBC 网关,不自行新增。
- 对齐表 `docs/dbeaver-alignment.md` 随每个完成的功能更新对应行(写前先核实代码现状);locale `en.yml`/`zh-CN.yml` 键一致,文案一律 `t!`,驱动 crate 不写 UI 文案。
- `dbear-core` 禁 sqlx / GPUI / OS 依赖;UI 只依赖 core trait;新代码进对应 `src/app/` 子模块(不进 mod.rs),共享 chrome 进 `src/app/ui/`。
- UI:优先 gpui-kit 组件;颜色一律 `rgb(theme.x)`;浮层/弹出面板用 `ui::popup_panel`;外层容器画框则输入 `bare: true`;快捷键进 keymap.rs 不硬编码;SQL 语言工作用 sqlparser+sqlformat 不自研;配置只用 `ConfigStore`,**密码永不入 profile**。
- 每次代码改动收尾:`cargo fmt --all` → checkout 还原 fmt 噪声文件(`app/resources.rs`、`dbear-config/src/resources.rs`、`ui/text_input.rs`)→ `cargo build`(debug)→ `cargo test --workspace`,零警告。
- 版本变更时 CHANGELOG.md 与 CHANGELOG_zh.md 同 commit 双语各记一段(一行一条用户可见结果)。 
- commit 英文主题夹中文术语;多行 message 用 `git commit -F <文件>`(cmd 多行 -m 会截断);push origin(gitee)与 github 分开跑。
- 测试绝不写真实 `%APPDATA%\dbear\config`(用 `with_root`/`DBEAR_CONFIG_DIR` 隔离;fixture 的 connections.json 在目录**根**、`{"version":2,"profiles":[…]}` 包装);secrets.json / secret.key 内容不碰。
- 勿写连库的端到端 gpui 测试(测试调度器见真 tokio 线程即 panic);UI 眼验交用户手动;自动化截图用 PrintWindow(PW_RENDERFULLCONTENT),合成输入无效。
- 关键坑:sqlx future 经 `Runtime::spawn`,池连接值必须在 runtime 上 drop;实体监听器不得重入自身;状态变更必须 `cx.notify()`;`[profile.release]`(abort/z/lto/strip)与 `[profile.dev]` line-tables-only 绝不覆盖;gpui-kit 与 gpui 别名两行同步 bump;MySQL DDL 用 `raw_sql`+`AssertSqlSafe`(禁 sqlx 宏);网格 NULL 键渲染 `IS NULL` 不绑空串;Windows 下可打印键不 `stop_propagation`。
- 故意 stub(Query Builder、Snippets 等)保持 disabled,除非用户点名要做。
