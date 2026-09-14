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
- **/mcp 面板重设计（2026-09-10 修订，bug.md 条目；v1 的 notice 文本渲染被取代）**：
  `/mcp` 打开模态底 pane 面板（ADR-00006 审批视图同款形态：TOP|LEFT|RIGHT 圆角边框、
  Clear、底部锚定、编辑器挂起）——每 server 一行 `▸/▾ name · transport · trusted ·
  N tool(s)`，可导航展开工具清单（缩进行），失败 server 以 `✖ name (failed to connect)`
  行呈现、connecting 计数随行；`/mcp:<name>` 打开面板并定位到该 server（有工具即展开），
  未知名保持可见错误、面板不开。纯本地：不落盘、不调模型（v1 语义不变）。
- **面板状态与键位（修订新增）**：`McpPanel/McpPanelServer/McpPanelRow` 为 shadow-tui
  自有渲染层类型（不依赖 shadow-mcp，CLI 边界做报告→快照转换 `mcp_panel_from`）；
  展平行模型 `rows()` 单源驱动导航与渲染；键位全部复用补全菜单既有词汇（130 键面
  冻结不发明）：Up/Down 移动（回绕）、Enter/Tab 展开/收起（展开另一 server 时光标
  钉回所操作行）、Esc 关闭，Ctrl-C 亦关（模态永不困死操作者）；其余键模态吞掉
  （审批视图同款键盘独占，路由序在补全菜单之前）。
- 面板内容单源 = wiring 产出：`wire_mcp_into_registry` 改为返回 per-server 报告
  （`name / transport / trusted / tool names`，按注册顺序、含被 077 冲突跳过的工具剔除后清单），
  三个入口（interactive/run/rpc）共享，rpc 以 `mcp.servers` JSON 增量暴露。
- server 名入菜单不走 dispatcher（MCP server 不是命令），菜单组装面在
  `completion_slash_names` 之外新增 MCP 来源注入点，`/mcp` 字面前缀 + fuzzy 子序列均可命中。
- 单源纪律：transport 字符串推导与 `MCP · … · N tools` 菜单描述只在 shadow-mcp 一处定义。

## 边界

### 允许修改
- crates/shadow-mcp/src/**（报告类型 + 面板文案单源）
- crates/shadow-cli/src/interactive.rs（菜单注入 + SubmitRoute::Mcp 臂）
- crates/shadow-cli/src/completion.rs（build_sources 增 MCP 来源参数）
- crates/shadow-cli/src/run.rs（wire_mcp_into_registry 返回报告）
- crates/shadow-cli/src/rpc.rs（mcp.servers 增量）
- crates/shadow-cli/src/**/tests*（测试）
- crates/shadow-tui/src/render/**（2026-09-10 修订：McpPanel 类型族 + 底 pane 渲染 +
  mcp_panel_key 键分类器；仍不做业务决策，只渲染注入的面板状态）

### 禁止
- ~~不改 shadow-tui~~（2026-09-10 修订推翻：/mcp 重设计要求渲染层面板组件，
  v1 的 info_notice 文本形态按 bug.md 用户诉求取代；渲染层仍零业务决策）
- 不改 shadow-config 的 mcp 解析器与 [mcp.servers] 键格式
- 不改 MCP 工具注册/审批/清洗管线（077 冲突守卫、033 边界照旧）
- 不把 `/mcp:<server>` 注册进 CommandDispatcher（MCP server 不是 slash 命令）
- 不新增依赖、不发明新键位（面板只复用 Up/Down/Enter/Tab/Esc/Ctrl-C 既有词汇）

## 排除范围

- MCP server 的启停/重连控制（`/mcp off <name>` 之类管理动作）
- 单工具级菜单条目与工具参数预填
- 面板行翻页滚动（v1 行数=服务器数+单 server 工具数，远小于屏高；滚动待真实规模需要再说）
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

场景: 无 server 时面板渲染空态（2026-09-10 修订：notice → 模态面板空态）
  测试: test_mcp_overview_when_no_servers
  假设 wiring 报告为空
  当 事件循环处理 SubmitRoute::Mcp(None)
  那么 模态面板打开且空态渲染 "no MCP servers connected"（不落盘、不调模型）

场景: 未知 server 名渲染可见错误
  测试: test_mcp_unknown_server_error
  假设 wiring 报告只含 docs-rs
  当 事件循环处理 SubmitRoute::Mcp(Some("nope"))
  那么 mcp_panel_from 返回 None、timeline 出现 error notice 含 "nope"
    （不落盘、不调模型、面板不开）

场景: 单 server 定位打开且展开（2026-09-10 修订：面板快照取代文本）
  测试:
    过滤: test_mcp_panel_lists_transport_trust_tools
    层级: 单元
  假设 wiring 报告含 stdio untrusted server "docs-rs" 工具 [a, b]
  当 mcp_panel_from 以 focus "docs-rs" 构建面板
  那么 快照含 name "docs-rs"、transport "stdio"、trusted false、工具 [a, b]
    （按注册顺序），光标落该 server 行且 expanded 指向它

场景: 077 冲突跳过的工具不出现在面板
  测试: test_mcp_panel_excludes_skipped_tools
  假设 server "x" 广告 [read, y]，"read" 被冲突守卫跳过
  当 构建面板快照
  那么 快照工具清单只含 "y"

场景: wire 报告为空但配置声明了 server 时面板渲染失败行
  测试: test_mcp_panel_reports_failed_server
  假设 配置声明 server "boom" 且其握手失败（报告空、warning 在先）
  当 事件循环处理 SubmitRoute::Mcp(None)
  那么 面板 failed 行含 "boom"（声明的 server 不静默消失）

场景: /mcp 连接中计数随快照（2026-09-10 修订措辞）
  测试: test_mcp_panel_shows_connecting_before_landing
  假设 首帧解耦下 2 个握手在途（报告未落）
  当 构建面板
  那么 快照 connecting=2；已落 1 报告 + 1 在途时两者并存

场景: 面板导航与展开行模型（critical）
  （2026-09-10 修订新增：展平行模型 rows() 单源驱动导航与渲染）
  标签: critical
  测试: test_mcp_panel_navigation_and_expansion
  假设 面板含 2 server（前者 2 工具、后者 1 工具）
  当 Enter 展开、Up/Down 移动、再 Enter 换展开
  那么展开后工具行随 server 行插入、光标行至行末回绕、工具行上 Enter 不改展开、
    换展开另一 server 时光标钉回所操作行

场景: 无工具 server 的展开即收起
  测试: test_mcp_panel_toolless_server_toggle_is_noop
  假设 面板含 0 工具 server
  当 在其行上按 Enter
  那么 展开态保持 None、行数不变（Enter 不读作死键）

场景: 面板键位词汇复用不发明
  测试: test_mcp_panel_key_vocabulary
  当 以 Up/Down/Enter/Tab/Esc/Ctrl-C/普通字符/Release 分别分类
  那么前五者映射 Up/Down/Toggle/Toggle/Close、Ctrl-C=Close（模态不困死）、
    普通字符与 Release 非 panel 键

场景: 面板渲染 server 行/工具行/提示行
  测试: test_mcp_panel_renders_servers_tools_and_failures
  层级: 单元
  替身: TestBackend 渲染缓冲
  假设 面板含 2 server（其一展开）无失败
<!-- lint-ack: verification-metadata-suggestion — 场景即 TestBackend 单元渲染面（层级/替身已声明），MCP 连接状态为面板数据注入而非场景内真实外部 I/O -->
  当 TestBackend 渲染
  那么含 server 名与 "stdio · trusted · 2 tool(s)" 行、展开工具行、`→` 光标标记、
    "esc close" 提示行与 "MCP servers" 标题；面板关闭后均不再渲染

场景: 面板空态与连接中态渲染
  测试: test_mcp_panel_empty_state
  假设 面板零 server（或 connecting=2）
  当 TestBackend 渲染
  那么 渲染 "no MCP servers connected"（或 "connecting to 2 MCP server(s)..."）

场景: 真机面板开合与模态吞键（critical）
  标签: critical
  测试:
    过滤: test_pty_mcp_panel_opens_navigates_and_closes
    层级: 集成
  当 真机 pty 中提交 "/mcp"、面板开时键入 "x"、Esc 后提交 "/exit"
  那么面板开（空态与提示行渲染）、"x" 不进输入行（模态吞键）、
    Esc 归还键盘后 /exit 真实退出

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
