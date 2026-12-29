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
MySQL / SQLServer / SQLite / Redis / Access 七种数据库。DBeaver 是插件化 Java 全家桶
(40+ 数据库、任务调度、Mock 数据、云集成、团队协作),超出该定位的部分在文末「明确不做」
一节集中列出,不再逐条标注 ➖。

## 1. 连接管理

| DBeaver 功能 | DBear | 状态 | 备注 |
| --- | --- | --- | --- |
| 多数据库驱动 | 七库 + ODBC 通用网关 | ✅ | 驱动全部静态链接进单 exe |
| 连接向导 + 高级参数 | 连接表单(查询超时/连接超时/keepalive/只读安全模式) | ✅ | `form.advanced.*` |
| 测试连接 | 测试连接 | ✅ | `form.test_connection` |
| 密码加密存储 | 加密存储 | ✅ | dbear-config |
| SSH 隧道 | SSH 隧道 | ✅ | dbear-tunnel |
| 连接复制 | 复制连接(预填全部参数) | ✅ | `connection.copy` |
| 连接备注 | 连接级 + 库级备注(树中灰字显示、可搜索、右键设置) | ✅ | #79 库级;连接级同架构(`6a46e57`) |
| 连接颜色标记 | 环境色:整棵子树着色 + 选中左缘色条(右键颜色子菜单) | ✅ | 参考 Navicat |
| 连接分组文件夹 | 树分组 + 组内新建/改名/拖拽整理 | ✅ | `groups` |
| 连接删除保护 | 删除确认对话框(清理备注/页签/展开状态) | ✅ | |
| 单击/双击打开 | 可选(`single_click_open`);树目录行单击即展开(库/模式/表分支,只展开不收起,收起靠箭头),双击打开——对齐 DBeaver 树导航(`af95449` 之后的树交互修复) | ✅ | DBeaver 双击 |
| 连接级/表级注释覆盖 | 连接级 + 库级 + 表/视图级备注(树中灰字、tooltip、可搜索、右键设置,仅存本地) | ✅ | 库级 #79;表级 `0944dc4` |

## 2. 连接树 / 导航器

| DBeaver 功能 | DBear | 状态 | 备注 |
| --- | --- | --- | --- |
| 连接 ▸ 库 ▸ 模式 ▸ 表三段式树 | PG 按此结构:「数据库」文件夹 ▸ 库 ▸「模式」文件夹(2026-12-14 设计稿) | ✅ | |
| 物化视图独立文件夹 | schema 下「物化视图」分类(relkind `m` 不再混入视图) | ✅ | DBeaver Materialized Views |
| 序列文件夹 | schema 下「序列」分类,首次展开查询 `pg_sequences`(`schema.name`) | ✅ | DriverCapability::Sequences |
| Oracle 导航树 | 连接直挂 DBeaver 结构:「模式 / 全局元数据 / 存储 / 安全」文件夹;模式内 表/视图/物化视图/索引/序列/队列/类型/包/存储过程/函数/同义词/模式触发器/表触发器/数据库链接/Java/作业/调度器/回收站,目录项懒加载为只读列表 (`e59056a`) | ✅ | 目录按当前账号可见的数据字典视图查询 |
| 管理 / 系统信息节点 | 连接级「管理(会话管理器/锁管理器)」+「系统信息」两个文件夹 | ✅ | PG 专属 |
| 数据库级目录节点 | 事件触发器/扩展/存储/角色 + 访问方法/编码/排序规则/语言/可用扩展 | ✅ | 真实目录查询,全部 psycopg2 实测过 |
| 分区展示 | 树「分区」文件夹(顺序对齐 DBeaver:列→约束→外键→索引→分区→触发器)+ 表属性页分区信息(分区键/子句/父表) | ✅ | |
| Redis 命名空间树 | 键前缀命名空间文件夹 | ✅ | KeyValue 能力驱动 |
| 树内搜索 | 树搜索(高亮、强制展开、命中库/连接/表/备注) | ✅ | |
| 树多选 + 批量右键 | 多选(Ctrl/Shift)+ 组菜单 | ✅ | |
| 导航树对象大小 | 表/视图/物化视图行右侧**统计条**:50px 边框内按兄弟最大值比例填充 + 右对齐格式化大小,悬停提示磁盘对象大小(对齐 26.x `StatisticsNavigatorNodeRenderer.drawObjectStatistics`,条/框色用主题 border ≈ `statisticsFrameColor`);各引擎口径:PG `pg_total_relation_size`、MySQL data+index、SQLServer 全索引页、Oracle 表段、SQLite `dbstat`;随后台 `table_statuses` 加载补齐 (`9503a56`) | ✅ | 跨引擎数字不可横向比较;PG 分区父表显示 0;兄弟最大值随快照预计算(`table_max_size`) |
| 连接状态角标 | 驱动标右下 9px 角标:已连接绿勾(`OVER_SUCCESS`)/连接失败红叉(`OVER_ERROR`,下一次尝试即清);驱动标恒全彩不再随断开变灰(26.x `DBNModel.getStateOverlayImage` + `DriverIconStyle` 注释既定方向) | ✅ | 断开无角标;连接中为行尾 spinner |
| 连接行主机提示 | 行右缘斜体灰字 `host:port`(`DataSourceUtils` + `NAVIGATOR_SHOW_CONNECTION_HOST_NAME`),用户备注移入 tooltip;无地址的文件库回退显示备注 | ✅ | |
| 连接 tooltip | 逐行显示 名称/主机/数据库/用户/备注/只读(`navigator_provider_element_tooltip_datasource_*`) | ✅ | `ui::lines_tooltip` 多行组件 |
| 连接环境色 | 行背景=连接色、选中行 3px 直角描边(`TreeBackgroundColorPainter`,方角化)、子树仅左缘 3px 竖条(`DefaultNavigatorNodeRenderer`),替换 Navicat 式整子树淡彩底 | ✅ | |
| 库/模式行加粗 | database/schema 行 SEMIBOLD(`treeAndTableFontBold` 经 `DBNUtils.isDefaultElement`) | ✅ | |
| 过滤框范围与开关 | 过滤框右侧两钮:「仅显示已连接」开关(`NavigatorHandlerConnectionFilter`,图标 filter_all↔filter_connected)+ 对象范围循环钮(`NavigatorHandlerFilterObjectType`:连接▸目录▸对象,图标与占位提示随档位切换);连接范围只列连接行、容器范围止步库/模式行、对象范围保持逐对象匹配 | ✅ | `DatabaseNavigatorTree.TreeFilter.isMatchingNeeded` 三档机械翻译;settings 持久化 `navigator_filter_text/type/connected`(`NavigatorStatePersister`) |
| 搜索防抖与多词 | 200ms 防抖(`FilteredTree` 刷新任务默认值;Esc 立即清空);查询按空白/`\|`/`,` 拆词 OR 匹配(`TextMatcherExt`);保留 `.` 限定名穿透与备注匹配 | ✅ | |
| F4 打开对象 | 树上下文 F4=打开(与 Enter 同为 `tree.open`) | ✅ | DBeaver F4=`org.jkiss.dbeaver.core.object.open` |
| 拖拽整理(组/连接) | 连接拖入组、组排序 | ✅ | |
| 展开/收起状态记忆 | 会话恢复(`expanded_connections`/`expanded_databases` + `restore_session`) | ✅ | |
| 表/视图/函数对象列表 | 表/视图/函数主页签(带列布局、字段筛选) | ✅ | DBeaver 无此栏,DBear 保留 Navicat 风格;`9fbcdf5` 起不再固定为常驻页签,从连接树双击库进入 |
| 元数据全局搜索 | 工具栏「数据库搜索」+ 菜单 查找 → 搜索…(Ctrl+H)/数据库元数据:连接+库范围、类型勾选、点击结果打开表/例程 (`bfeada3`) | ✅ | PG/MySQL/SQLServer/Oracle/SQLite;Redis/Access/ODBC 提示不支持 |
| 作业(调度任务)节点 | — | ➖ | 无调度后端 |

## 3. 数据网格

| DBeaver 功能 | DBear | 状态 | 备注 |
| --- | --- | --- | --- |
| 单行底部状态栏 | 单行合并:刷新 ▸ 保存 ▸ 取消(独立醒目带文字按钮) ▸ 行编辑(编辑单元格)/添加/复制/删除 ▸ 行导航(首行/上一行/下一行/末行) + 获取所有数据 ▸ 计算/记录视图/分组/编辑表单/导出/Show SQL ▸ 配置齿轮(Options → 表格) ▸ 结果集提取大小输入框 ▸ 行数标签(编译计数图标) ▸ 选中统计 ▸ 已获取状态 | ✅ | 按 DBeaver `ResultSetViewer.createStatusBar0` / `resultsetViewer.bottom` 机械翻译;底部 SQL 状态栏移除,Show SQL 按 DBeaver 位置放在网格顶栏最左侧(查询结果网格位于底栏,弹层只读可复制 SQL 编辑器,待提交 UPDATE/DELETE 实时预览);同栏结果过滤 SQL 表达式输入(Enter/▶ 应用,✕ 清空,生成真实 WHERE);页码分页(首页/上一页/页码/下一页/末页 + `/ N`)与「限制记录」上拉菜单已移除;底栏与窗口状态栏保持分离,高度紧凑;保存/取消/Show SQL 悬停色按各自色系派生,全部内置主题正文对比度 ≥ 4.5:1,修改后未保存项数以蓝色徽标突显(`5f12a63`) |
| 行数标签(千分位、`+` 截断) | `10,000` / `10,000+` / 没有数据 | ✅ | 同上 |
| 状态文本「N 行已获取 - 耗时」 | `{n} 行已获取 - {耗时}` | ✅ | 同上 |
| 选中统计「行数/列数/单元格数」 | `行数: X, 列数: Y, 单元格数: Z` | ✅ | 同上 |
| 表格视界最大化(数据页排版) | 属性/数据子页签并入网格工具栏(-22px)、横向滚动条仅横向溢出时占位(不溢出时 -14px)、行高 24→22px/列头 22→20px、新开/恢复的表默认落在数据页、查询结果区默认按窗口半屏高度(240~560px)并按窗口自适应且结果页签栏带最大化/还原按钮;属性页与数据页共用同一尺寸的 属性/数据 开关,侧栏标题栏新增收起按钮,列宽计算预留类型图标/排序/漏斗空间使字段名完整显示,页签标题占满剩余宽度、关闭叉固定页签最右侧内边距 (`a0d4cf4`, 修复 `4d504c9`, `84574aa`, `10f50bf`) | ✅ | 表格优先原则;菜单栏/标题栏、窗口状态栏/网格底栏保持各自独立;查询结果区最大化时隐藏编辑器,把整块编辑区让给结果网格 |
| 单元格值对齐(数值/时间右对齐) | `GridColumnAlign` 按类型推导数据值对齐(数值/日期时间右对齐、布尔居中、其余左对齐);列头名称恒左对齐、紧跟类型图标(DBeaver `GridColumnRenderer` 从左侧 `bounds.x` 画列名),不随数字列右对齐,避免窄列列名与类型图标间拉开空隙(`e8e1954` 曾让列头随动,已修正) | ✅ | 对齐 DBeaver 26.0.2 `GridColumnRenderer.paint` 列名固定左起;排序徽标/漏斗仍按用户要求贴列右缘 |
| 布尔列勾选框渲染 | 图标模式居中渲染 DBeaver 原生 `checked`/`unchecked`/`checked_null` 图标(true 勾选,false 未勾选,NULL 用 checked_null 图标——26.0.2 中与未勾选同形);文本模式按 `BooleanStyleSet` 输出已选中/未选中/空值各自的自定义文本、对齐、字体与颜色;SQL Server `bit`、SQLite 声明 `BOOLEAN` 同样支持;单击按当前暂存值循环 true → false → NULL → true(NULL 首击为 true),来源值不变也能连续切换 (`1811061`) | ✅ | DBeaver `GridCellRenderer`/`BooleanStyleSet`/`toggleBooleanValue`;SQLite BOOLEAN 绑定 1/0,PostgreSQL 等原生布尔绑定 true/false |
| NULL 显示 | 留白(与 DBeaver 默认一致) | ✅ | |
| 行号列 + 点击整行选中 | 行号列,宽度随位数自适应;常态用表头底色、选中行(含选中单元格的行)用选中列头底色,行分隔线延伸过行号列;当前行保留标记与主题色行号;点击整行选中 (`1811061`) | ✅ | DBeaver `GridRowRenderer`/`selectedRows` |
| 表格绘制与交互对齐 | 单元格悬停 12% 对比色叠底 + 对比色边框,焦点单元格(活动选区光标)同框(网格聚焦 2px、否则 1px);选中单元格在非默认底色上按 15% 正常色 + 85% 选区色混合,含选中单元格的行其余单元格叠 25% 选区色;含选中单元格的列与焦点列列头使用选中列头底色,焦点列带边框;左上角点击全选;双击列宽把手自动适配(`GridColumn.pack`:表头含注释行 + 已加载值最宽 + 外键箭头预留,夹在列宽上下限);排序图标 Ctrl+点击强制 ASC、Alt+点击强制 DESC、普通点击三态循环;http(s) URL 单元格左侧显示链接图标,点击在系统浏览器打开 (`1811061`) | ✅ | 按 DBeaver 26.0.2 `LightGrid`/`GridCellRenderer`/`GridColumnRenderer`/`GridRowRenderer`/`SpreadsheetPresentation` 机械翻译;悬停仅在单元格变化时重绘并做弹层/视口保护,链接图标与状态 id 仅 URL 单元格创建 |
| 网格内查找/替换 | Ctrl+F 打开/关闭浮层(表头下方贴网格右上):当前单元格文本预填、多行自动开启在选区内查找;区分大小写(Ctrl+Shift+C)/正则(Ctrl+Shift+P)/全词(Ctrl+Shift+D,正则时禁用)/在选区内查找(Ctrl+Shift+I);Enter/Shift+Enter 与上下按钮按行优先循环查找并滚动定位;查找会话期间匹配单元格以 `grid_match_bg` 高亮(选中格保留选区色),选区内非匹配行用选区底色,无效正则红色 `!` 提示;Ctrl+R 展开替换栏,Enter 替换当前格全部匹配并跳到下一个、Ctrl+Enter 全部替换,正则支持 `$1` 分组引用,普通查找按字面替换;编辑走可撤销暂存(新增行直接改暂存值,生成列/只读/待删除行跳过);Esc/Ctrl+F/✕ 关闭并恢复打开前选区 (`2428ef0`);Find All「仅显示匹配项」(查找栏漏斗图标 / 搜索框 Ctrl+Enter)按 DBeaver `ResultsetFindReplaceOverlay`/`SearchQuickFilterInfo` 过滤已加载行:按当前查找文本与区分大小写/正则/全词选项匹配任一可见单元格(NULL 与空字符串跳过,暂存编辑优先,二进制按十六进制文本),仅显示匹配行并重排行号,待新增行保持可见;默认输入时自动过滤(250ms 防抖),右键漏斗在「输入时过滤」与「显式应用」之间切换(settings.json `grid_find_all_interactive` 默认开),浮层底部显示「自动获取行已禁用」提示;关闭浮层/取消勾选/清空文本恢复全部行,选区、在选区内查找范围与查找起点按行标识重映射,查找导航/替换/在选区内查找均作用于过滤后的行 | ✅ | 对齐 DBeaver `FindReplaceOverlay`/`ResultsetFindReplaceOverlay`/`SpreadsheetFindReplaceTarget`/`SearchQuickFilterInfo`/`ResultSetModel.quickFilter`;非交互模式勾选后不保持勾选态与 DBeaver 一致;过滤期间翻页/刷新/过滤变化会关闭浮层并恢复全部行 |
| 网格显示选项(表格页) | 5 个默认关闭开关(settings.json 持久化):**显示空白字符**(左对齐文本空格→`·`、换行→`¶`、Tab→`»`、控制字符→名称,特殊符号 50% 混合淡色高亮)、**标记单元格值出现位置**(单选格时其他同值且值类别一致的单元格 `grid_match_bg` 高亮,含暂存/新增行)、**数据类型着色**(数值/日期时间/字符串/布尔/二进制取主题网格类型文字色,规则/选中/查找/空值优先级按 DBeaver)、**显示列位置**(列头追加自然序 `(n)` 并自动加宽列)、**显示属性排序**(可排序列常显排序图标);另有:过滤条件列头按 `getFont` 变 BOLD;文本宽于列宽或多行时单元格悬浮显示完整值 tooltip(250 字符 + `...`) (`df5b54d`) | ✅ | 对齐 DBeaver `GridCellRenderer.SPECIAL_CHARACTERS_MAP`/`colorizeDataTypes`/`RESULT_SET_MARK_CELL_VALUE_OCCURRENCES`/`RESULT_SET_SHOW_COLUMN_POS`/`RESULT_SET_SHOW_ATTR_ORDERING`/`getCellToolTip`;单元格 OpaqueId 零分配 |
| 网格表现与行为偏好(表格页) | 补齐 DBeaver 网格偏好(settings.json 持久化,默认值与 DBeaver 一致):**显示奇数行背景**(默认开)+ **行批大小**(默认 1,按 `rowNumber % (batchSize*2) < batchSize` 划分奇偶批次)、**高亮选中单元格所在行**(默认开,关闭后不再给该行其余单元格叠 25% 选中底色)、**布尔值显示为勾选框**(默认开,关闭后按普通文本左对齐显示)、**单击切换布尔值**(默认开,关闭后布尔格走普通选择/双击行为)、**数值右对齐**/**日期时间右对齐**(均默认开,对应 `getCellAlign` 的 `rightJustifyNumbers`/`rightJustifyDateTime`)、**双击行为**(默认原地编辑,可选不操作/打开值编辑器/原地编辑/复制值/复制并粘贴值)、**内联编辑回车后移动**(默认关,Enter 下移、Shift+Enter 右移并继续编辑下一格)、**按值计算列宽**(默认关,忽略列名按单元格值定宽,对齐 `OPTION_EXCLUDE_COLUMN_NAME_FOR_WIDTH_CALC`)、**最大默认列宽 %**(默认 30,按 `LightGrid.packColumns` 对超出视口占比的宽列收紧并分配剩余宽度)、**布尔值样式**(DBeaver `BooleanStyleSet`:Options → 表格 → 布尔值样式,图标模式使用 DBeaver `checked`/`unchecked`/`checked_null` 图标,文本模式为已选中/未选中/空值三态分别配置文本、对齐、字体(常规/加粗/斜体)与颜色,空文本回退 `[v]`/`[ ]`/`[NULL]`,网格与记录视图同时生效,存 settings.json `boolean_style`);记录(表单)视图同步右对齐与布尔勾选设置 | ✅ | 对齐 DBeaver 26.0.2 `PrefPageResultSetPresentationGrid`/`ResultSetPreferences`/`SpreadsheetPresentation.getCellAlign`/`getCellBackground`/`GridColumn.pack`/`LightGrid.packColumns`/`Spreadsheet.DoubleClickBehavior`/`BooleanStyleSet`/`PrefPageMiscellaneous`;布尔样式颜色输入为 `#RRGGBB` 文本(空=主题默认) |
| 结果集提取大小(fetch size) | 表格分段大小默认 200(底栏「结果集提取大小」输入框可改,上限 200,000);滚动到最后已加载行自动取下一段,「获取所有数据」追加其余行;SQL 编辑器查询仍受进程级 `QUERY_ROW_LIMIT`(默认 10000,设置可改/不限)截断提示 | ✅ | 对齐 DBeaver `RESULT_SET_MAX_ROWS` / `readNextSegment` / `readAllData` / `RESULT_SET_AUTO_FETCH_NEXT_SEGMENT`(默认开);短段仍直接得出精确总数;DBeaver 快捷键 `Ctrl+Alt+Shift+←`/`Ctrl+Alt+←`/`Ctrl+Alt+→`/`Ctrl+Alt+Shift+→`、`Ctrl+Alt+N`、`Ctrl+Shift+=` |
| 结果分页 | 无页码分页:按 DBeaver 分段累积加载(首段 200 行,滚动到末行自动加载下一段,获取所有数据一次追加);底栏为行导航 + 获取所有数据 + 结果集提取大小输入框;Redis key 页保留紧凑上一页/下一页 | ✅ | 对齐 DBeaver LightGrid 无页码、`readNextSegment`/`SpreadsheetPresentation.validateDataPresence` 自动续段;已加载行常驻内存,返回顶部不再查询;追加分段保留暂存编辑/删除/新增行/选区/撤销历史,虚拟列排序重排合并后的行 |
| 打开表首屏加载与行数统计 | 打开数据表优先加载首段(默认 200 行):隐藏信息面板不再后台查询表状态/DDL,外键/表状态等后台元数据查询延后到首段返回后;不再自动后台 `COUNT(*)`(对齐 DBeaver 自动行数统计默认关闭),总行数未知显示 `200+`,点击行数标签按需统计总行数;刷新/写后重载按已加载分段数重新加载并保留滚动位置;会话恢复按保存的已加载分段数加载;无用户排序时保持引擎自然序(对齐 DBeaver 默认 `OrderingPolicy.DEFAULT`),默认查询超时 300 秒 (`595cce2`) | ✅ | 大表首屏更快;短段仍直接得出精确总数;筛选/刷新/写入后旧总数按需失效或复用;页码分页已由滚动分段加载取代 |
| 单元格原地编辑 | 原地编辑 + 暂存 + 保存/取消 + 未保存计数 | ✅ | 虚拟/生成列只读(可复制,不可编辑),粘贴/填充/设 NULL 跳过 (`e754745`);Oracle 无主键表以 ROWID 作行标识,DATE/TIMESTAMP 按绑定格式归一化,空值新增行用 `VALUES (DEFAULT, …)` (`e754745`);Oracle 数字列按原生类型绑定,不受 `NLS_NUMERIC_CHARACTERS` 影响,超长 NUMBER 精确往返,BINARY_FLOAT 最短文本显示 (`c799573`) |
| 单元格自动保存开关 | **恒手动保存**(2026-12-15 移除自动保存):编辑/删除/新增全部暂存,仅 保存(✓)/Ctrl+S 写库 | ➖ | 用户要求必须手动确认;DBeaver 的对应偏好不引入 |
| 网格编辑撤销 | 暂存步骤撤销栈(保存/刷新时清空) | ✅ | |
| 添加/复制/删除行 | DBeaver 行快捷键与插入位置:Alt+Insert 在选中行后添加空行、Shift+Alt+Insert 在选中行前添加、Ctrl+Alt+Insert 复制选中行到选区后、Ctrl+Shift+Alt+Insert 复制到选区前(多行按连续选区成块插入,复制跳过自增/生成列),Alt+Delete 暂存删除选中行;右键菜单 + 工具栏;删除为暂存标记(整行红底 + `×`),新增行绿底 + `*`,保存时一次提交 | ✅ | 暂存模型,比 DBeaver 的即时删除多一层确认;对齐 DBeaver `ResultSetViewer.addNewRow` 的分区插入与 `deleteSelectedRows` |
| 网格保存事务与乐观并发 | 保存(✓/Ctrl+S)把全部暂存的删除/新增/修改作为**一个原子单元**写库(`apply_row_changes`):六引擎单连接单事务,语句按 DBeaver persister 顺序 DELETE→INSERT→UPDATE(主键可在行间移动),全部语句成功才提交,任一失败整体回滚;UPDATE/DELETE 以行标识**原始值**定位(无主键用 Oracle ROWID/虚拟键/全列,NULL 键 `IS NULL`),受影响行数 `== 0` 即乐观锁冲突,中止保存并报「The database reported 0 affected rows …」(对齐 DBeaver 零行警告文案;>1 行按 DBeaver 不校验);失败后暂存编辑/新增/删除原样保留,重试不会丢改动;MySQL 文本协议代理路径同包事务,StarRocks(无事务)与 ODBC 拒绝手动提交的驱动按序执行并保留逐句校验 | ✅ | 对齐 DBeaver `DBDResultSetDataUpdater`(语句顺序/WHERE 原始值/savepoint 失败回滚);逐句乐观锁校验为超出 DBeaver(仅零行软警告)的路线图要求增强 (`RowChanges`) |
| 生产环境守护 | 连接高级页「环境」标签(开发/测试/生产 快捷档 + 自由文本,`ConnectionOptions.environment`),树 tooltip 增环境行;标记为**生产**的连接(DBeaver 内置 `prod` 连接类型的 `confirmExecute`/`confirmDataChange`)开启两道守护:①**保存预览**(SavePreviewDialog 机械翻译):网格保存前列出 新增/修改/删除 行数与目标表,红色「写入数据库」才落库;②**执行确认**(confirmQueryExecution 机械翻译):SQL 编辑器/组查询/运行 SQL 文件/表属性 DDL 四条路径在执行前扫描语句,含改数/改结构语句(非 SELECT,sqlparser 判定,`isSelectQuery` 语义;SET/SHOW 等会话语句豁免)时列出语句预览,红色「全部执行」续跑;两个弹窗 Esc/Enter 均取消,取消不执行 | ✅ | 对齐 DBeaver `DBPConnectionType`(prod 类型守护设置)与 `ResultSetViewer.applyChanges`/`SQLQueryJob.confirmQueryExecution`;DBeaver 的逐条确认(skip/yes-to-all)在 DBear 以「整批一次确认」呈现(执行粒度不同);smart-commit/auto-close 类型设置不引入(DBear 无事务工具栏) |
| 审计日志 | 选项 → 安全:审计日志开关(默认关,对齐 DBeaver `qm.storeLogs`)+ 保留天数(默认 90,`qm.historyDays`);开启后执行过的每条语句追加到数据目录 `logs/dbear_sql_YYYY-MM-DD.log`(Eclipse-log 形状 `!ENTRY/!MESSAGE/!SUBENTRY`,对齐 DBeaver `QMLogFileWriter`),记录 连接/库/SQL(截断 4000 字符)/行数/耗时/错误;启动与应用设置时按保留天数清理旧文件(`purgeOldLogs`);写入点:SQL 编辑器与组查询语句级(成功与失败)、运行 SQL 文件、表属性 DDL、网格保存,以及全部对象管理/直写路径(设计器保存与新建表、属性页列编辑/表属性/对象权限、例程/视图保存与删除、导入向导建表与批量行写入、备份恢复、建/删库与模式、清空/截断/删除/重命名表、Redis 键创建与 TTL、账号保存/删除、对象权限管理);审计失败静默吞掉,不影响查询 | ✅ | 对齐 DBeaver QM 文件日志(格式/默认关/保留窗口;DBeaver 在语句层覆盖全部路径,DBear 以类型化驱动调用为主故逐路径记语句形状摘要 `-- ...`);DBear 内存执行历史(2000 条)已有,持久化历史数据库(CE 版无)不引入 |
| 大结果集:流式/服务端截断/keyset/按需连接 | **流式**:六引擎 fetch_page 逐行流式解码(不先物化驱动行)+ 200 行分段滚动续读(对齐 `readNextSegment`/`validateDataPresence`),`MAX_LOADED_ROWS` 100 万与单请求 20 万双上限;**服务端截断**:表页/分段 SQL 显式 `LIMIT`(服务端),查询网格 `query_row_limit`(默认 1 万)截断 + 状态行提示;**keyset 段读**(路线图增强,DBeaver 无 keyset——其默认「增长窗口重读」offset 归零):纯升序用户排序 + 主键 tie-break + 末行键非 NULL 时,续段改 `WHERE (排序列,主键) > (末行值) ORDER BY 排序列,主键 LIMIT n`(MySQL/PG/SQLite 元组比较,SQL Server/Oracle OR 链展开,ORDER BY 自动补 tie-break 列),深页不再 OFFSET 全表扫描;降序/混合方向排序(seek 谓词全是 `>` 只定位升序键之后的行,降序下会重读表头)、NULL 键、无主键、虚拟列排序、ODBC·Redis 网关回退 OFFSET 段读;**按需连接**:显式点击才建连、连接 Arc 复用 + 各引擎池化、目录元数据懒加载(对齐 DBeaver 懒连接;自动重试/keep-alive/空闲断开不引入) | ✅ | 对齐 DBeaver `JDBCTable.readData`(流式分段)/`RESULT_SET_MAX_ROWS`;截断点差异:DBeaver 可选 JDBC `setMaxRows`/SQL LIMIT 改写,sqlx 无等价(流中断破坏连接游标状态,Oracle 除外),故用户查询保持读完丢弃;keyset 为超出 DBeaver 的路线图要求 (`PageRequest.seek`) |
| 命令面板 / 快速打开 | 快速打开(Ctrl+Shift+D,对齐 DBeaver `org.jkiss.dbeaver.core.object.goto` `GotoObjectDialog`):居中浮层,输入即筛**树中已加载**的全部连接的表/视图/例程(DBeaver 为活动连接的服务端全 schema 搜索,DBear 客户端走已加载目录,服务端全库搜索由 全局搜索 Ctrl+H 承担),LIKE 语义匹配(`*` 任意段、`?` 单字符、大小写不敏感、隐式尾通配),结果按限定名字母序、上限 1000(`GotoObjectDialog.MAX_RESULT_COUNT`),行 = 类型图标 + `名称 - 连接/库/限定名`(灰后缀,同 DBeaver 的 StyledString QUALIFIER);Enter 打开(表/视图→数据网格,例程→例程编辑器);输入 `>` 前缀切**命令模式**(DBeaver 无自有命令面板,透传 Eclipse Quick Access Ctrl+3,DBear 以 keymap 全部 103 条命令自建):名称/ID 过滤,行尾显示当前键位,Enter 经 action 分发执行;键盘 ↑↓/Enter/Esc,鼠标点行,取消键 Cancel 按钮 | ✅ | 对齐 DBeaver `GotoObjectDialog`(键位/匹配/上限/排序/行样式)+ Eclipse Quick Access 语义;差异:范围=已加载目录(非服务端全 schema)、单选(DBeaver 多选)、快捷键提示含 DBear 键位;命令与对象混合列表(对象在前) |
| 网格右键菜单 | 对齐 DBeaver 原版菜单结构:复制(Ctrl+C) / 高级复制... / 复制为(INSERT 语句、列名、行号) / 粘贴(Ctrl+V) / 高级粘贴... / 生成 SQL(SELECT/UPDATE/DELETE,`db51df0`) / 筛选(按值过滤、单元格的值/自定义/剪贴板的值操作符、IS NULL/IS NOT NULL、删除列过滤器、保存/重置默认筛选器、移除所有过滤/排序、自定义过滤...) / 排序(Order by ASC/DESC/取消) / 导航(引用导航子菜单 + 第一页/上一页/下一页/最后一页/计算总行数) / 编辑(编辑值、设为 NULL、设为默认值(按列类型标注 空字符串/零/假/当前时间)、重置单元格修改、添加记录(Alt+Insert)、复制行(Ctrl+Alt+Insert)、删除记录(Alt+Delete)、从上一行复制(Ctrl+D)、从下一行复制(Ctrl+Alt+D)) / 视图(自定义颜色...) / 布局(记录视图、计算面板) / 虚拟结构 / 导出数据... / 刷新;查询结果与 Redis 概览不显示服务端筛选/排序项 (`2b72ab0`) | ✅ | 整行语句、按主键定位、方言感知引号;子菜单按 DBeaver 原版分组顺序 |
| 列头值过滤器 | 列头弹窗值列表过滤(搜索/全选/反选/清空/应用),弹窗贴对应列头下方 (`27e8d3f`) | ✅ | `grid_value_filter`;列菜单“按数值过滤”行与 Ctrl+F11 也打开它 |
| 列头菜单(列漏斗) | 列头漏斗常驻显示,点击在指针处打开列菜单(DBeaver `showColumnMenu`):Order by 列 ASC/DESC(已排序列显示“取消按列排序”,当前排序在右侧打勾)、按数值过滤(Ctrl+F11 打开值清单)、单元格的值 / 自定义 / 剪贴板的值 三组 `=` `<>` `>` `<` `LIKE`(按列类型给出,与 DBeaver 默认操作符一致;数值列无 LIKE;剪贴板的值取系统剪贴板文本,空白时不显示)、可空列的 `IS NULL` / `IS NOT NULL`、删除“列”的过滤器、保存过滤设置 / 重置默认筛选器(按连接+库+表存 settings.json `grid_saved_filters`,设置版本 25,重新打开表时自动套用)、移除所有过滤/排序、自定义过滤...(排序/过滤设置对话框:Where 条件多行 + 排序字段,排序字段按列名校验并指出无法识别项);有过滤的列漏斗高亮;F11 打开当前列菜单,重载后仍停留在上次操作的列,显式选中单元格后以选中列为准 (`8feb4c1`, 剪贴板值 `2b72ab0`) | ✅ | DBeaver 的“单元格的值”/“自定义”/“Clipboard”是子菜单;DBear 用分组行 + 过滤值对话框简化,菜单项与快捷键(F11 / Ctrl+F11)一致 |
| 条件过滤构建器 | 顶栏结果过滤 SQL 表达式输入(DBeaver 的 `Enter a SQL expression to filter results`,Enter/▶ 应用,✕ 清空;支持 `AND`/`OR` 等原始 SQL 条件);筛选动作的具体 SQL 同步到筛选框(列漏斗/值清单/引用过滤等结构化筛选与已输入表达式合并为一棵过滤器树,筛选框镜像其方言 SQL,自定义过滤对话框的 Where 也取同一文本);生成的 SQL 与 Show SQL 共用同一渲染:数值列字面量不再套引号、单子节点分组与唯一表达式不加多余括号、含顶层 AND/OR 的表达式与其它条件组合时才加一层括号 (`2b72ab0`);Oracle DATE/TIMESTAMP 列的过滤条件与 Show SQL/筛选框/自定义过滤统一渲染为 NLS 无关的 `TO_DATE`/`TO_TIMESTAMP`/`TO_TIMESTAMP_TZ` 字面量，过滤值绑定容错解析 `YYYY/MM/DD`、`YYYY.MM.DD`、单位数月/日、12 小时制与 ISO 时区写法并校验日历合法性，避免 ORA-01843(not a valid month);值清单勾选 `NULL` 生成 `IS NULL`(或 `IS NULL OR col IN (...)`)而非绑定字符串 `'NULL'`;原可视化过滤构建器(且/或、分组、日期选择器、可调宽度;栏位下拉贴字段下方,列表带类型图标/字段名/数据类型,支持搜索、方向键/Enter/Esc、点击外部关闭、单击选中即应用 `2d5d83f`)按用户要求整体移除:工具栏漏斗按钮、筛选面板渲染与状态、单元格/列头右键“筛选”入口一并删除 (`10c7a57`, `c949aeb`) | ✅ | 对齐 DBeaver 表达式过滤;Show SQL 与实际查询均带上同一 WHERE;工具栏保留表达式输入、导入导出与字段筛选;表头漏斗“值清单”过滤保留 |
| 筛选栏内容辅助(联想补全) | 顶栏结果过滤输入框输入时自动联想(DBeaver 筛选栏 content assist):按光标前正在输入的词匹配,先列名(前缀优先、再包含,按显示顺序)后 WHERE 关键字(AND/OR/NOT/NULL/IS NULL/IS NOT NULL/LIKE/IN/BETWEEN/EXISTS);列名行显示类型图标+列名+数据类型(对齐 DBeaver 弹窗),关键字行仅文字;字符串字面量内不联想;候选首项默认高亮,Enter 直接补全首项或单击接受,上/下方向键移动,Esc/点击外部/失焦关闭,弹层不抢输入框焦点;Ctrl+Space 或空词按 Down 列出全部列与关键字(首项高亮);列名仅当所有引擎都能裸读时裸写,否则按连接方言加引号;复用 gpui-kit `Input::list` 弹层(`TextInput` 新增通用 `decorate`/`on_key` 钩子) (`28cd5d2`, `19ba374`) | ✅ | 对齐 DBeaver 26.0.2 筛选栏内容辅助;关键字为常用 WHERE 集合,非完整补全列表 |
| 字段筛选(列布局) | 字段筛选 + 搜索内全选/反选 | ✅ | |
| 排序构建器 | 排序面板(启用/方向/拖拽排序/增删;字段下拉对齐 DBeaver 栏位选择器 `4274a3a`)按用户要求整体移除:工具栏排序按钮、排序面板渲染与草稿状态 (`ac70403`) | ✅ | 对齐 DBeaver 表头排序:保留列头点击三态(ASC→DESC→取消)多键排序;列菜单 Order by 行与自定义过滤对话框的排序字段同样排序;Show SQL/导出仍带当前 ORDER BY |
| 选中区域数值求和 | 求和(Excel 风格,多选矩形去重) | ✅ | |
| Excel 式网格编辑(复制粘贴/剪切/填充/Ctrl+D/默认值/重置) | **复制/粘贴**:Ctrl+C 复制选区(TSV,含列/行分隔符的单元格自动加引号,应用内剪贴板保留 NULL),Ctrl+V 解析引号与多行单元格、单值填充选区、溢出自动新增待行;右键「高级复制...」(Ctrl+Shift+C)/「高级粘贴...」(Ctrl+Shift+V) 与「使用最近设置的高级复制」(Ctrl+Shift+Alt+C) 对话框:列/行分隔符、引号字符、复制表头、复制行号、给单元格值加引号/始终加引号、值显示格式(显示/可编辑/数据库原生)、复制为 HTML 选项;粘贴选项卡:插入多行、插入新行(在选区前插入待提交行)、忽略引号、插入 NULL 及自定义 NULL 标记;设置持久化到 settings.json `grid_copy_settings`/`grid_paste_settings`(设置版本 29);**Ctrl+X** 剪切(复制后把可写选中格暂存为 NULL);**Ctrl+D / Ctrl+Alt+D** 从上一行/下一行复制值(按 DBeaver `copyRowValues` 的连续选区分区规则,跳过自增/生成列);**Ctrl+Backspace** 设为默认值(字符串=空串、数值=0、布尔=false、日期时间=当前时间);**Esc** 重置选中单元格的暂存修改; **Ctrl+R** 放弃全部未保存更改;**高级复制实写**:「复制为 HTML」按 `copySelection` 生成 `<table border="1">` 的 `<thead>`/`<tbody>` 并在 Windows 剪贴板同时写入 `CF_HTML`(HTML Format)与 CF_UNICODETEXT,「值显示格式」按 `DBDDisplayFormat` 实际转换(显示:NULL→`[NULL]`;可编辑:NULL→空,普通 Ctrl+C 默认;数据库原生:日期时间字面量加单引号,其余原样);记录视图高级粘贴「插入新行」为超出现有记录的粘贴列创建待提交新记录并插入记录视图记录列(表格页网格原有语义保留);填充柄支持纵向、横向(按行延续数字/日期序列或循环重复)及对角拖拽,预览高亮扩展区域并整块选中 | ✅ | 对齐 DBeaver 26.0.2 `SpreadsheetPresentation.copySelection`/`parseGridLines`/`pasteFromClipboard`/`ResultSetViewer.copyRowValues`/`ResultSetHandlerMain`(`CMD_CELL_SET_DEFAULT`/`CMD_CELL_RESET`/`CMD_REJECT_CHANGES`/`EDIT_CUT`)/`ResultSetCopySettings`/`ResultSetPasteSettings`/`AdvancedCopyConfigDialog`/`AdvancedPasteConfigDialog`/`JDBCDateTimeValueHandler`;HTML 复制补齐了 DBeaver 源码缺失的最后一行 `</tr>` 闭合;非 Windows 平台仅写纯文本;原生值格式对非日期时间类型保持文本(DBear 单元格值为驱动返回的文本) |
| 复杂值展开("Visualize complex columns") | PostgreSQL 数组/复合类型(及任意声明为 `type[]` 的列)单元格显示展开/折叠图标:折叠显示原生字面量(空数组留白),展开显示 `[N]` 并在数据行下插入子行(行号 `1.1`/`1.2`/`1.1.1`,同一行多个展开列共享子行,其他列留白),数组子行显示元素值,复合类型子行以 `字段名: 值` 显示;**多层递归展开**:展开状态按 `(行, 列, 嵌套路径)` 记录(`LightGrid.RowLocation`),多维数组、数组内复合元素、复合内的数组/嵌套复合均可继续展开,子行按 DBeaver `collectNestedRows` 前序插入,孙行仅在其直接父行同列已展开时显示该列(否则留白);**行号栏行级展开器**(`GridRowRenderer` 展开/折叠 chevron,点击展开/折叠该行全部可展开列,双击行号切换,无展开器行保留图标槽);子行可选中/复制(Ctrl+C 得子值)、不可编辑且文本按层级缩进 5px;`Alt+Space`(DBeaver "Open link")对当前格切换布尔、展开/折叠任意层级复杂值或打开 URL;`Space` 切换布尔/展开折叠当前复杂格,`+`/`=` 展开、`-` 折叠当前复杂格(`LightGrid` 键处理);**记录视图**支持字段行的数组/复合展开(每个记录列独立展开、值列显示展开图标、字段名栏行级展开器/双击,复合字段行标签为字段名、数组元素行标签为 1 起序号,子行文本缩进,子行只读可选中复制);Find All 快速过滤时只保留匹配父行的子行,重载/排序/过滤清空展开;PostgreSQL 驱动从 `pg_type`/`pg_attribute` 解析数组/复合/域类型元数据(表列与查询结果),其他引擎按 `[]` 后缀推断数组;**设置项** `grid_visualize_complex_columns`(Options → 表格 → 可视化复杂列,默认开启,settings.json 版本 31),关闭后不解析复杂值、不显示展开图标与子行(显示原始字面量) | ✅ | 对齐 DBeaver 26.0.2 `SpreadsheetPresentation.getCellInfo`/`formatValue`/`LightGrid.toggleRowExpand`/`collectNestedRows`/`GridRowNested`/`GridRowRenderer`/`toggleCellValue`/`PostgreValueParser`/`PostgreDataType`/`ModelPreferences.RESULT_TRANSFORM_COMPLEX_TYPES`/`TransformComplexTypesToggleAction`(UI 开关对应 Preferences 的 "Visualize complex columns");限制:复合类型用带字段名子行近似 DBeaver 的嵌套列头(行号栏为 `父行.子序号` 点分路径),展开的复杂子行与 DBeaver 一样只读(不做嵌套值编辑),记录视图子行只读(复制支持) |
| 只读网格标识 | 只读标签 | ✅ | |
| 记录(表单)视图 | 编辑表单(行表单 + JSON 文档视图、字段高度记忆、密码显隐) | ✅ | |
| 表格/记录视图切换(Grid/Record) | 记录视图:选中行转置为列(左列字段名、右列各记录值,表头 `行 #N`),支持编辑/选择/复制/粘贴/设为 NULL/删除/Calc 统计,底栏按钮 + 右键菜单 + Ctrl+Alt+F7 (`7c66178`);字段行的数组/复合可展开(对齐 DBeaver 记录模式 `isAttributeExpandable`/`getChildren`:按记录列独立展开、`Space`/`+`/`-`、值列与字段名栏行级展开器,复合字段子行标签为字段名、数组元素为序号,子行只读、可选中复制,`grid_visualize_complex_columns` 开关同步控制) | ✅ | 对齐 DBeaver 26.0.2 Toggle Grid/Record view;DBeaver 用 Tab,DBear 的 Tab 是下一单元格,改用 Ctrl+Alt+F7;记录视图展开子行只读(无嵌套编辑) |
| 列头注释/类型显示 | 列头内联字段类型图标(123/A-Z 等,DBeaver 风格默认显示,不增加表头高度)+ `grid_show_comments` 开关(表头字段名下方显示备注);类型全名第二行移除(类型图标已承担,`grid_show_types` 设置随之删除);悬浮列头 tooltip 恒显示 字段名+类型+注释,记录视图表单字段名 tooltip 同样带类型与注释 | ✅ | 对齐 DBeaver 列头 tooltip(Description);展示备注默认关 |
| 值查看器(大文本/JSON) | 结果网格底部「数值查看器」面板(对齐 DBeaver `ValueViewerPanel`):底栏 值查看器 按钮 / Ctrl+Alt+F2 开关 / 右键 布局 子菜单;空态提示「选择一个单元格以查看/编辑值」与隐藏快捷键;跟随光标自动加载选中单元格,面板顶边可拖动调整高度并记忆(`grid_value_height`);**显示为** 下拉(`ContentTypeSwitchAction`):文本(`TextStreamValueManager`,可编辑)/ JSON(`JSONStreamValueManager`,语法高亮+行号,可编辑,自动识别 JSON 对象·数组与 JSON 列)/ 十六进制(`BinaryStreamValueManager`,字节转储限 256 KB)/ 图像(`ImageStreamValueManager`:PNG/JPEG/GIF/WebP/BMP/TIFF/ICO BLOB 预览+尺寸),按匹配度(PRIMARY/DEFAULT/APPLIES)自动选择并按列记忆(`grid_value_views`);**编辑器设置**:自动换行、自动格式化(`content.text.editor.auto-format`,加载 JSON 时美化)、保存紧凑值(`content.text.editor.minify`,JSON 写回时压缩);**编辑**:自动应用值(默认开,`RS_EDIT_AUTO_UPDATE_VALUE`,每次修改立即经网格暂存/撤销栈写入单元格,一次进入单元格的连续输入合并为一步撤销)/ 保存按钮与 Ctrl+Enter(自动应用值关时显式提交,切单元格/关闭面板时也会提交);**保存▾** 下拉含 保存 与 自动应用值 勾选;工具栏 设置为 NULL / 保存到文件 / 在外部编辑器中打开 / 从文件加载;头部 长度 计数、超长值只读截断并提示上限(`resultset.edit.maxtextsize` 等价:选项 → 表格 → 值查看器 → 文本显示上限,默认 1024 KB);Esc 隐藏、Tab 回到网格;F2/编辑单元格/编辑值 打开并聚焦编辑器;记录表单仍含日期选择、JSON 文档视图;设置版本 34 | ✅ | 对齐 DBeaver 26.0.2 `ValueViewerPanel`/`ContentPanelEditor`/`AbstractTextPanelEditor`/`JSONPanelEditor`/`ImagePanelEditor`/`TextStreamValueManager`/`JSONStreamValueManager`/`BinaryStreamValueManager`/`ImageStreamValueManager`/`ValueManagerRegistry`/`ContentValueManager`/`TextViewDialog`;差异:面板停靠在网格下方(同 Calc/分组面板,DBeaver 为右侧 Sash 面板文件夹),无 XML/HTML 视图(编辑器无对应高亮/DOM 预览),图像只读且不支持 GIF 动画/缩放平移,十六进制为只读转储(非可编辑十六进制编辑器),二进制单元格只读(网格写回为文本),「从文件加载」仅写入文本形式;未做参考值字典下拉(`ReferenceValueEditor`) |
| 计算列统计(分布) | Calc 面板:选中区域本地聚合 9 种函数(计数/去重计数/空值计数/求和/平均值/最小值/最大值/中位数/众数),函数添加/移除/重置,按列分组,数字/字符串比较切换,底栏 Σ 按钮 + Ctrl+Alt+F6 (`ad0ae14`) | ✅ | 对齐 DBeaver Calc 面板;分组面板见下行 |
| 分组(GROUP BY)面板 | 底栏分组按钮 / Ctrl+Alt+F5 打开数据网格下方的分组面板:按 DBeaver `SQLGroupingQueryGenerator` 生成并执行分组查询(表格页走过滤后的 `SELECT * FROM …` 原地改写,查询结果走 `FROM (<SQL>) src` 子查询包裹;函数别名按 `makeGroupFunctionAlias` 小写化、括号转下划线、重名/保留字加 `_N` 后缀;标识符按方言与 DBeaver 保留字表按需加引号);分组列与分组函数(默认 `COUNT(*)`,可加 `COUNT/SUM/AVG/MAX/MIN` 预设或自定义表达式)在「分组配置」对话框编辑(添加下拉/移除/清空/上移/下移);面板工具栏含默认排序(不排序/升序/降序,仅单 `COUNT(*)` 函数生效并 `ORDER BY <alias>`)、仅显示重复项(`HAVING COUNT(*) > 1`)、编辑分组列、移除选中分组列(点击结果表头选中,至少保留一个分组列与一个函数)、清除分组、占总行数百分比(追加 `COUNT(*)` 列并查询基础行数,按 Java `0.##%` 格式显示);**拖拽结果列头到分组面板**(表格与查询结果列头均可,拖入时面板高亮,重复列跳过,追加分组键后立即重跑);**分组结果次级排序**(点击分组结果列头循环 升序 → 降序 → 取消,表头显示排序图标,优先于默认 `COUNT(*)` 排序);**分组结果次级过滤**(面板过滤栏输入 WHERE 表达式,Enter 或 ▶ 应用、✕ 清空,分组查询包裹为 `SELECT * FROM (<分组 SQL>) gbq_ WHERE <表达式>`);刷新/过滤变化/保存重载时面板自动重跑,表格页翻页不重跑 | ✅ | 对齐 DBeaver 26.0.2 `GroupingPanel`/`GroupingResultsContainer`/`GroupingResultsDecorator`/`GroupingDataContainer.readData`/`GroupingConfigDialog`/`SQLGroupingQueryGenerator`/`PercentOfTotalGroupingAttributeTransformer`;过滤为单条 WHERE 表达式(非 DBeaver 完整数据过滤器面板/列头菜单),排序键按结果列名生成 `ORDER BY` |
| 数据着色(行/列规则) | 自定义颜色:每表持久化规则(列、操作符 =/<>/>/>=/</<=/LIKE/NOT LIKE/ILIKE/REGEX 或数值区间渐变,整行/仅当前列,前景/背景色 #RRGGBB + 快捷色板),网格与记录视图实时着色,右键单元格/列头入口 (`a9881b1`, 复核 `30f9d0e`) | ✅ | 对齐 DBeaver 26.0.2 Color Settings;规则存 settings.json(`grid_color_rules`,设置版本 22),查询结果按连接+SQL 记忆 |
| 引用表导航(References) | 引用导航:右键单元格/列头「引用导航」子菜单列当前表外键(跳转到被引用表并按关联列过滤,支持复合外键/SQLite 隐式主键/多选行 OR 过滤)与「引用本表的表…」弹窗(后台扫描引用当前表的表,点击跳转并按关联列过滤);外键单元格显示 ↗ 跳转按钮(DBeaver value hint);目标表复用/新开数据页签自动切到数据子页并应用过滤,脏数据走未保存确认;可编辑查询结果网格同样加载外键 (`91dc3c4`, 复核 `30f9d0e`) | ✅ | 对齐 DBeaver 26.0.2 Navigate Foreign Key/References;DBeaver 反向引用在菜单内嵌,DBear 用列表弹窗 |
| 虚拟键(虚拟唯一键/虚拟外键) | 虚拟结构:右键网格/列头「虚拟结构」子菜单与表属性「虚拟」页可编辑;虚拟唯一键(名称+列勾选)为无主键表提供行标识,保存 UPDATE/DELETE 与生成 SQL 改用第一个可用虚拟键作 WHERE 条件;虚拟外键(名称/目标表/源列/目标列,逗号分隔按序对应)并入引用导航(网格 ↗ 图标、引用导航子菜单、引用本表反向扫描);存 settings.json `grid_virtual_structures`(设置版本 27,按连接/库/表) (`c1e887d`, 复核 `30f9d0e`) | ✅ | 对齐 DBeaver 26.0.2 Virtual Structure 的 Virtual Unique Keys / Virtual Foreign Keys;列映射按顺序对应 |
| 虚拟列(表达式) | 表属性「虚拟」页/网格右键菜单「虚拟列…」编辑对话框(名称+表达式,实时校验解析),数据网格真实列尾追加计算列(函数图标+表达式 tooltip),按行求值(暂存/编辑中的值参与),NULL 显示空;自研小型表达式求值器 `grid_expr`(列引用/算术/比较/三值逻辑/字符串拼接/IF·COALESCE·LOWER·SUBSTR·ROUND 等 17 个函数,AST 缓存零依赖),存 `grid_virtual_structures.columns` (`3854111`);**参与排序/过滤/汇总/复制/导出**:点击虚拟列头按 DBeaver `toggleSortOrder` 规则客户端排序(升序→降序→取消,可多列,当前页内存稳定排序,排序后重载保持;NULL 按 `DBUtils.compareDataValues` 排末尾),列头漏斗打开值清单按求值结果客户端过滤(可与 Find All 组合),Find All 同时匹配虚拟列取值,整列/全选/拖动选择可包含虚拟列,复制(Ctrl+C/高级复制)输出虚拟列值,Calc 汇总与状态栏求和计入虚拟列,网格导出向导(字段勾选/当前页/整表分页)按行求值追加虚拟列(SQL 脚本导出与 DBeaver 一致跳过虚拟列,避免生成无效 INSERT);列头可拖边调整宽度、双击自适应列宽;虚拟列保持只读(对齐 DBeaver 自定义属性不写回 INSERT/UPDATE) | ✅ | 对齐 DBeaver Virtual Columns(JEXL)/`OrderingStrategy` 客户端排序/`ResultSetModel.resetOrdering`/`DBUtils.compareDataValues`;限制:记录视图暂不显示虚拟列,排序/过滤仅作用于当前已加载页(不生成服务端 SQL) |

## 4. SQL 编辑器与执行

| DBeaver 功能 | DBear | 状态 | 备注 |
| --- | --- | --- | --- |
| 语法高亮 | DBear 自研 SQL lexer 着色(注释/字符串边界语义正确) | ✅ | |
| 自动补全 | 补全(表/列/关键字,作用域感知);输入字母/下划线/`.` 及 SQL 分隔符(空格、逗号、括号)自动触发:输入 `SELECT ` / `WHERE ` / `FROM ` 后立即弹出字段或表候选(命中语句引用表的列优先),无需先键入首字母;Redis 命令/键补全保留 `:` `-` `*` 触发字符 (`2b72ab0`) | ✅ | 对齐 DBeaver 内容辅助,列按表自身字段顺序排在最前,其次常用关键字/表/其余关键字/函数 |
| SQL 编辑器布局与侧栏 | 按 DBeaver `SQLEditor.createPartControl`/`createControlsBar` 重排:移除查询页顶部 保存/美化SQL/导出结果 工具栏与 连接/库/模式/执行/事务 第二行工具栏(连接与模式的切换、事务提交/回滚统一由主工具栏的 活动连接/活动模式 选择器与事务组提供);编辑器左侧竖直工具栏上方为 执行 SQL 语句(`sql_exec`)/在新标签页中执行 SQL(`sql_exec_new`)/执行 SQL 脚本(`sql_script_exec`)/解释执行计划(`sql_plan`),运行中显示 取消活动查询(`sql_cancel`),下方为 输出/执行日志/变量/大纲 面板开关与 首选项 齿轮(打开 Options → 编辑器);编辑器右侧为可开关的辅助面板文件夹(宽度约窗口 25%,300–460px 夹取);下方结果区仍为可拖拽高度分栏,支持 切换结果面板(Ctrl+T)与 最大化结果面板(Ctrl+Shift+T) | ✅ | 对齐 DBeaver 26.0.2 `SQLEditor.createPartControl`/`createControlsBar`/`sqlEditor.side.top`/`sqlEditor.side.bottom`/`SQLEditorHandlerToggleResultsPanel`/`SQLEditorHandlerMaximizeResultsPanel`;DBeaver 工具栏配置默认隐藏的 执行脚本新标签页/多结果单页签/加载执行计划/导出数据 按钮未放入侧栏(执行脚本新标签页在 执行 菜单/右键菜单);事务进行中指示改由主工具栏事务监视框显示 |
| SQL 编辑器辅助面板(输出/执行日志/变量/大纲) | 左侧栏底部四个开关按 `showExtraView` 语义开关编辑器右侧面板页签(已打开时再点即关闭,页签可单独关闭):**输出** 为服务器输出控制台(内容见下行「服务端输出」);**执行日志** 对齐 `QueryLogViewer` 列 时间/类型/文本/耗时/行数/结果,列出最近一次运行的每条语句(时间按累计耗时推进,错误红色显示,成功显示「成功」);**变量** 对齐 `SQLVariablesPanel` 列 变量/值/类型,扫描当前脚本中的 `:name`(参数)与 `${name}`(变量),值取页签记住的绑定参数;按压行文本修订号缓存;**大纲** 对齐 `SQLEditorOutlinePage` 语义,列出脚本各语句的 行号/首行预览/引用表,点击条目跳转编辑器光标;执行日志/变量/大纲/输出默认快捷键仅 显示服务器输出(Ctrl+Shift+O),其余可在 Options → 快捷键 绑定(`query.show_execution_log`/`query.show_variables`/`query.show_outline`) | ✅ | 对齐 DBeaver 26.0.2 `SQLEditorOutputViewer`/`SQLLogPanel`/`QueryLogViewer`/`SQLVariablesPanel`/`SQLEditorOutlinePage` 与 面板/布局 菜单;限制:大纲用语句拆分+引用表近似语义树(非完整语义 AST 节点)、变量面板只显示脚本参数/变量且只读(在绑定参数对话框修改) |
| 服务端输出(数据库服务器输出日志) | 查询页签的 输出 面板对齐 `SQLEditorOutputViewer`/`SQLEditorOutputConsoleViewer`:每次运行结束后把服务器在语句执行期间发回的消息按到达顺序逐行列出——PostgreSQL `NOTICE`(`RAISE NOTICE`、`EXPLAIN` 计时行等,`PostgreServerOutputReader` 保留 Debug/Log/Info/Notice/Warning/Error 六级)、MySQL `SHOW WARNINGS`(`DefaultServerOutputReader` 的 JDBC `getWarnings` 等价:仅当上条语句 `warning_count` 非零才多一次往返,Level Note/Warning/Error → Info/Warning/Error)、SQL Server `INFO` token(`PRINT`、10 级以下 `RAISERROR` 与服务器自身通知;带编号的消息先列 `Msg N, Level L, State S, [Procedure P, ]Line X` 位置行;为此 SQL Server 补上 pinned 脚本会话)、Oracle `DBMS_OUTPUT`(`OracleOutputReader`:会话创建时 `DBMS_OUTPUT.ENABLE(1000000)`,运行后 `DBMS_OUTPUT.GET_LINE` 逐行读到空);顶部过滤行:消息搜索框(`filterText` 子串匹配)+ 严重性勾选过滤(`ConfigureSeverityAction`/`ToggleSeverityAction`;引擎声明了支持的级别才显示,PG 六级/MySQL 三级,Oracle·SQLServer·SQLite·Redis 无级别则隐藏)+ 复制/清除(右键菜单 清除 的等价按钮);控制台 monospace 字体、新消息自动滚到末尾(`scrollToEnd`),每个页签独立记录,最多保留 10000 行(控制台水位裁剪);面板未显示时来了新消息:工具栏 输出 按钮换成告警图标(`IMG_OUTPUT_ALERT`),并按偏好自动打开面板;偏好 Options → 编辑器:「在新消息上打开「输出」面板」(`OUTPUT_PANEL_AUTO_SHOW`,默认开)、「执行前清空日志」(`CLEAR_OUTPUT_BEFORE_EXECUTE`,默认关),设置版本 33 | ✅ | 对齐 DBeaver 26.0.2 `DBCServerOutputReader`/`AsyncServerOutputReader`/`DefaultServerOutputReader`/`PostgreServerOutputReader`/`OracleOutputReader`/`SQLEditorOutputViewer`/`SQLEditor.dumpQueryServerOutput`/`ServerOutputReader` job;底层驱动补丁(`[patch.crates-io]`):`vendor/sqlx-postgres`(上游把 NOTICE 只写日志,补 `PgConnection::take_notices`,每连接缓冲上限 10 万条)、`vendor/tiberius`(上游解码 `INFO` token 后丢弃,补 `QueryStream`/`ExecuteResult` 的 `take_messages`)、`vendor/sqlx-mysql`(暴露 OK/EOF 包的 `warnings` 计数);与 DBeaver 的差异:DBeaver 每 200ms 轮询并在语句执行中异步读取,本实现在每条语句执行完成后读取一次(长语句的消息在语句结束后出现;app 逐条执行脚本,故每条语句的 MySQL 警告都可见);SQLite/Redis/ODBC 无服务端消息;组查询不写输出面板;限制:输出行不支持鼠标拖选(复制按钮复制全部可见行)、Oracle `DBMS_OUTPUT` 读取与 SQL Server 消息未在真实实例上实测 |
| 查询执行命令与快捷键 | 对齐 DBeaver 执行命令:执行 SQL 语句(Ctrl+Enter)、在新标签页中执行 SQL(Ctrl+\,保留旧结果页签并追加新结果页签)、执行 SQL 脚本(Alt+X)、在单独的标签页中执行语句(Ctrl+Alt+Shift+X)、从该位置执行 SQL 脚本(Alt+P,光标所在语句至脚本末尾)、取消活动查询、选择行数(`SQLQueryTransformerCount`:MySQL 注入 COUNT、其余引擎去掉顶层 ORDER BY 后包裹 `SELECT COUNT(*) FROM (...) dbvrcnt`)、计算 SQL 表达式的值(`SQLQueryTransformerExpression`:`SELECT <expr>`,Oracle 追加 `FROM DUAL`)、解释执行计划(Ctrl+Shift+E)、格式化 SQL(Ctrl+Shift+F);规则查询与模板辅助保留;菜单 SQL 编辑器/编辑器右键菜单含 执行/文件/布局/面板 子菜单;导航 菜单新增 下一个查询(Alt+Down)/上一个查询(Alt+Up)/转到匹配的括号(Ctrl+Shift+[)/选择匹配的括号(Ctrl+Shift+]) ;切换块注释(Ctrl+Shift+/)、切换自动换行(Ctrl+Alt+Shift+W)、关闭结果标签页(Ctrl+Shift+\);行交换/上移/下移不再占用 Alt+↑/↓ 与 Ctrl+T 默认键(可自行绑定) | ✅ | 对齐 DBeaver 26.0.2 `SQLEditorHandlerExecute`/`SQLQueryTransformerCount`/`SQLQueryTransformerExpression`/`SQLEditorContributor` 与 plugin.xml 键位;限制:选择所有行(`SQLQueryTransformerAllRows`,不受行数上限)未做(查询行数上限仍是全局 Options 设置)、固定/重命名/分离结果标签页与多结果单页签堆叠未做;SQL 编辑器菜单保留 DBeaver 的 打开/近期/新建/控制台 入口 |
| SQL 编辑器上下文菜单 | 右键菜单按 DBeaver `SQLEditor.EditorContext` 分组为 执行(执行 SQL 语句/在新标签页中执行 SQL/执行 SQL 脚本/在单独的标签页中执行语句/从该位置执行 SQL 脚本/选择行数/计算 SQL 表达式的值/解释执行计划)、文件(保存 SQL 脚本)、标准编辑(撤销/剪切/复制/粘贴/全选)、格式化 SQL、切换块注释、布局(切换结果面板/最大化结果面板)、面板(输出/执行日志/变量/大纲) | ✅ | 原菜单仅 运行已选择的+撤销/剪贴板/全选;NativeMenu 子菜单对齐 DBeaver 弹出菜单结构 |
| 主标签栏溢出列表(chevron) | 主标签栏标签溢出时最右侧显示 DBeaver 式 `»` 按钮并计数未完整可见的标签数(对应 Eclipse `CTabFolder` chevron 的 `CTabItem` 未显示计数);点击在按钮下方打开下拉列表,按标签栏顺序列出全部打开的标签页(图标+标题+右侧关闭 ✕,当前标签加粗、未显示标签斜体,对应 `DBeaverPartList`/`BasicPartList`),点击条目激活该标签并滚动到可见位置,点击 ✕ 直接关闭该标签(不激活)并收起列表;支持方向键/Enter 选择与 Esc/外部点击关闭;移除原标签栏两侧左右滚动箭头,标签条固定在左侧不横向滚动——左侧标签永不隐藏,仅右侧溢出部分裁剪隐藏并计入 chevron 计数 | ✅ | 对齐 DBeaver 26.0.2 `DBeaverCTabFolderRenderer`/Eclipse `CTabFolder` chevron 与 `DBeaverStackRenderer.showAvailableItems`/`DBeaverPartList`;限制:列表按标签显示顺序而非 MRU 排序、无输入过滤框 |
| 多语句多结果页签 | 多结果页签:每条结果集一个带关闭按钮的 结果 N / 执行计划 N 页签(可关闭当前页签或点击 ×,关闭后剩余页签自动重编号);按 DBeaver 默认 `SHOW_STATISTICS_ON_EXECUTION=FOR_MULTIPLE_QUERIES` 条件显示 统计 页签(多语句/无结果集/失败/跳过语句/组查询时显示,单条成功 SELECT 仅显示结果页签);在新标签页中执行 SQL/在单独的标签页中执行语句 会保留旧页签并追加新结果页签 | ✅ | 对齐 DBeaver `QueryProcessor` 结果/统计页签命名与 `MultiTabsQueryProcessor` 多页签;限制:未做结果页签固定/重命名/分离与多结果单页签堆叠(`SingleTabQueryProcessor`);组查询仍按连接分页 |
| 受影响行数提示 | `受影响行数:{count}` | ✅ | |
| 多语句上限/出错停止 | `max_statements_per_run` / `stop_on_error` | ✅ | |
| SQL 安全检查(危险 SQL 拦截) | Options → 安全页 11 条规则(关闭/确认/禁止,默认开启)+ 连接高级 继承/启用/关闭;SQL 编辑器、组查询、解释执行计划、运行 SQL 文件执行前全量预检,命中汇总弹窗,禁止级不发送 (`0287df4`, 复核 `a737293`) | ✅ | DBA 视角规则:无条件 UPDATE/DELETE、WHERE 恒真、删库/对象、TRUNCATE、ALTER TABLE、账号权限、实例管理(含 SET @@GLOBAL/PERSIST)、服务器文件访问(含 COPY 文件、LOAD_FILE、pg_read_file、UTL_FILE)与可选无界 SELECT;sqlparser 解析 + 词法兜底,无法解析按确认;确认按页签稳定 id 恢复;不拦截设计器/导入等 UI 生成 SQL,Redis 不纳入 |
| 执行计划 | 各库方言 EXPLAIN:PG/MySQL 原生、SQLite `EXPLAIN QUERY PLAN`、Oracle `EXPLAIN PLAN FOR`+DBMS_XPLAN、SQLServer `SHOWPLAN_ALL`;PG/Oracle/SQLServer 解析成节点树表 (`8cdacd4`) | ✅ | Redis/Access/ODBC 提示不支持 |
| 格式化 SQL | 菜单 编辑 → 格式 → 格式化 SQL、SQL 编辑器右键菜单与 格式化 SQL(Ctrl+Shift+F) | ✅ | DBeaver `content.format` 默认绑定 |
| 生成 SQL(SELECT/UPDATE) | 对象级「生成 SQL → 新查询」+ 网格选中行生成四种语句 | ✅ | `db51df0` |
| 多光标 | 编辑器多光标 + 「选中所有出现」(快捷键可配) | ✅ | `query.select_all_occurrences` |
| 撤销/重做 | 编辑器撤销/重做 | ✅ | |
| 自动换行 | `editor_word_wrap` 开关 | ✅ | |
| 行号 | `editor_line_numbers` 开关 | ✅ | |
| Ctrl+滚轮字号 | `editor_ctrl_wheel_zoom` | ✅ | |
| 查询历史(Query Manager) | History 主页签(执行过的语句) | ✅ | |
| 保存的查询(书签) | Queries 主页签(本地查询文件) + 查询资源书签 | ✅ | |
| 编辑器内查找/替换 | Ctrl+F 查找 / Ctrl+H 替换 / Esc 关闭(gpui-kit 内置) | ✅ | 无头回归测试验证(`1e5d527`) |
| 事务模式(自动/手动提交) | 主工具栏事务组(提交/回滚/自动提交/事务监视框/事务日志)承载事务操作,查询页签继承连接级默认;手动模式语句跑在同一钉住会话的事务里(方言 `BEGIN`,Oracle 隐式),事务进行中由主工具栏事务监视着色与 自动提交/手动提交 开关提示;关页签/断开连接自动回滚,事务中禁切连接/库/模式 (`661eb6b`);主工具栏事务模式开关为连接级默认(新查询页签自动继承),数据网格/对象页签上也可切换(按活动页签对应连接生效,连接的空闲页签同步) | ✅ | PG/MySQL/SQLite/Oracle;SQLServer/Redis/Access/ODBC 不提供;网格编辑仍走暂存-保存(不进事务);原查询页第二行工具栏已按 DBeaver SQL 编辑器布局移除,不再重复放置事务控件 |
| SQL 模板/自动替换 | Options → SQL 模板 页(DBeaver SQL Editor → Templates):模板列表 + 新建/删除/恢复默认 + 名称/上下文/描述/模板内容编辑;**内置模板**对齐 `templates/default-templates.xml` 与 `oracle-templates.xml`(`scount`/`swhere`/`scgb`/`sob`/`sf` + Oracle `curtime`);用户模板、内置覆盖与内置删除记录持久化到 settings.json `sql_templates`(设置版本 32)。模板变量按 `SQLContext.evaluate` + Eclipse JFace 语法解析:`${table}`/`${column}`/`${schema}`/`${catalog}`/`${type}` 从补全目录取值(表/列默认第一项,列依赖 `${table}`),`${col:column(table)}` 支持带参列解析,全局变量 `${cursor}`/`${selection}`/`${word_selection}`/`${line_selection}`/`${dollar}`/`${date}`/`${time}`/`${year}`/`${user}`。SQL 编辑器菜单「补全模板名称」(Ctrl+Alt+Space,`query.assist_templates`)打开仅模板补全列表:按 `template_matches_dialect`(`sql` / `sql_<provider>`)与名称前缀过滤,按显示串排序,选中后替换为展开 SQL | ✅ | 对齐 DBeaver 26.0.2 `SQLTemplateStore`/`SQLTemplatesRegistry`/`SQLCompletionProcessor.makeTemplateProposals`/`SQLEntityResolver`/`SQLContainerResolver`/`SQLAttributeResolver`/`SQLDataTypeResolver`;变量取首候选直接展开(无 Eclipse linked-mode 逐变量切换),补全插入时不带选区文本 |
| 参数绑定(:var) | 执行前「绑定参数」对话框:`:name` 按方言绑定为字符串字面量(MySQL 转义反斜杠,PostgreSQL 用 `E'...'`),`${name}` 原样替换;值按页签记忆预填,参数在编辑器/信息日志着色;仅 SQL 页签生效(Redis/文档命令不扫描);字符串/注释/dollar 引文/`::` 转换/数字时钟/数组切片 `arr[:2]`/PG `E'...'` 转义串内不误识别;组查询按目标方言分别绑定,参数扫描取全部实时目标方言并集 (`eb480ab`, `d95b379`, `742bc59`) | ✅ | |

## 4.1 AI 助手与本地 MCP

| 功能 | DBear | 状态 | 备注 |
| --- | --- | --- | --- |
| AI 助手聊天页 | 主工具栏「AI 助手」页签:连接/数据库选择、附带数据库结构开关、流式对话、代码块复制/「插入查询页签」;SQL 只入页签不执行 | ✅ | `ai.rs`/`ai_view.rs`/`ai_options.rs`;对齐 DBeaver AI Assistant 的 Chat 面板与 "execute in new console" 思路,但按用户要求严格只读:无任何 SQL 执行/写入/删除工具 |
| Chat Completions / Responses API 兼容 | OpenAI 兼容 `chat/completions` 与 `responses` 两种接口;设置页可选 自动/Chat/Responses,自动模式在端点不支持时回退;SSE 流式与非流式 JSON 均支持 | ✅ | 对齐 DBeaver `OpenAIClientChat`/`OpenAIClientResponses` + `OpenAiAPIStreamConsumer`;API Key 存加密 `secrets.json` |
| 本地 MCP 服务(给 Agent 调用) | `Options → AI 助手 → 本地 MCP 服务`:默认关闭,仅 `127.0.0.1` + Bearer token(加密保存),Streamable HTTP `POST /mcp` JSON-RPC 2.0,另提供 `DBear.exe mcp` stdio 桥;设置页复制 stdio/HTTP 配置 | ✅ | 对齐 DBeaver 本地 MCP 能力概念;`mcp.rs`;工具:`list_connections`/`list_databases`/`list_tables`/`describe_table`/`propose_sql` |
| Agent 安全边界 | 无 SQL 执行/写入/删除工具;`propose_sql` 仅把 SQL 文本填入新查询页签并返回 `executed: false`;单元测试断言工具目录无执行类工具 | ✅ | `docs/ai-mcp.md`;连接需在 DBear 中打开(不静默后台连库);提示词明确禁止声称执行 |
| HTTP 代理(标准环境变量) | AI 助手请求与在线更新检查/下载自动走代理环境变量:https 目标读 `https_proxy`/`HTTPS_PROXY`、http 目标读 `http_proxy`/`HTTP_PROXY`,两者都回退 `all_proxy`/`ALL_PROXY`;`NO_PROXY` 支持精确主机/后缀(`.example.com`/`example.com`)/端口限定/`*` 与 IPv6 字面量;代理地址仅接受 `http://[user:pass@]host[:port]`(Basic 认证),非 http scheme 或非法值静默直连,代理拒绝 CONNECT 时错误信息带状态码 | ✅ | 对齐 DBeaver 26.0.2 JVM 系统代理能力(`java.net.useSystemProxies` Native provider 读取系统/环境变量代理)的等价实现:`http_io.rs` 在 TCP 连接层统一接入,https 走 CONNECT 隧道(证书仍对目标域名校验)、http 改写绝对请求行,调用方(AI/更新)零改动;DBeaver 连接级 SOCKS 代理(`GlobalProxySelector`)不涉及(dbear 驱动原生直连不走 HTTP) |

## 4.2 看板 / 结果图表 / 实例监控

| DBeaver 功能 | DBear | 状态 | 备注 |
| --- | --- | --- | --- |
| 资源看板(Dashboards) | 侧栏资源面板「看板」:绑定连接与数据库、名称/SQL/图表类型(柱状/折线/饼图)编辑与保存,详情页自动运行一次并可用「刷新」重跑,GPUI 自绘条形图/折线图/饼图(多数值列自动多系列、饼图带图例与百分比),显示行数/耗时/截断提示,未绑定/未连接/错误分别提示;连接与数据库存 `resources.json`(`connection_id`/`database`,旧文件缺字段默认回退) | ✅ | `charts.rs`+`resources.rs`;替代此前「图表渲染将在后续版本提供」占位;SQL 仅由用户在看板页显式运行 |
| 查询结果图表 | 结果页签栏右侧「图表」开关:把当前结果网格切换为柱状/折线/饼图,可切换图表类型与分类列(X,自动或指定可见列),其余数值列自动成为系列(全数值结果按行序多系列),按网格当前可见列/顺序取值,空数据提示;切换结果页签/重新执行后分类列自动复位 | ✅ | 对齐 DBeaver/常见 SQL 工具的结果可视化习惯;`charts.rs`+`query_view.rs`;不修改网格数据 |
| 实例监控仪表板 | 主工具栏「监控」页签 + 连接树右键「实例监控」:顶部选择已打开的连接,2 秒自动刷新(可关)/手动刷新,F5 刷新;按引擎预置只读状态指标:PostgreSQL 服务器会话/每秒事务数/块 I/O(逐条对齐 DBeaver `ext.postgresql/plugin.xml` dashboard 定义与 SQL),MySQL Traffic/InnoDB data/InnoDB memory/Queries/Key Efficiency/会话分布(对齐 `ext.mysql/plugin.xml` 含 `SHOW GLOBAL STATUS` 键映射与 Key Efficiency 公式),SQL Server 会话/每秒事务数/每秒批处理请求/阻塞请求,Oracle 会话/每秒事务数/块 I/O;指标卡显示最新值、多系列折线历史(约 5 分钟)或会话分布柱状快照、单指标错误独立显示;不支持的引擎给出提示 | ✅ | `monitor.rs`;对齐 DBeaver `ui.dashboard` 的 `DatabaseDashboards` 视图与 `DashboardRendererTimeseries` 的 value/delta(每秒增量)语义;未做 DBeaver 的可拖动卡片布局/自定义周期/图表外观设置对话框 |

## 5. 对象信息与 DDL

| DBeaver 功能 | DBear | 状态 | 备注 |
| --- | --- | --- | --- |
| 对象属性页(详细信息) | 属性页(表状态/库选项/服务器信息) | ✅ | |
| DDL 源码页 | 属性面板 DDL 视图:**可编辑编辑器 + 底部操作栏(执行脚本/格式化/复制/刷新,执行走 pinned 会话逐条执行+SQL 安全预检,成功后刷新 DDL/状态/树)**(`ead81e6`, `38cd030`) | ✅ | Redis/文档库隐藏执行按钮 |
| 属性面板底部操作栏 | **常驻底栏**(DBeaver `ItemListControl.fillCustomActions` + `contributeStandardEditorActions` + `ProgressPageControl` 的机械转译):**[刷新 \| 保存 \| SQL 预览 \| 撤销] + 页级行动作(创建新列/删除列等,按页映射)+ [MySQL/MariaDB 列页:置顶/上移/下移/置底] + [筛选设置 \| 列配置] + 状态文案 + 右侧计数(「N 项」/「没有任何项」)+ 最右侧**搜索**图标(点击展开搜索框,按行名实时过滤,支持 DBeaver LIKE 通配 `%`/`_`/`*`/`?`,✕/Esc 关闭);**筛选设置**对话框(启用复选 + 包含/排除掩码,整名匹配,同 DBeaver `DBSObjectFilter`);**列配置**对话框(勾选列显示、必需列 `#` 锁定、恢复默认,存 settings.json `props_hidden_columns`,设置版本 30);搜索/筛选影响编辑页行显示与计数;横跨类别列表+内容区,所有页恒在(焦点无关,任意处 Ctrl+S 同效);**切到属性页签自动进入编辑态——内容可直接修改、底部保存**(ODBC/Access 无 schema 支持则静默只读);非 dirty 时保存禁用灰显(同 DBeaver);保存成功后自动重建会话保持可编辑;撤销 = 还原草稿并留在编辑态(未保存更改先弹确认,DBeaver `confirm.entity_reject` 语义);刷新重载属性文档并重建会话。行动作同时在网格右键菜单(`ContextTarget::PropsPage`,无动作页不弹空菜单);保存亦绑定页级 **Ctrl+S**(query/designer/row-form 的内层 Ctrl+S 遮蔽);表 tab 标题带未保存 ` *`。历史:`5a5258a` 首版底栏 → `4359d07` 误拆(源码核查漏了 ItemListControl 链,用户 DBeaver 截图纠错)→ 按真实结构恢复+增强 | ✅ | DBeaver 的「打开」(打开选中子对象编辑器)与「展开折叠」(约束/外键/索引页内联列树)在 DBear 扁平属性网格中无对应交互,未做;MySQL 列排序仅 MySQL/MariaDB 列页显示 |
| 表编辑器列页(可视化列编辑) | 数据表属性 → 列页:切到属性页签即进入可编辑网格(名称/类型/长度/小数/默认值/注释双击单元格就地编辑,非空/主键/自增勾选切换),底栏/右键「创建新列」「删除列」增删,保存 = 底栏按钮或 Ctrl+S 直接落库(差异 ALTER,与设计器同源 `table_schema_script`+`save_table_schema`),SQL 预览对话框只读可复制,保存后刷新属性页/网格/树并保持可编辑 (`38cd030`) | ✅ | 查询结果网格与 Redis 不提供编辑 |
| 表编辑器索引/外键/约束页(可视化编辑) | 数据表属性 → 索引页(名称/列逗号分隔/类型/注释,PK 只读镜像,唯一勾选切换)/外键页(名称/列/被引用模式·表·字段/删除时/更新时,改引用表清空被引用字段)/约束页(唯一键+检查约束两区块,空名留给引擎自动命名),共用同一编辑会话,底栏/右键创建、删除删选中行,一次保存生成整表差异(`37b7f0c`) | ✅ | 校验空名/重名/空列/空表达式;主键索引不可删 |
| 表编辑器触发器/分区页(可视化编辑) | 触发器页(名称/时机/事件/语句就地编辑,底栏/右键创建删除触发器,校验按方言区分:MySQL 拆分语义要求有名行全字段,其余引擎要求语句非空)/分区页(`PARTITION BY …` 子句单格编辑,右键「编辑分区」进入,仅 MySQL/MariaDB,其余引擎只读)(`2292de9`) | ✅ | sqlite 补齐 `table_schema_trigger_sql` 触发器差异(此前编辑保存静默无效) |
| 表/列注释编辑 | 表设计器 Comment 页签;列页注释单元格就地编辑(`38cd030`) | ✅ | |
| 权限查看/编辑 | 权限管理器(privilege_manager):对象/库/Schema/表级权限矩阵、预设、SQL 预览与保存;SQL Server 支持数据库/`SCHEMA::` Schema/对象作用域,PostgreSQL/Oracle/SQL Server 支持 `WITH GRANT OPTION`(逐权限「转授」开关,矩阵读取 grantable,PG `REVOKE GRANT OPTION FOR`,Oracle revoke+regrant,SQL Server `GRANT ... WITH GRANT OPTION`/`REVOKE GRANT OPTION FOR`),被移除账号自动 REVOKE;MySQL 使用 `GRANT OPTION` 伪权限 | ✅ | 对齐 DBeaver ACL 编辑器按引擎目录;差异由驱动的 `privilege_catalog`/`object_privilege_matrix`/`object_privileges_sql` 实现 |

## 6. 表设计器

| DBeaver 功能 | DBear | 状态 | 备注 |
| --- | --- | --- | --- |
| 列/索引/外键/唯一键/检查约束/触发器编辑 | Fields/Indexes/ForeignKeys/UniqueKeys/Checks/Excludes/Rules/Triggers 页签,全部内联编辑 | ✅ | PG 另有排除约束 |
| 类型默认长度、ON UPDATE CURRENT_TIMESTAMP | #84/#89 | ✅ | |
| 设计器撤销 | `designer.undo` | ✅ | |
| ER 图 | — | ➖ | 用户明确不做 |
| 设计器 DDL 预览/同步脚本 | 设计器 SQL 预览页可切换「更改脚本」(保存时将执行的 ALTER 同步脚本,含触发器语句)与「完整 DDL」(当前编辑后的完整 CREATE TABLE 脚本),工具栏提供复制与保存为 `.sql` 文件;新建表使用占位表名预览,保存前可检查全部结构变更 | ✅ | 对齐 DBeaver 对象编辑器 Persist Changes/DDL 预览;脚本由各引擎 `table_schema_script` 生成 |

## 7. 视图 / 例程编辑器

| DBeaver 功能 | DBear | 状态 | 备注 |
| --- | --- | --- | --- |
| 视图编辑器(定义/预览) | 新建/编辑/保存/预览/删除视图 + 只读 SQL 预览 | ✅ | `view.rs` |
| 视图执行计划 | `explain_view` 页签 | ✅ | |
| 存储过程/函数编辑器 | 例程编辑器:定义页 = 完整可编辑 SQL 编辑器(高亮/补全/查找),保存 = drop 原例程 + 执行 `CREATE`,Ctrl+S 同效;信息页含属性/时间戳/definer/安全模式 | ✅ | 基线自带 (`5aabc80`);MySQL/PG/Oracle/SQLServer 全生命周期测试 `live_routine.rs`;SQLite/Redis/Access 无存储过程;DBeaver 的参数表格可视化编辑未做(定义编辑是主路径) |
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
| 权限矩阵编辑 | 权限管理器按引擎目录编辑:对象/库/Schema/表级细粒度权限、预设、拒绝(SQL Server)、转授选项(PostgreSQL/SQL Server/Oracle),SQL 预览与实际执行一致;SQL Server Schema 作用域与权限矩阵已补齐 | ✅ | 同「权限查看/编辑」 |

## 10. 数据传输 / 备份

| DBeaver 功能 | DBear | 状态 | 备注 |
| --- | --- | --- | --- |
| 数据导出 | 导出向导(整表/当前页):xlsx/csv/sql/txt/json/markdown/html/xml;表格网格导出携带当前筛选/排序(「全部筛选记录」分页导出,主键作并列 tiebreaker,当前页快照保持所见即所得;无效筛选节点按驱动规则剪枝) | ✅ | JSON/MD `82c212a`;HTML/XML `e536a18`(输出形状对齐 DBeaver 的 HTML/XML exporter);筛选导出 `7815bc5`,评审修正 `d95b379`;已选来源导出不再重复选表 `db8a447` |
| 数据导入 | 导入向导(可从网格发起):Excel(xlsx/xls/xlsm/xlsb/ods)、CSV、Text、JSON(数组/对象/NDJSON,嵌套值转 JSON 文本)、XML(重复记录元素/属性)、SQL(INSERT/REPLACE 脚本,支持多表/多行/列名列表,兼容 `''` 与反斜杠转义/`E'...'`);CSV 自动识别分隔符/编码,自动建表按目标引擎映射类型并规范化日期时间 | ✅ | 常用格式与 DBeaver 导入向导对齐(DBUnit 等专用格式未做);Excel/CSV 修复与引擎类型映射 `db381b4`(PostgreSQL 18 实机导入验证) |
| 备份/恢复(mysqldump 等) | Backups 主页签(备份配置/文件,dump/还原) | ✅ | dbear-backup/dump |
| 任务调度(定时备份) | — | ➖ | 无调度后端 |
| 数据比较/同步 | —（已移除） | ➖ | 用户取消（2026-12-22）：Sync 主页签、数据比较/同步窗口、传输配置（transfers.json）与相关快捷键/core 差异辅助函数已全部移除；DBeaver 无对应功能，来源为 Navicat 定位 |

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
| Preferences 分页 | Options 窗口:常规/数据/编辑器/安全/快捷键/表格/AI 助手/更新/关于 | ✅ | |
| 在线更新检查 | 帮助 → 检查更新…(对齐 `CheckForUpdateAction`)打开「版本更新」对话框(对齐 `VersionUpdateDialog`:当前版本/最新版本/更新说明、详细信息…/升级…、失败提示与重试);Options → 更新 页:当前版本、自动检查更新(DBeaver `ui.auto.update.check`,默认开;启动约 2 秒后后台检查,发现新版本弹窗并可「忽略版本」不再提示)、GitHub 代理地址下拉(默认 `https://github.com/yunluo/DBear`,可切换 `https://gh.gitcafe.ink/yunluo/DBear`)、立即检查(页内显示结果/更新说明及详细信息…/升级… 按钮);关于页提供检查更新入口;设置版本 35(`update_repo_url`/`update_auto_check`/`update_ignored_version`) | ✅ | 对齐 DBeaver 26.0.2 `DBeaverVersionChecker`/`WorkbenchInitializerUpdateCheck`/`VersionUpdateDialog`/`UpdatePreferencesConfigurator`/`WinZipInstaller`;GitHub REST `releases/latest`(镜像走 `api.<host>`,链接改写为镜像域名),API 限流或失败时回退 `/releases/latest` 重定向仅取版本号并按发布命名推导安装包地址;「升级…」下载 `DBear-<版本>-windows-x64.zip`(跟随 GitHub 签名 CDN 重定向/镜像直出,显示已下载 MB 与百分比进度条),发布提供 `checksums.txt` 时校验 ZIP 的 SHA-256(不一致即拒绝;release workflow 现生成该文件),下载后解压到暂存目录校验(拒绝路径穿越、必须含根级 `DBear.exe`、探测程序目录可写)并提示「立即重启/稍后」(有未保存更改时警示);更新传输的响应体带 60 秒无数据超时(下载卡死报错而非永久停在 Checking/Downloading);重启时启动 `update_windows.ps1` 助手等待进程退出→备份并替换程序文件(失败回滚,回滚后清理备份;替换中途中断导致的半成品由失败弹窗指明备份路径)→以 `DBEAR_RESTARTED` 标记重新启动新版并清理暂存/备份;写入权限不足或包不合法在重启前报错;非 Windows 平台「升级…」退回浏览器打开发布页 |
| 主题(暗色/亮色)+ 自定义 | 主题选择器(#82)+ 自定义主题 | ✅ | 浅色为灰白壳层+白卡片、暗色为炭灰底+亮起卡片(DBeaver 式层次);主色=强调色、选区柔和混色、查找亮黄/琥珀框、SQL 语法色按主题取 DBeaver 默认(关键字暗红/函数蓝灰/字符串绿/数字蓝/注释灰,带 function 槽);`theme/kit.rs` 将整套配色映射到 gpui-kit 全局主题(按钮/输入框/下拉/菜单/提示气泡随蓝色/绿色/暖色主题同步),**全直角 Windows 10 方正风格**(kit.radius/radius_lg/window_radius 与自绘控件、浮层、滚动条滑块、标签顶角、复选框/徽章/进度条均为 0/方形;仅圆形状态点与单选钮保持圆形),浮层双层阴影;主题缩略图展示顶栏/侧栏选中/网格选区 |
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
| 编辑器页签条 | ✅ 只显示打开的表/查询/设计器页签(无固定主页签,`9fbcdf5`);页签自然宽度(≤260px 封顶,短标题 120px 下限)互不挤压,放不下时 ◀▶ 翻页 + 滚轮横滚 + 拖拽边缘自动滚,激活页签自动滚入视野 (`7712603`) | 对齐 DBeaver 页签行为(自然宽 + 横向滚动,不收缩挤压) |
| 顶部菜单栏 | ✅ DBeaver 26.0.2 八项菜单:文件(F) / 编辑(E) / 导航(N) / 查找(A) / SQL 编辑器 / 数据库(D) / 窗口(W) / 帮助(H),Alt+F/E/N/A/S/D/W/H 助记键;菜单内容按 `ApplicationActionBarAdvisor` 与 `org.jkiss.dbeaver.{core,ui.editors.sql,ui.editors.data,ui.app.standalone,ui.search}/plugin.xml` 翻译:文件(最近的编辑▸/新建▸/保存·另存为·保存全部·关闭·刷新/导入·导出/属性/退出)、编辑(撤销·重做/剪切·复制·高级复制·粘贴·高级粘贴·删除·全选/查找并替换/格式▸/数据行操作与保存变更·放弃变更·生成脚本)、导航(打开数据库对象…/数据▸: 导航链接、聚焦过滤器、首行/上一行/下一行/末行、获取下一页、行数)、查找(搜索… Ctrl+H / 数据库元数据)、SQL 编辑器(打开/近期/新建/控制台、执行语句·执行脚本·取消查询·解释执行计划、保存、布局▸、上下文▸ 连接/模式/数据库/刷新)、数据库(新建数据库连接、连接·断开/重新连接·断开连接·全部断开·断开其它连接、提交·回滚·事务模式▸·事务日志、只读)、窗口(数据库导航/信息面板勾选、导航▸、首选项)、帮助(检查更新…、关于、帮助内容);图标、右侧快捷键提示、勾选/禁用态按当前页签与连接动态生成,悬停切换菜单、Esc/外部点击关闭 | DBeaver 特有的驱动管理器/仪表板/工具/比较迁移/任务/书签/UUID/打印/工作空间等条目在 DBear 无对应功能,未显示;`帮助内容` 打开项目仓库 |
| 主窗口状态栏 | ✅ 面板开关/对象面包屑(连接 ▸ 库 ▸ 表)/各页签计数 | |
| 主工具栏 | ✅ 按 DBeaver `fillCoolBar` 四组重排(`fddbef7` 起,后按 26.0.2 对齐):**dbeaver-general** 新建连接▾ / 连接·断开/重新连接·断开连接 / SQL▾;**dbeaver-transactions** 提交▾·回滚▾·自动提交▾;**dbeaver-transaction-monitor** 事务监视框(不适用/自动/无/修改语句数,按事务状态着色,悬停显示语句总数·修改语句数·运行时间,点击打开历史页)·事务日志按钮·只读切换(切换连接只读并重连);**dbeaver-connection-selector** 活动连接▾·活动模式/数据库▾(查询页签下可切换连接/库/模式);后接管理页图标 + 搜索;提交/回滚/自动提交/事务监视采用 DBeaver 原生 `commit.svg`/`rollback.svg`/`txn_auto.svg`/`txn_log.svg`/`readonly.svg`/`unlocked.svg` 图标 | 显示为 DBeaver 的 `N/A`/`自动`/`无`/计数;事务模式与工具条行为按 DBear 连接级默认/页签级事务实现;当前连接/模式选择器仅在 SQL 查询页签可切换,其他页签显示只读值 |
| 信息面板开关/宽度 | ✅ 右侧属性面板可开合 | |
| 紧凑布局(设置 → 外观) | ✅ `compact_layout`(设置版本 24,默认关):不勾选时主工具栏 32px、标签栏 30px、状态栏 26px;勾选后压缩为主工具栏 26px、标签栏 24px、状态栏 22px (`fddbef7`) | 表格视界最大化的可选开关 |
| 内存占用 | ✅ mimalloc 全局分配器(`e6139fe`)+ tokio 4 线程;查询行数上限防大结果撑爆 | |
| 产物体积 | ✅ 单 exe 43.47 MB(41.45 MiB);体积大头 = gpui UI 渲染栈 ≈12 MiB + sqlparser + 其余驱动 | |
| 构建速度 | ✅ harness profile(无 LTO)供日常工具链快速重建 | |

## 15. ⏳ 待办汇总(按建议优先级)

暂无(对齐表内已无 🔶/⏳ 待办;导入 DBUnit 等专用格式为长尾;数据比较/同步已按用户要求取消并移除现有 Sync 功能)

## 16. 明确不做(DBeaver 有,定位外)

插件体系与扩展市场、云数据库集成、团队协作/共享连接、Mock 数据生成器、任务调度器、
Visual Query Builder、40+ 数据库支持(含 MongoDB/ClickHouse 已随 fork 移除)、
Lua/JS 脚本扩展、Firebird/DB2/达梦等遗留库、20+ 界面语言。
