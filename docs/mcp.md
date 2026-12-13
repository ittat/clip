# MCP 接入

`clip mcp <工程目录>` 启动一个 MCP 服务：stdio 传输，一行一个 JSON-RPC 消息；日志只写 stderr。

## 协议

- 只支持 **2026-07-28**。没有 `initialize` 握手：每个请求在 `params._meta` 里带
  `io.modelcontextprotocol/protocolVersion` 和 `io.modelcontextprotocol/clientCapabilities`
- `initialize` 和旧版本号一律返回 `-32022 UnsupportedProtocolVersion`，`data.supported` 列出支持的版本
- `server/discover` 不要求 `_meta`，用来探测版本
- 支持的方法：`server/discover`、`tools/list`、`tools/call`
- 一个服务进程只绑定一个工程（启动参数）。工程状态全在磁盘上，服务端不保存会话

## 身份与权限

- 通过 MCP 来的一律是 AI，作者记为 `ai:<clientInfo.name>`（只保留字母、数字、`_`、`-`）
- AI 的中、高风险变更提交后进入 `history/pending/`，只能由人在命令行 `clip review <工程> accept <ID>`
- 风险先按操作类型定，再按效果上调：全片或任一段落的时长变化达到 0.3s 或原长度的 3%，低风险升为中风险，原因写在 `risk_reasons` 里
- 人在命令行上的修改不受租约限制

## 9 个工具

| 工具 | 作用 | 改不改文件 |
|---|---|---|
| `onboard` | 目标、不能碰的东西、操作表、现在的待办 | 否 |
| `view` | 压缩视图；`section` 只看一段；`max_chars` 控制长度 | 否 |
| `query` | 给画面槽位列候选镜头，每个带现成的 `swap` 操作 | 否 |
| `inspect` | 看段落 / 节拍 / 旁白 / 镜头 / 补丁 / 规则的细节（文字结构，不抽帧） | 否 |
| `propose` | 试改并返回影响摘要和风险 | 只写 `history/proposed/` |
| `commit` | 提交提案；版本变了就拒绝（`stale`）；同一 ID 只生效一次 | 是 |
| `queue` | 列待决项和提问；带 `item` + `option` 等于 propose 这个选项；带 `ask` 向人提问 | 只写 `history/proposed/` 或 `history/questions/` |
| `lease` | 段落租约：`acquire` / `renew` / `release` / `list` | 只写 `history/leases.json` |
| `resynth` | 提出重合成变更集（等于 `propose [{op: resynth}]`）：`id` 只重合成这句，不带则全部需要的句子；1 句低风险、多句中风险；commit 时才真合成；`dry_run` 只看计划。缺锁记录时拒绝，要人先补 | propose 只写 `history/proposed/`；commit 写 `locks/tts.lock.json`、`gen/` 与历史 |

每个结果的 `structuredContent.next` 是下一步菜单；时间字段（整数 flicks，705600000 = 1 秒）旁边都有 `<字段>_s` 秒数；出错时 `isError: true`，`code` / `message` / `fix` 说明原因和改法。

## 租约

- `acquire` 租一个段落，默认 600 秒（30–3600），不续就过期。返回句柄 `lease:…`
- 别人的租约挡住的操作返回 `leased`。改意图、调段落顺序、全片规则这类操作影响全片，会被任何别人的租约挡住
- 持有者在 `propose` / `commit` 时带上 `lease` 参数；句柄过期返回 `lease_expired`
- 读时钟只发生在 MCP 服务里；编译和求解仍然不碰时钟
- 已知限制：多个服务进程同时写 `history/leases.json` 没有文件锁，极端情况下可能互相覆盖

## 客户端配置

客户端以本地命令方式启动：命令 `clip`（或 `target/debug/clip.exe` 的完整路径），参数 `mcp <工程目录>`。
客户端必须支持 2026-07-28；只支持旧握手的客户端会在 `initialize` 时收到版本错误。

## 测试

- `cargo test -p clip`：协议基础、读取工具、propose → commit 流程、租约（用固定时间，不依赖真实时钟）
- `scripts\smoke_mcp.ps1`：把 `scripts\smoke_mcp.jsonl` 里的固定请求喂给 `clip mcp`，响应写到 `logs\6_mcp.txt`

## 记录

- 每次工具调用追加一行到 `history/calls.jsonl`（工具、参数、作者、结果状态），考试判过程断言用
- AI 的提问存在 `history/questions/`，不是源文件，不改变工程版本；人回答后 `clip queue <工程> close <ID>`
