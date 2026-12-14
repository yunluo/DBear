# 数据网格对齐 DBeaver — 设计稿

日期:2026-12-15
状态:实施中
参考:DBeaver 26.0.2 数据网格默认行为;用户确认的四项(对齐方式/列头/行号列/空值布尔)

## 四项对齐

### 1. 单元格值对齐(DBeaver 规则)
- 数字、日期/时间列 → **右对齐**(溢出时裁掉左侧,保留最右几位数字,DBeaver 同)
- 布尔列 → **居中**
- 其余(文本等)→ 左对齐(现状)
- 类型判定按 `ColumnInfo.data_type` 基名:`integer/int*/bigint/smallint/tinyint/mediumint/
  decimal/numeric/real/double/float*/serial*/money/number/year` 与 `date*/time*/timestamp*`
  右对齐;`boolean/bool` 居中。
- 列头文本跟随所在列的对齐方式(数字列头右对齐)。

### 2. 列头样式
现有结构已是 DBeaver 形态(名称+可选类型行+注释行+排序徽标+值清单漏斗+冻结锁+拖宽),
本项只补:**列头随列对齐**;其余不动。

### 3. 行号列
- 现状:gutter 只有当前行的 7px 标记,没有行号 → **补行号**(1 起算,右对齐,灰色);
- 宽度随行数位数自适应(16px 起步,每多一位 +7px);
- 当前行:行号变主题色并保留行标记;新插入行保留 `*`;
- 点击行号:**选中整行**(DBeaver 行为);
- 行号行悬停高亮。

### 4. 空值 / 布尔显示
- NULL → **空白单元格**(DBeaver 默认;现有灰 `(Null)` 文案移除;`text_null` 样式保留
  无影响);
- 布尔列 true/false → **居中勾选框**(选中:check 图标;未选中:空框;NULL:空白);
  编辑行为不变(仍按文本 true/false 编辑)。

## 改动点

| 文件 | 内容 |
|---|---|
| `app/mod.rs` | `GridColumnAlign` 枚举 + `grid_column_alignment(data_type)` |
| `app/grid_view.rs` | 列对齐(单元格+列头)、布尔勾选框、NULL 留白、行号列与整行选择 |
| `app/grid_key.rs` | `gutter_width` 按行数位数自适应 |

明确不做:布尔列的点击切换(仍是文本编辑)、NULL/空串的可视区分(DBeaver 默认同样
不可区分,可在偏好里加显示串——留到后续轮次)。
