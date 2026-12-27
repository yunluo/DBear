# AI 助手与本地 MCP

DBear 内置一个 **只读** 的 AI 助手页面和一个本地 MCP（Model Context Protocol）服务，方便把数据库结构上下文交给模型或外部 coding agent，同时保证它们不能直接执行 SQL、写入、更新或删除数据。

## 安全边界

- AI 助手与 MCP 工具**只读取数据库结构元数据**（连接列表、数据库、表/视图、列、索引、约束、外键、DDL），不读取表数据，也不提供任意 SQL 执行接口。
- MCP 只有一个"动作类"工具 `propose_sql`：把 SQL 文本放进 DBear 的**新查询页签**，**不执行**；需要用户自己审阅并点击运行。
- 源码层不存在 `execute_sql` / `insert` / `update` / `delete` 等 MCP 工具或 AI 工具调用；`mcp` 模块的单元测试会断言工具目录里没有任何执行/写入/删除工具。
- 本地 MCP 服务默认关闭，仅监听 `127.0.0.1`，所有请求需要 `Authorization: Bearer <token>`；令牌和 AI API Key 都存在加密的 `secrets.json` 中，不写入 `settings.json`。
- 数据库连接密码不会出现在任何 MCP 响应、提示词或日志里。

## AI 助手

入口：主工具栏右侧的 **AI 助手** 标签页（闪电图标）。

- 选择已连接的数据库连接（以及数据库）后，默认会在发送前读取一份**有界的 schema 摘要**（最多 80 个表/视图、每表 40 列、约 24,000 字符），随提示词一起发给模型；也可以按页头按钮关闭 `附带结构`。
- 生成的回复按文本和代码块显示；代码块提供 **复制** 与 **插入查询页签** 按钮。插入只创建带 SQL 文本的新查询页签，不会自动执行，也不会触发任何数据库写操作。
- 支持 OpenAI 兼容的两种接口风格（可在 `Options → AI 助手` 配置）：
  - **Chat Completions**：`POST {base}/chat/completions`
  - **Responses API**：`POST {base}/responses`
  - **自动**：对 `api.openai.com` 优先 Responses、其余端点优先 Chat；如果端点以“不支持该 API / 404 / 405 / model_not_supported”拒绝且还没输出任何文本，会回退到另一种风格。
- 支持 SSE 流式输出；服务端若忽略 `stream: true` 直接返回 JSON 也能解析。
- 配置项：Base URL（默认 `https://api.openai.com/v1`）、API Key（加密保存；本地免密钥端点可留空）、模型（默认 `gpt-4o-mini`）、接口兼容模式、附带数据库结构。

## 本地 MCP 服务

入口：`Options → AI 助手 → 本地 MCP 服务`。

- 勾选 **启用本地 MCP 服务**，设置端口（默认 `47821`）和 Bearer 令牌（首次打开设置页会自动生成，可点 **重新生成**），点 **应用/确定** 后启动。
- HTTP 端点：`http://127.0.0.1:<port>/mcp`（Streamable HTTP，JSON-RPC 2.0，`POST`）。
- 鉴权：`Authorization: Bearer <token>`；无令牌/错误令牌返回 `401`。`GET /mcp` 返回 `405`（不提供服务端推送流）。

### 客户端配置

**stdio 配置**（适用于支持 `mcpServers` JSON 且能启动子进程的客户端，如 Claude Code / Cursor / Claude Desktop）：

```json
{
  "mcpServers": {
    "dbear": {
      "command": "C:\\path\\to\\DBear.exe",
      "args": ["mcp"]
    }
  }
}
```

`DBear.exe mcp` 是一个轻量 stdio 桥：读取当前配置目录里的端口与令牌，把 stdin 的每行 JSON-RPC 转发到正在运行的 DBear 窗口的 loopback 端点，再把响应写回 stdout。使用前需要先启动 DBear 并在设置中启用 MCP 服务。

**HTTP 配置**：

```json
{
  "mcpServers": {
    "dbear": {
      "type": "http",
      "url": "http://127.0.0.1:47821/mcp",
      "headers": {
        "Authorization": "Bearer <token>"
      }
    }
  }
}
```

设置页的两个“复制配置”按钮会按当前已填的端口/令牌生成上述 JSON 并复制到剪贴板。

### MCP 工具

所有工具描述都明确标注只读/不执行。工具通过 `POST /mcp` 的 `tools/list` / `tools/call` 调用：

| 工具 | 作用 |
| --- | --- |
| `list_connections` | 列出 DBear 中配置的连接（id、名称、驱动、是否已连接、是否只读、默认数据库）。不包含密码/主机/路径。 |
| `list_databases` | 列出某个已连接连接可见的数据库。 |
| `list_tables` | 列出数据库中的表/视图（schema 限定的名称、类型、是否分区），最多 1000 条。 |
| `describe_table` | 描述表/视图：列、索引、唯一键、检查约束、外键，以及驱动可提供的 DDL（截断到 24,000 字符）。 |
| `propose_sql` | 把 SQL 放入一个新的查询页签供用户审阅，**绝不执行**。返回 `opened: true, executed: false`。 |

**开放连接要求**：元数据工具需要连接在 DBear 中处于已连接到状态；未打开的连接会返回明确错误，提示先在 DBear 中打开连接。这样 MCP 服务不会在后台静默连接数据库。

### 协议示例

```http
POST /mcp HTTP/1.1
Host: 127.0.0.1:47821
Content-Type: application/json
Authorization: Bearer <token>

{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}
```

`initialize` 返回 `capabilities.tools` 和 `serverInfo`（name = `dbear`，version = 构建版本），`instructions` 再次声明无执行/写入能力。通知（无 `id`，例如 `notifications/initialized`）返回 `202 Accepted` 空响应。

`propose_sql` 示例：

```json
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"propose_sql","arguments":{"connection_id":"<id>","database":"app","sql":"SELECT * FROM users LIMIT 10;"}}}
```

## 测试

- `cargo test -p dbear-app --offline ai::tests`
- `cargo test -p dbear-app --offline mcp::tests`（包含工具目录无执行工具断言、JSON-RPC 初始化/工具列表、HTTP 鉴权、`propose_sql` 不执行、SQLite 只读元数据工具测试）
- `cargo test -p dbear-config --offline ai_and_mcp`
