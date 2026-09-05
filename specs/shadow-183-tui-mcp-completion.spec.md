spec: task
name: "shadow-183-tui-mcp-completion"
inherits: project
tags: [tui, mcp, completion]
depends:
  - shadow-142-m4-tui-input-completion
  - shadow-161-m4-mcp-production-wiring
estimate: 1d
---

## 意图

TUI 斜杠补全菜单目前只覆盖 dispatcher 命令、host 命令与 skills（合约 142 补全宇宙），
已连上的 MCP server 对用户不可见——用户无法从输入栏发现有哪些 server、各自什么传输、
注册了哪些工具。合约 142 实测（2026-09-05）确认 `/d` `/c` 模糊补全不到 docs-rs/context7。
本合约把每个已接线 MCP server 以 `/mcp:<name>` 条目注入补全菜单（`/d` `/c` 即模糊命中），
选中后由 host 本地渲染该 server 的信息面板（传输 / 信任级 / 工具清单），不发起模型回合、
不写会话 JSONL。对齐 codex `/mcp` 的「本地列工具」语义，范围缩到单 server。

## 已定决策

- 菜单条目标签固定 `/mcp:<server>`，仅列 server 不列单工具（用户定夺：只列 server）。
- 描述行格式 `MCP · stdio|http|sse · N tools`（N = 该 server 已注册工具数；stdio/http/sse
  按 `McpWiringServer` argv/url 推导，sse 判据与 `to_server_config` 的 `sse://` 前缀一致）。
- 选中行为 = 本地信息面板（用户定夺）：`SubmitRoute::Mcp(Option<String>)`，None = 无 server
  时的总览，Some(name) = 单 server 面板；host 臂走 `model.info_notice`（本地 notice，不落盘）。
- 面板内容单源 = wiring 产出：`wire_mcp_into_registry` 改为返回 per-server 报告
  （`name / transport / trusted / tool names`，按注册顺序、含被 077 冲突跳过的工具剔除后清单），
  三个入口（interactive/run/rpc）共享，rpc 以 `mcp.servers` JSON 增量暴露。
- server 名入菜单不走 dispatcher（MCP server 不是命令），菜单组装面在
  `completion_slash_names` 之外新增 MCP 来源注入点，`/mcp` 字面前缀 + fuzzy 子序列均可命中。
- 单源纪律：transport 字符串推导与面板文案只在 shadow-mcp 一处定义；TUI 只渲染字符串。

## 边界

### 允许修改
- crates/shadow-mcp/src/**（报告类型 + 面板文案单源）
- crates/shadow-cli/src/interactive.rs（菜单注入 + SubmitRoute::Mcp 臂）
- crates/shadow-cli/src/completion.rs（build_sources 增 MCP 来源参数）
- crates/shadow-cli/src/run.rs（wire_mcp_into_registry 返回报告）
- crates/shadow-cli/src/rpc.rs（mcp.servers 增量）
- crates/shadow-cli/src/**/tests*（测试）

### 禁止
- 不改 shadow-tui（面板用 info_notice 多行文本渲染，TUI 只渲染字符串；零渲染层改动）
- 不改 shadow-config 的 mcp 解析器与 [mcp.servers] 键格式
- 不改 MCP 工具注册/审批/清洗管线（077 冲突守卫、033 边界照旧）
- 不把 `/mcp:<server>` 注册进 CommandDispatcher（MCP server 不是 slash 命令）
- 不新增依赖

## 排除范围

- MCP server 的启停/重连控制（`/mcp off <name>` 之类管理动作）
- 单工具级条目与工具参数预填
- 单 server 面板的翻页/交互（面板是一次性 notice 文本）
- run/rpc 模式的 MCP 补全（run 无输入栏；rpc 只补 JSON 报告面）

## 完成条件

场景: 菜单含 MCP server 条目
  测试:
    过滤: test_completion_sources_include_mcp_servers
    层级: 单元
  假设 build_sources 收到 MCP 报告 [stdio server "docs-rs" 8 工具, http server "ctx" 5 工具]
  当 组装补全来源
  那么 来源含标签 "/mcp:docs-rs" 描述 "MCP · stdio · 8 tools"
  并且 来源含标签 "/mcp:ctx" 描述 "MCP · http · 5 tools"

场景: /d /c 模糊命中 mcp 条目
  测试: test_mcp_entry_fuzzy_reachable
  假设 补全来源含 "/mcp:docs-rs" 与 "/mcp:context7"
  当 以查询 "d" 与 "c" 过滤
  那么 "d" 命中 "/mcp:docs-rs"（子序列匹配）
  并且 "c" 命中 "/mcp:context7"（子序列匹配）

场景: 选中 mcp 条目不提交不调模型
  测试: test_mcp_entry_apply_is_local_text
  假设 补全来源含 "/mcp:docs-rs"
  当 apply_selection 选中该条目
  那么 返回 ApplyOutcome::Text（输入栏置为 "/mcp:docs-rs" 停留可编辑）
  并且 不返回 Submit

场景: 路由 /mcp 前缀为 host 臂
  测试: test_route_prompt_mcp_prefix
  当 classify_submit 输入 "/mcp"
  那么 返回 SubmitRoute::Mcp(None)
  当 classify_submit 输入 "/mcp docs-rs"
  那么 返回 SubmitRoute::Mcp(Some("docs-rs"))
  当 classify_submit 输入 "/mcp:docs-rs"
  那么 返回 SubmitRoute::Mcp(Some("docs-rs"))（冒号形与空格形等价）
  当 classify_submit 输入 "/mcpdocs"
  那么 返回 SubmitRoute::Command（词边界保护：非 /mcp 命令不劫持）

场景: 无 server 时渲染总览
  测试: test_mcp_overview_when_no_servers
  假设 wiring 报告为空
  当 事件循环处理 SubmitRoute::Mcp(None)
  那么 timeline 出现信息 notice 含 "no MCP servers"（不落盘、不调模型）

场景: 未知 server 名渲染可见错误
  测试: test_mcp_unknown_server_error
  假设 wiring 报告只含 docs-rs
  当 事件循环处理 SubmitRoute::Mcp(Some("nope"))
  那么 timeline 出现 error notice 含 "nope"（不落盘、不调模型）

场景: 单 server 面板字段完整
  测试:
    过滤: test_mcp_panel_lists_transport_trust_tools
    层级: 单元
  假设 wiring 报告含 stdio untrusted server "docs-rs" 工具 [a, b]
  当 生成面板文本
  那么 文本含 "docs-rs"、"stdio"、"untrusted"、工具名 "a" 与 "b"（按注册顺序）

场景: 077 冲突跳过的工具不出现在面板
  测试: test_mcp_panel_excludes_skipped_tools
  假设 server "x" 广告 [read, y]，"read" 被冲突守卫跳过
  当 生成面板文本
  那么 文本工具清单只含 "y"

场景: wire 报告为空但配置声明了 server 时渲染失败行
  测试: test_mcp_panel_reports_failed_server
  假设 配置声明 server "boom" 且其握手失败（报告空、warning 在先）
  当 事件循环处理 SubmitRoute::Mcp(None)
  那么 总览含 "boom" 与失败指示（声明的 server 不静默消失）

场景: rpc 面暴露 mcp servers
  测试:
    过滤: test_rpc_mcp_servers_increment
    层级: 单元
  假设 wiring 报告含 docs-rs（stdio untrusted）
  当 rpc 返回 mcp.servers 增量
  那么 JSON 含 name "docs-rs"、transport "stdio"、trusted false、工具数与工具名

场景: 帮助文本提及 mcp
  测试: test_help_lists_mcp
  当 渲染 host 帮助/提示文案
  那么 含 "/mcp" 条目及其一句话说明
---
<!-- lint-ack: decision-coverage — transport 字符串与面板文案形状由「菜单含 MCP server 条目」「单 server 面板字段完整」「rpc 面暴露 mcp servers」三场景的字符串断言共同约束，单源性本身由代码归属（shadow-mcp）保证，无可行行为级验证 -->
