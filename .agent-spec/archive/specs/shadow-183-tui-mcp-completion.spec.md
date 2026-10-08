spec: task
name: "shadow-183-tui-mcp-completion"
inherits: project
tags: [tui, mcp, completion, done]
depends:
  - shadow-142-m4-tui-input-completion
  - shadow-161-m4-mcp-production-wiring
estimate: 1d
---

## 意图

（v1）TUI 斜杠补全菜单只覆盖 dispatcher 命令、host 命令与 skills，已连上的 MCP server 对用户
不可见——v1 把每个已接线 server 以 `/mcp:<name>` 条目注入补全菜单，选中后本地渲染单 server
信息面板。（2026-09-14 修订，用户实测反馈两项）其一：补全菜单列出全部 server 条目，与 `/mcp`
命令已呈现的信息重复——**补全菜单不再列任何 MCP 条目**，`/mcp`（无参数）成为唯一入口；
其二：面板展开只显示裸工具名、缺少工具描述——报告结构补上描述，展开后每工具渲染名字行 +
独立描述行。纯本地语义不变：不落盘、不调模型。（2026-09-14 评审修复轮）其一：描述行使展开
渲染行数加倍、可超 pane 内高，排除项「仍远小于屏高」前提被证伪——面板渲染加滚动跟随光标；
其二：退役参数形的空格形落 dispatcher 报 "unknown command `/mcp`"，误述裸命令可用——宿主
改以「不收参数」准确提示承接。

## 已定决策

- **补全菜单不含 MCP 条目（2026-09-14 修订推翻 v1「菜单条目标签 `/mcp:<server>`」决策）**：
  `build_sources` 不再收 MCP 报告参数，`ItemKind::McpServer` 变体与「首次 Enter 落文本再提交」
  特殊分支一并退役；`/mcp` 面板是 server 信息的唯一呈现面。
- **`/mcp:<name>` 与 `/mcp <name>` 定位形态退役（2026-09-14 修订推翻 2026-09-10 focus 定位）**：
  仅精确 `/mcp` 路由为 `SubmitRoute::Mcp`（无参数）；带参数形按词边界保护不劫持，落通用斜杠臂：
  空格形由宿主 `host_args_notice` 以「不收参数」提示承接（2026-09-14 评审修订：dispatcher 的
  "unknown command `/mcp`" 会误述裸命令可用），冒号形与词边界外 token 仍走 dispatcher 未知命令；
  `mcp_panel_from` 的 focus 参数与未知名错误分支随之删除。
- **面板滚动跟随光标（2026-09-14 评审修订，推翻排除项「滚动待真实规模」；2026-09-29b 归真：
  pane 定高现钳到卡片带区而非屏高，承载函数更名 `draw_floating_card`（原 `draw_bottom_pane`））**：
  工具描述行把展开渲染行数加倍、可超 pane 内高——光标渲染行窗 `follow` 参数在内容
  溢出时滚动窗口钉住光标行（名字行 + 描述行整体可见），领先行滚出；
  导航行模型不变（`rows()` 仍每工具一个导航单元），不发明翻页键位。
- **报告结构携带工具描述（2026-09-14 修订）**：`McpServerReport.tools` 从 `Vec<String>` 改为
  `Vec<McpToolSummary>`（`name` + `description`，描述取自 `McpToolInfo`；注册顺序、077 幸存者
  清单语义不变）；rpc `mcp.servers` JSON 的 tools 形状随之变为 `[{name, description}]`。
- **面板展开渲染两行（2026-09-14 修订）**：展开 server 后每工具渲染名字行 + 缩进描述行
  （描述行 dim）；行模型 `rows()` 中工具仍是一个导航单元（描述行不单独占导航位）。
- **v1 遗留清理（2026-09-14 修订）**：`completion_entry()`、`panel()`、`overview()`（notice
  文本渲染时代的呈现面，模态面板取代后生产代码已无消费者）自 `McpServerReport` 删除。
- **/mcp 面板形态（2026-09-29 修订：锚定运行状态行上方，推翻 2026-09-10「底部锚定=屏幕底缘」
  ——旧锚定压住输入带与 footer 状态栏，用户实测否决）**：`/mcp` 打开模态面板（010 卡片锚定
  纪律同款：四边圆角闭合盒、Clear、底边贴运行状态行上沿、编辑器挂起不变）——每 server 一行
  `▸/▾ name · transport · trusted · N tool(s)`，可导航展开工具清单，失败 server 以
  `✖ name (failed to connect)` 行呈现、connecting 计数随行。纯本地：不落盘、不调模型。
- **面板状态与键位（2026-09-10 修订保留）**：`McpPanel/McpPanelServer/McpPanelRow` 为
  shadow-tui 自有渲染层类型（不依赖 shadow-mcp，CLI 边界做报告→快照转换 `mcp_panel_from`）；
  展平行模型 `rows()` 单源驱动导航与渲染；键位全部复用补全菜单既有词汇（130 键面冻结不发明）：
  Up/Down 移动（回绕）、Enter/Tab 展开/收起（展开另一 server 时光标钉回所操作行）、Esc 关闭，
  Ctrl-C 亦关（模态永不困死操作者）；其余键模态吞掉（审批视图同款键盘独占，路由序在补全菜单之前）。
- 面板内容单源 = wiring 产出：per-server 报告（`name / transport / trusted / tools` 含描述，
  按注册顺序、含被 077 冲突跳过的工具剔除后清单），三个入口（interactive/run/rpc）共享，
  rpc 以 `mcp.servers` JSON 增量暴露。
  [2026-09-27 修订 MC-2 随迁] 报告增 `toolset_changed` 增量字段（bool，186 握手后
  核对的 wiring 臂判定面：目录命中但服务器工具集已变时为 true）——面板渲染不变，
  仅数据面扩形；既有字段语义零变化
- 单源纪律：工具摘要结构 `McpToolSummary` 只在 shadow-mcp 定义；shadow-tui 快照类型自带同形
  结构，CLI 转换单源 `mcp_panel_from`。

## 边界

### 允许修改
- crates/shadow-mcp/src/**（报告类型 + 工具摘要结构单源）
- crates/shadow-cli/src/interactive.rs（SubmitRoute::Mcp 臂 + 路由词边界 + Command 臂宿主参数提示 `host_args_notice`）
- crates/shadow-cli/src/completion.rs（build_sources 去 MCP 来源参数）
- crates/shadow-cli/src/run.rs（报告产出与消费面同步）
- crates/shadow-cli/src/rpc.rs（mcp.servers 增量形状）
- crates/shadow-cli/src/**/tests*（测试）
- crates/shadow-tui/src/render/**（McpPanel 类型族快照与渲染：工具描述行）

### 禁止
- 不改 shadow-config 的 mcp 解析器与 [mcp.servers] 键格式
- 不改 MCP 工具注册/审批/清洗管线（077 冲突守卫、033 边界照旧）
- 不把 `/mcp` 注册进 CommandDispatcher（MCP server 列表不是 slash 命令）
- 不新增依赖、不发明新键位（面板只复用 Up/Down/Enter/Tab/Esc/Ctrl-C 既有词汇）
- 补全菜单不得再列 MCP server 或 MCP 工具条目（2026-09-14 修订）

## 排除范围

- MCP server 的启停/重连控制（`/mcp off <name>` 之类管理动作）
- 单工具级菜单条目与工具参数预填（2026-09-14 起菜单连 server 条目也不列）
- 手动翻页/滚动键位（2026-09-14 评审修订后滚动为渲染期自动跟随光标，不发明新键位——130 键面冻结照旧）
- run/rpc 模式的 MCP 补全（run 无输入栏；rpc 只暴露 JSON 报告面）

## 完成条件

场景: 补全菜单不含 MCP 条目（2026-09-14 修订反转 v1）
  测试:
    过滤: test_completion_sources_exclude_mcp_servers
    层级: 单元
  假设 wiring 报告含 server "docs-rs"（stdio 8 工具）
  当 组装补全来源并以查询 "d" 与 "mcp" 过滤菜单
  那么 菜单不含任何 "/mcp:" 前缀条目（`build_sources` 已不收 MCP 报告参数）

场景: 仅精确 /mcp 路由为 host 臂（2026-09-14 修订：参数形退役）
  测试:
    过滤: test_route_prompt_mcp_prefix
    层级: 单元
  当 classify_submit 输入 "/mcp"
  那么 返回 `SubmitRoute::Mcp`（无参数单元变体）
  当 classify_submit 输入 "/mcp docs-rs"、"/mcp:docs-rs"、"/mcpdocs"
  那么 均返回 `SubmitRoute::Command`（词边界保护：带参数形不再劫持）

场景: 无 server 时面板渲染空态
  测试:
    过滤: test_mcp_overview_when_no_servers
    层级: 单元
  假设 wiring 报告为空
  当 事件循环处理 `SubmitRoute::Mcp`
  那么 模态面板打开且空态渲染 "no MCP servers connected"（不落盘、不调模型）

场景: 面板快照字段完整（2026-09-14 修订：工具摘要含描述）
  测试:
    过滤: test_mcp_panel_lists_transport_trust_tools
    层级: 单元
  假设 wiring 报告含 stdio untrusted server "docs-rs" 工具 [a, b] 且各携描述
  当 `mcp_panel_from` 构建面板快照
  那么 快照含 name "docs-rs"、transport "stdio"、trusted false、
    工具按注册顺序且每个摘要都携 name 与 description

场景: 077 冲突跳过的工具不出现在面板
  测试:
    过滤: test_mcp_panel_excludes_skipped_tools
    层级: 单元
  假设 server "x" 广告 [read, y]，"read" 被冲突守卫跳过
  当 构建面板快照
  那么 快照工具清单只含 "y"

场景: wire 报告为空但配置声明了 server 时面板渲染失败行
  测试:
    过滤: test_mcp_panel_reports_failed_server
    层级: 单元
  假设 配置声明 server "boom" 且其握手失败（报告空、warning 在先）
  当 事件循环处理 `SubmitRoute::Mcp`
  那么 面板 failed 行含 "boom"（声明的 server 不静默消失）

场景: /mcp 连接中计数随快照
  测试:
    过滤: test_mcp_panel_shows_connecting_before_landing
    层级: 单元
  假设 首帧解耦下 2 个握手在途（报告未落）
  当 构建面板
  那么 快照 connecting=2；已落 1 报告 + 1 在途时两者并存

场景: 面板导航与展开行模型（critical）
  （展平行模型 rows() 单源驱动导航与渲染；2026-09-14 修订：工具单元渲染名字+描述两行）
  标签: critical
  测试:
    过滤: test_mcp_panel_navigation_and_expansion
    层级: 单元
  假设 面板含 2 server（前者 2 工具、后者 1 工具）
  当 Enter 展开、Up/Down 移动、再 Enter 换展开
  那么展开后工具单元随 server 行插入（每单元名字行+描述行）、光标行至行末回绕、
    工具行上 Enter 不改展开、换展开另一 server 时光标钉回所操作行

场景: 无工具 server 的展开即收起
  测试:
    过滤: test_mcp_panel_toolless_server_toggle_is_noop
    层级: 单元
  假设 面板含 0 工具 server
  当 在其行上按 Enter
  那么 展开态保持 None、行数不变（Enter 不读作死键）

场景: 面板键位词汇复用不发明
  测试:
    过滤: test_mcp_panel_key_vocabulary
    层级: 单元
  当 以 Up/Down/Enter/Tab/Esc/Ctrl-C/普通字符/Release 分别分类
  那么前五者映射 Up/Down/Toggle/Toggle/Close、Ctrl-C=Close（模态不困死）、
    普通字符与 Release 非 panel 键

场景: 面板渲染 server 行/工具行/描述行/提示行
  测试:
    过滤: test_mcp_panel_renders_servers_tools_and_failures
    层级: 单元
  替身: TestBackend 渲染缓冲
  假设 面板含 2 server（其一展开，工具携描述）
  <!-- lint-ack: verification-metadata-suggestion — 场景即 TestBackend 单元渲染面（层级/替身已声明），MCP 连接状态为面板数据注入而非场景内真实外部 I/O -->
  当 TestBackend 渲染
  那么含 server 名与 "stdio · trusted · 2 tool(s)" 行、展开工具名行与缩进描述行、
    "esc close" 提示行与 "MCP servers" 标题；面板关闭后均不再渲染

场景: 工具描述独立行渲染（2026-09-14 修订新增）
  测试:
    过滤: test_mcp_panel_renders_tool_description_lines
    层级: 单元
    替身: TestBackend 渲染缓冲
  假设 面板展开含工具 "a"（描述 "does A"）的 server
  当 TestBackend 渲染
  那么 工具名行渲染 "a"、其后独立一行渲染缩进的 "does A"（描述行 dim、不占导航位）

场景: 面板滚动跟随光标（2026-09-14 评审修订：描述行使展开可超屏高）
  测试:
    过滤: test_mcp_panel_follows_cursor_past_pane_height
    层级: 单元
  替身: TestBackend 渲染缓冲
  假设 12 行终端展开 8 工具（各携描述行，渲染 18 行超 pane 内高）
  当 光标钉在末位工具（导航行 8）后 TestBackend 渲染
  那么 光标工具的名字行与描述行均可见、领先行（server 行与首工具行）滚出窗口、
    pane 定高钳到卡片带区（2026-09-29 修订：运行状态行上方，010 纪律；
    `draw_floating_card`（2026-09-29b 更名自 draw_bottom_pane）以光标渲染行窗计算
    滚动偏移、导航行模型 `rows()` 不变）

场景: 面板闭合盒锚定运行状态行上方（2026-09-29 修订）
  测试:
    过滤: test_mcp_panel_closed_box_above_activity_row
    层级: 单元
  替身: TestBackend 渲染缓冲
  假设 /mcp 面板打开
  当 TestBackend 渲染
  那么 面板为四边闭合圆角盒、底边框行恰为运行状态行的上一行、
    输入编辑器（挂起）与 footer 状态栏完整可见

场景: 宿主命令带参数形得到不收参数提示（2026-09-14 评审修订）
  测试:
    过滤: test_host_command_with_args_gets_notice_not_unknown_command
    层级: 单元
  假设 dispatcher 不承载 host 专属命令名（`host_args_notice` 纯函数单源判定）
  当 以空格形 "/mcp docs-rs"（token "mcp"）查询宿主参数提示
  那么 提示为 "`/mcp` takes no arguments — submit `/mcp` alone"（不落 dispatcher 的
    "unknown command `/mcp`" 误述）、隐藏别名 "/quit x" 同样提示、
    冒号形 "/mcp:docs-rs" 与词边界外 "/mcpdocs" 仍走 dispatcher 未知命令、
    dispatcher 承载的 "/compact x" 不受影响

场景: 面板空态与连接中态渲染
  测试:
    过滤: test_mcp_panel_empty_state
    层级: 单元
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

场景: rpc 面暴露 mcp servers（2026-09-14 修订：工具摘要形状）
  测试:
    过滤: test_rpc_mcp_servers_increment
    层级: 单元
  假设 wiring 报告含 docs-rs（stdio untrusted，工具携描述）
  当 rpc 返回 `mcp.servers` 增量
  那么 JSON 含 name "docs-rs"、transport "stdio"、trusted false、
    tools 为 [{name, description}] 形状且描述非空

场景: 帮助文本提及 mcp
  测试:
    过滤: test_help_lists_mcp
    层级: 单元
  当 渲染 host 帮助/提示文案
  那么 含 "/mcp" 条目及其一句话说明（不再提及参数形）
---
<!-- lint-ack: decision-coverage — completion_entry/panel/overview 三个退役方法无存续行为可钉（「补全菜单不含 MCP 条目」「工具描述独立行渲染」等场景反向约束其移除后果），单源性由代码归属（shadow-mcp）保证，无可行行为级验证 -->
