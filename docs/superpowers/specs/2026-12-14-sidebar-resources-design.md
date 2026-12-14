# 侧边栏资源区（书签 / 看板 / 脚本）设计

日期：2026-12-14
状态：已与用户确认（六点方案，一树三根）

## 背景与目标

当前左侧侧边栏只有一棵连接树（连接 → 数据库 → 模式 → 表/视图/函数，外加树内 查询/备份 文件夹）。
用户收藏的表/视图、想做的看板、全局 SQL 脚本没有独立入口。

目标：侧边栏分为上下两区——

- **上区**：现有连接树，行为不变。
- **下区**：资源树，一棵树、三个固定根：**书签**、**看板**、**脚本**，每个根下支持用户自建多级目录。

## 非目标（本轮不做）

- 拖拽移动节点（用右键「移动到…」代替）。
- 看板的图表渲染（本轮只做目录骨架与存储，双击看板条目显示只读详情与占位提示）。
- 不改动现有按数据库的「查询」功能（保存查询仍走 `queries/` 目录，二者并存）。
- 资源树的搜索/过滤。

## 总体布局

- `SidebarHost`（`crates/dbear-app/src/app/info_pane.rs`）的渲染从
  「搜索框 + 连接树(flex_1)」改为「搜索框 + 连接树 + 分隔 + 资源区」。
- 上下分区复用 gpui-kit 的 `v_resizable("sidebar-split")` + `resizable_panel()`，
  与 `query_view.rs` 的 SQL 编辑器/结果区分屏同一模式；`on_resize` 回调把下区高度
  记回 `AppView` 并持久化。
- 下区可整体折叠（标题条上的 ▼/▶ 按钮），折叠状态持久化。

## 数据模型（dbear-config）

新文件 `crates/dbear-config/src/resources.rs`（在 `lib.rs` re-export）：

```rust
pub struct ResourceFolder {   // 用户自建目录，可嵌套
    pub id: u64,
    pub name: String,
    pub expanded: bool,
    pub children: Vec<ResourceNode>,
}

pub struct ResourceBookmark { // 叶子：指向某连接的表或视图
    pub id: u64,
    pub name: String,         // 显示名（默认为表名，可改）
    pub connection_id: String,
    pub database: String,
    pub schema: String,       // 无 schema 的引擎为空串
    pub table: String,
    pub is_view: bool,
}

pub struct ResourceDashboard { // 叶子：看板条目（本轮不渲染图表）
    pub id: u64,
    pub name: String,
    pub sql: String,
    pub chart_type: String,   // 存而不用：bar / line / pie …
}

pub enum ResourceNode {
    Folder(ResourceFolder),
    Bookmark(ResourceBookmark),
    Dashboard(ResourceDashboard),
}

pub struct ResourcesFile {
    pub version: u32,                       // = 1
    pub bookmarks: Vec<ResourceNode>,       // 书签根下的树
    pub dashboards: Vec<ResourceNode>,      // 看板根下的树
    pub scripts_expanded: Vec<String>,      // 脚本树展开的目录（相对路径）
    pub pane: ResourcePaneState,            // 下区高度、折叠状态
    pub next_id: u64,                       // 全局递增 id
}
```

- **脚本树不进 JSON**：脚本树以磁盘为唯一事实源——`<root>/scripts/<目录路径>/<名称>.sql`，
  目录即文件夹、`.sql` 即叶子；用户在外部改文件也能对上。JSON 只记展开状态。
- id 为全局 `next_id` 递增，书签/看板/目录共用，删除后不复用。

## 存储与安全

- `resources.json` 存于 ConfigStore 的数据根（与 `queries/`、`secrets` 同级）。
- 读写走原子写（tmp + rename，与现有 `save_queries` 一致）；加载损坏时把原文件
  改名为 `resources.json.bak` 并重建空文件（与 legacy queries 迁移同策略）。
- 所有用户输入的目录名/名称落盘前经现有 `sanitize_component`（lib.rs:1366）清洗，
  脚本目录路径拼接同样如此，杜绝 `..` 与非法字符逃逸 `<root>`。
- 新增 `ConfigStore::resources_path()`、`scripts_dir()`、`load_resources()`、`save_resources()`。

## 书签

- **添加**：连接树中表/视图行的右键菜单新增「添加书签」（放进书签根；也可在弹出的
  子菜单里选已有目录）。写入 {connection_id, database, schema, table, is_view}。
- **打开**：单击/双击书签 → 若该连接未连接则先连接（复用现有连接流程）→ 打开该表的
  数据网格（与树中打开表同一入口）。连接/库/表已不存在时条目**置灰**，点击提示 toast。
- 书签不跟随重命名（存的是名字快照）；表被删即悬空置灰，由用户自行删除。

## 看板（骨架）

- 根「看板」下可建多级目录与看板条目；新建看板 = 输入名称 + 一段 SQL + 图表类型
  （本轮用简单对话框或属性面板表单，图表类型下拉：柱状/折线/饼图，仅存储）。
- 双击条目打开只读详情页（名称、SQL 只读展示、图表类型），页面提示
  「图表渲染将在后续版本提供」。
- 条目可重命名、删除、移动到其他目录。

## 脚本

- 根「脚本」= `<root>/scripts/` 目录；新建目录 = 建子目录；新建脚本 = 创建
  `<目录>/<名称>.sql` 空文件并打开；双击 `.sql` 用现有 SQL 编辑器打开
  （文件路径作为标签页标识，复用文件打开路径）。
- 右键：新建目录 / 新建脚本 / 重命名 / 删除 / 移动到…（改名即 move 文件）。
- 现有按数据库的「查询」功能不动；两者并存，入口不同（树内 查询 文件夹 vs 资源区 脚本 根）。

## 交互（资源区通用）

- 三个根固定不可删、不可重命名；根下目录/条目右键菜单：
  **新建目录 / 新建条目 / 重命名 / 删除 / 移动到…**（移动到… 弹目录选择列表，含根）。
- 目录支持展开/折叠（点击箭头或双击），展开状态存 `expanded` / `scripts_expanded`。
- 删除有确认对话框（删除目录连带其下全部内容，文案注明）。
- 重命名用行内输入框（与连接树分组重命名同一交互）。
- 键盘：上/下移动选中、Enter 打开、F2 重命名、Delete 删除（能复用现有 keymap 命令就复用）。

## 国际化

新增 t! key 全部补齐六语言（en / zh-CN / zh-TW / ja / ko / ru），key 前缀：
`sidebar.resources.*`（区标题、三个根名、菜单项、对话框文案、toast、占位提示）。

## 实现落点

| 部分 | 位置 |
| --- | --- |
| 存储（模型/读写/路径） | `crates/dbear-config/src/resources.rs`（新）+ `lib.rs` re-export |
| 资源树 UI 与交互 | `crates/dbear-app/src/app/resources.rs`（新，独立模块，不动 sidebar.rs 主体） |
| 上/下分区与折叠 | `crates/dbear-app/src/app/info_pane.rs` `SidebarHost` |
| AppView 状态接入（加载/保存时机、右键菜单分发、打开书签/脚本） | `crates/dbear-app/src/app/mod.rs`、`tree.rs`、`query.rs` |
| 添加书签菜单项 | `sidebar.rs` 表/视图行右键菜单（只加一个菜单项） |
| 文案 | `crates/dbear-app/locales/*.yml` 六文件 |

## 风险

- `SidebarHost` 是布局关键路径，改动需截图回归确认连接树滚动、搜索框、右键菜单不受影响。
- 资源树行交互（展开/重命名/右键）与连接树的行 id 体系并存，注意事件 id 前缀区分
  （`res-` 前缀），避免与 `group-`/连接行 id 冲突。
- 脚本文件名清洗：重名冲突（同目录同名）需在新建/重命名/移动时检查并提示。
- 书签打开依赖连接流程的异步回调，需沿用现有「连接成功后打开对象」的路径，
  避免重复打开或连接失败后残留状态。
