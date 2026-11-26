spec: capability
name: "shadow-webui"
tags: [capability]
satisfies: [REQ-SHADOW-016-WEBUI, REQ-SHADOW-036-WEBUI, REQ-SHADOW-052-WEBUI]
---
## 意图

Web UI 的内嵌资产层（合约 029/036）。零构建的 Vanilla JS：`assets/` 下的 HTML/JS/CSS 在编译期经
`include_str!` 嵌进 `shadow` 二进制，一个静态产物就能把 UI 供出来——没有 bundler、没有运行时文件
依赖。

这个 crate 保证三件事：

1. **请求路径与资产的对应关系是单源的、可预测的。** 路径归一化（`/` 等价于 `/index.html`），
   缺失资产回一个点名归一化后路径的错误，而不是崩服务。
2. **缓存姿态按资产分开。** 索引页是 `no-cache`——每次都要拿**当前**的 `?v=` URL，否则一个旧页面会
   把所有旧哈希钉死；两个内容寻址的子资源则是 `immutable` 长缓存。子资源的版本号经
   `shadow-protocol` 的哈希单源算出，不许本 crate 自建一份摘要实现。
3. **浏览器端行为是资产本身的一部分，因此由资产源面钉定。** `app.js` 是 `include_str!` 进来的
   同一份源，所以它的行为断言直接扫这段源：回合边界必须闭合 assistant 块（否则跨回合粘连）、
   外部字符串只能当文本渲染（否则文件名就是一个 XSS 面）、MIME 检查必须写成 `regex.test(...)`
   调用形式（正则字面量直接当函数调用是运行时 TypeError，会把整条上传路径打死，而且只在用户拖文件
   时才暴露）、上传门要与服务端上限对齐、提问对话框要对非数组输入设防、断线作答不得静默蒸发。

4. **页面在真实浏览器里可用，而不是只在源码里「看起来对」。** 资产源面的字符串断言挡不住
   「打开是白屏」「控制台报 404」「布局塌了」——这三类缺陷只有真浏览器能看见，因此本 crate
   的门禁分两层：`shadow-server/tests/webui_e2e.rs`（进程内路由，每次提交都跑）与
   `shadow-cli/tests/webui_smoke.rs`（真二进制，覆盖 CLI 装配）。

一条边界必须写清：**远程驱动与资产加载失败这两条端到端场景不在这里**——它们的绑定测试在
`shadow-server/tests/serve.rs`（本 crate 只有资产层）。本合约只钉本 crate 真正拥有的东西。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-webui/**：src/lib.rs 与 assets/ 下的
索引、脚本、样式、文案表与字体（含 `assets/i18n/*.json`）

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁自建内容摘要实现——子资源版本号经 `shadow-protocol` 的哈希单源算出
- 禁让索引页带长缓存——每次页面加载都必须拿到当前的 `?v=` URL（旧页面会钉死旧哈希）
- 禁让两个内容寻址子资源的缓存姿态分叉——`IMMUTABLE_CACHE_CONTROL` 是唯一常量
- 禁让缺失资产崩服务——必须回点名归一化后路径的错误
- 禁把 `app.js` 的 MIME 检查写成正则字面量直接调用——必须是 `regex.test(...)` 调用形式 （前者的 TypeError 只在用户拖文件时才暴露）
- 禁把外部字符串（文件名、消息文本）当 HTML 渲染——只能走文本节点
- 禁让回合边界不闭合 assistant 块（下回合的 text_delta 会粘到上一回合）
- 禁在客户端放宽上传门而不对齐服务端上限（两边不一致时用户会看到「客户端放行、服务端拒绝」）
- 禁让提问对话框对非数组 `questions` 抛 TypeError；禁在断线时静默丢作答
- 禁让 `FileReader` 的 `onerror` 静默丢弃（读失败必须可观测）
- 禁在本 crate 承载 serve 面与远程驱动——那是 shadow-server 的职责
- 禁让浏览器默认探测的图标路径返回 404——`/favicon.ico` 与 `/favicon.svg` 都要有应答（否则每次加载都在控制台留一条 404）
- 禁把截图门禁放宽成百分比容差——实测 2.5 倍字号变化只改 0.39% 像素，容差会让明显不同的页面通过
- 禁让控制面状态持有 DOM 节点句柄——挂起审批/提问/工具卡的存活不能由「节点还在不在」判定（裁剪会把它变成永久挂起）
- 禁按 DOM 节点数裁剪时间线——裁剪以回合为单位，且必须在顶部留下显式的「更早 N 个回合已折叠」行

## 完成条件

### Rule: tool-result-notice-row — 时间线 tool_result 与 cwd 重置提示行

场景: notice 渲染 等 2 项见证
  测试:
    过滤: test_app_js_tool_result_notice_row
    过滤: test_app_js_tool_result_without_notice_stays_silent
    层级: 单元
  假设 notice 渲染：时间线收到携带 cwd_reset notice 的 tool_result 事件（app.js 源面）；无 notice 不渲染：tool_result 事件不含 notice
  当 notice 渲染：事件臂处理该事件；无 notice 不渲染：事件臂处理该事件
  那么 以下各条同时成立：
    - notice 渲染：工具结果行可见且 cwd 重置提示行恰一次（notice 守卫内构造）
    - 无 notice 不渲染：不存在无守卫的提示行构造（渲染仅发生在 notice 守卫内）

### Rule: tool-card-and-dialog — 工具卡片与对话框键面（批 6 WU-1/NU-2/NU-7/WU-7）

场景: 工具卡片按 call_id 原位结算 等 6 项见证
  测试:
    过滤: test_app_js_tool_card_opens_and_settles_by_call_id
    过滤: test_app_js_tool_card_renders_all_three_reference_forms
    过滤: test_app_js_tool_call_started_consumed_by_live_card
    过滤: test_app_js_question_dialog_escape_focus_and_disconnect
    过滤: test_index_html_labels_and_live_region
    过滤: test_style_css_surface_variable_and_tool_card_face
    层级: 单元
  假设 工具卡片按 call_id 原位结算：时间线收到普通工具的 tool_call 帧（app.js 源面）；结果体三形渲染：工具卡片结算（app.js 源面）；执行开始帧被活卡消费：同 call_id 的工具卡片存活（app.js 源面）；提问对话框 Escape 等价 Decline 且断线关闭：提问对话框打开（app.js 源面）；语义标签与连接状态 live region：加载 index.html 资产；表面变量亮暗自适应与附件行独立：加载 style.css 资产
  当 工具卡片按 call_id 原位结算：同 call_id 的 tool_result 帧到达或回合终态到达；结果体三形渲染：reference 为内联文本、落盘路径、图像三形之一；执行开始帧被活卡消费：tool_call_started 帧到达；提问对话框 Escape 等价 Decline 且断线关闭：按 Escape、Tab 循环或连接断开；语义标签与连接状态 live region：检查语义标签；表面变量亮暗自适应与附件行独立：检查表面变量与附件行
  那么 以下各条同时成立：
    - 工具卡片按 call_id 原位结算：卡片原位翻转为 ok/failed 并渲染结果体、无活卡可归的结果帧保持既有单行转录行、回合边界仍未结算的卡片收敛为 interrupted 且映射无原型链暴露
    - 结果体三形渲染：分别渲染前 10 行预览加 details 折叠、file 路径行、媒体类型行
    - 执行开始帧被活卡消费：卡片已呈 running 即无新转录行；无活卡时保持未列类型兜底行
    - 提问对话框 Escape 等价 Decline 且断线关闭：Escape 走 Decline 按钮同一路径、焦点圈定对话框内、断线关闭对话框并留通知行
    - 语义标签与连接状态 live region：消息输入框带可访问名且连接状态为 role=status live region
    - 表面变量亮暗自适应与附件行独立：--bg 以 light-dark 双值定义且对话框消费变量、非空附件行独立占整行、工具卡携 pending 高亮

### Rule: versioned-assets — 子资源内容寻址缓存（批 6 NU-8）

场景: index 引用内容寻址版本化 等 3 项见证
  测试:
    过滤: test_embedded_index_references_versioned_subresources
    过滤: test_cache_control_policy_is_single_sourced_per_asset
    过滤: test_content_version_hashes_through_the_protocol_single_source
    层级: 单元
  假设 index 引用内容寻址版本化：装配内嵌资产集；资产缓存策略单源随资产走：装配内嵌资产集；指纹走协议层单源且发布向量钉值：内容指纹取协议层 FNV-1a 单源
  当 index 引用内容寻址版本化：加载 index 文档；资产缓存策略单源随资产走：读取各资产缓存策略；指纹走协议层单源且发布向量钉值：对空串与单字符已知向量计算十六进制内容版本
  那么 以下各条同时成立：
    - index 引用内容寻址版本化：全部子资源引用携带各自内容指纹的 v 查询参数且资产查找键保持裸路径
    - 资产缓存策略单源随资产走：index 为 no-cache 且两个版本化子资源为 immutable 长 缓存、策略值只在 shadow-webui 定义
    - 指纹走协议层单源且发布向量钉值：输出与发布常量逐字节一致且固定 16 位小写

### Rule: webui-assets — 资产寻址与缓存姿态

场景: 根路径与索引同一份文档 等 6 项见证
  标签: critical
  测试:
    过滤: test_get_root_and_index_html_are_same_document
    过滤: test_get_serves_each_embedded_asset_by_exact_path
    过滤: test_get_missing_asset_errors_with_normalized_path
    层级: 单元
  假设 根路径与索引同一份文档：内嵌资产表；每个内嵌资产按精确路径可取：内嵌资产表里的每一个路径；缺失资产点名归一化路径：一个不存在的路径；索引引用带版本的子资源：加载时的索引文档；缓存姿态按资产分开：索引与两个内容寻址子资源；内容摘要走协议单源：子资源版本号
  当 根路径与索引同一份文档：分别请求 `/` 与 `/index.html`；每个内嵌资产按精确路径可取：逐个请求；缺失资产点名归一化路径：请求；索引引用带版本的子资源：检查两个子资源引用；缓存姿态按资产分开：读各自的 Cache-Control；内容摘要走协议单源：计算
  那么 以下各条同时成立：
    - 根路径与索引同一份文档：两者返回同一份文档体（路径归一化，不是两份内容碰巧相同）
    - 每个内嵌资产按精确路径可取：每个都返回对应资产与其 MIME（表里有的路径必须都能取到）
    - 缺失资产点名归一化路径：返回点名**归一化后**路径的错误（原始拼写与归一化形式不一致时，报原始拼写会让排查方向错）
    - 索引引用带版本的子资源：两者都带 `?v=<摘要>` 查询（否则内容寻址缓存无法生效）
    - 缓存姿态按资产分开：索引为 `no-cache`，两个子资源为同一份 immutable 常量（不得分叉成两种姿态）
    - 内容摘要走协议单源：经 `shadow-protocol` 的哈希单源得出（本 crate 不自建摘要）

### Rule: empty-state-dismissal — 首条内容到达即撤下空态

空态是首屏占位，不是时间线的一部分。它必须在内第一份真实内容落地时离开 DOM：留在上面会挤在
对话之前，而且会被时间线当成一个内容块。

场景: 首条内容到达即撤下空态 等 2 项见证
  测试:
    过滤: test_app_js_empty_state_cleared_on_first_content
    过滤: test_empty_state_cards_fill_the_composer_and_transcript_is_not_a_live_region
    层级: 单元
  假设 首条内容到达即撤下空态：页面已加载且空态在 DOM 中（render.js 源面）；空态上的快捷卡
  当 首条内容到达即撤下空态：时间线第一次对账出非空的回合窗口；点击一张快捷卡
  那么 以下各条同时成立：
    - 首条内容到达即撤下空态：对账路径唯一的 clearEmpty 调用先摘下空态，且只摘 parentNode 属于 transcript 的那一份（新增块种类无法遗忘）
    - 快捷卡真的能用：点击后输入框被填入该卡的提示词并获得焦点——只长得像按钮的卡片比没有卡片更糟
    - 播报面只有一个：`#transcript` 不再带 `aria-live`（逐 token 朗读会让屏幕阅读器无法使用），
      状态变化只走 `#live-status`（`role=status` + `aria-live=polite`）

### Rule: timeline-model — 时间线是数据，DOM 按键对账（Phase 2）

时间线曾经是一棵直接 append 的 DOM 树，控制面状态里还存着节点句柄，于是「节点被裁掉」
与「状态不存在」无法区分：长回合会静默吞掉下一次审批。Phase 2 把时间线改成
`turns → blocks` 的纯数据模型，DOM 由渲染层按键对账。

场景: 控制面状态不持节点 等 4 项见证
  标签: critical
  测试:
    过滤: test_model_holds_turns_and_blocks_not_dom_nodes
    过滤: test_control_plane_state_carries_no_node_handles
    过滤: test_reasoning_is_a_first_class_block
    过滤: test_trim_is_a_turn_window_and_is_visible
    过滤: test_scroll_follows_only_while_at_bottom
    过滤: test_streaming_is_batched_per_frame
    过滤: test_reconciliation_keys_patch_instead_of_rebuild
    过滤: test_tool_row_keeps_raw_json_out_of_the_collapsed_state
    层级: 单元
  假设 控制面状态不持节点：审批/提问/工具卡三处控制面状态；推理是一等块：一串 reasoning_delta 帧；裁剪以回合为单位：超过窗口的长会话；滚动只在底部跟随：读者上滚后内容继续增长；渲染按帧合并：一个回合内的连续增量
  当 控制面状态不持节点：检查状态结构与挂载位置；推理是一等块：增量连续到达；裁剪以回合为单位：回合数超过窗口；滚动只在底部跟随：读者上滚；渲染按帧合并：同一帧内多次增量
  那么 以下各条同时成立：
    - 控制面状态不持节点：审批条目只含 tool/sent/settled 等数据字段，卡片渲染进 transcript 之外的 slot
    - 推理是一等块：所有 reasoning 增量长成**一个**折叠行，摘要取最后一个已完成段落的第一个非空行
    - 裁剪以回合为单位：窗口按回合计数，且顶部有一行点名「更早的 N 个回合已折叠」
    - 滚动只在底部跟随：只有 scrollHeight 的底部判定与跟随滚动两处测量，补丁路径不测布局
    - 渲染按帧合并：一次 requestAnimationFrame 完成一轮对账，同帧后续变更合并不重绘

### Rule: webui-debug-panel — 调试面板

config 文件 + TUI `/debug` + webui 是调试仅有的三个开关载体。webui 那一份必须按需打开、
自带行数上界。

场景: 面板按需开、行数有界 等 1 项见证
  标签: critical
  测试:
    过滤: test_app_js_debug_panel_streams_and_bounds_rows
    层级: 单元
  假设 三个资产源面（index.html / app.js / style.css）
  当 检查源
  那么 以下各条同时成立：
    - 面板是带 `aria-controls` 的按钮 + `hidden` 区段，CSS 真的隐藏固定面板
    - 读 `/ws/debug`，行上限常量与裁剪语句同时存在
    - `debug_gap` 与 `debug_unavailable` 两种控制帧都被渲染（不静默丢弃）
    - 行渲染 channel 与结构化字段

### Rule: webui-extension-diagnostics — 插件与诊断帧在时间线上可见

`handleEvent` 曾经只消费 20 个事件类型，其余全部落进 `traceEvent`——而它只在调试抽屉打开时渲染一行事件名。结果是整个 Web UI 无法回答「我配的 Lua 插件 / LSP 服务器到底生效了没有」：一个报了问题的 `code-quality`、一个注入了诊断的 `lsp`，与一个根本没装的东西，在页面上完全一样。

所以这四类帧必须有各自的面，并且落在兜底臂**之前**（否则被 `traceEvent` 吞掉，代码还在、行为已死）：

- `hook_context_injected` — 插件归因 + 正文按行；模型面 `<system-reminder>` 信封剥掉；
- `lsp_diagnostics_injected` — 服务器名 + 严重度摘要 + 条目前 6 行；
- `lua_run_report` — **只**渲染分类与成本形状（错误原文与 terminal 文本留在会话 JSONL，见 `shadow-tui` 的同名 Forbidden）；
- `hook_failed` — 钩子名、事件与失败原因，按错误级别。

场景: 四类插件诊断帧各自成行（critical）
  标签: critical
  测试:
    过滤: test_app_js_renders_hook_feedback_row
    过滤: test_app_js_renders_lsp_diagnostics_row
    过滤: test_app_js_lua_report_shows_cost_shape_only
    过滤: test_app_js_renders_hook_failed_row
    过滤: test_app_js_extension_frames_precede_the_trace_fallback
    层级: 单元
  假设 内嵌 `app.js` 的 `handleEvent`，以及四类事件（钩子反馈、LSP 诊断、插件运行报告、钩子失败）
  当 检查事件分派臂
  那么 以下各条同时成立：
    - 钩子反馈行由插件归因驱动（stem 优先、事件 `hook` 兜底），不是只报事件名
    - 信封两半被识别并剥掉，正文才进时间线
    - LSP 行同时具备带摘要与不带摘要两种标题、条目前提按数组形状设守卫
    - 插件运行报告分支体内不出现 terminal 文本与错误原文（只成本形状）
    - 四条臂都排在 `event.seq !== undefined` 兜底之前

### Rule: webui-client-behavior — 浏览器端行为（资产源面钉定）

场景: 回合边界闭合 assistant 块 等 6 项见证
  标签: critical
  测试:
    过滤: test_app_js_turn_boundary_closes_assistant_block
    过滤: test_app_js_renders_external_strings_text_only
    过滤: test_app_js_mime_check_is_regex_test_call_form
    过滤: test_app_js_upload_gates_mirror_server_caps
    过滤: test_app_js_wording_tracks_protocol_display_text
    过滤: test_app_js_stop_state_sends_cancel_frame
    层级: 单元
  假设 回合边界闭合 assistant 块：一个回合结束、下一个回合开始；外部字符串只当文本渲染：外部来源的字符串（如文件名）；MIME 检查必须是 test 调用形式：`app.js` 的 MIME 白名单实现；上传门与服务端上限对齐：客户端的上传门与服务端的媒体类型/数量上限；文案跟随协议显示文本：协议侧的显示文本投影；停止态发取消帧：发送按钮进入停止态
  当 回合边界闭合 assistant 块：新的 text_delta 到达；外部字符串只当文本渲染：渲染；MIME 检查必须是 test 调用形式：检查调用形态；上传门与服务端上限对齐：比对；文案跟随协议显示文本：检查 `app.js` 的文案来源；停止态发取消帧：用户点击
  那么 以下各条同时成立：
    - 回合边界闭合 assistant 块：上一回合的 assistant 块已被闭合，新文本开新块（不跨回合粘连）
    - 外部字符串只当文本渲染：只走文本节点路径，不做 HTML 解释——否则文件名就是一个 XSS 面
    - MIME 检查必须是 test 调用形式：写成 `regex.test(...)`；正则字面量被直接当函数调用是运行时 TypeError，只在用户拖文件时暴露
    - 上传门与服务端上限对齐：客户端的门镜像服务端常量（不一致会让用户看到「客户端放行、服务端拒绝」）
    - 文案跟随协议显示文本：跟随同一份显示文本，不自建一套措辞
    - 停止态发取消帧：发出 cancel 帧（而不是再发一次提交）

场景: 审批卡发审批帧且结算摘掉 pending 等 6 项见证
  测试:
    过滤: test_app_js_permission_dialog_sends_approval_frame
    过滤: test_app_js_approval_card_settle_flips_pending_class
    过滤: test_app_js_approval_card_keyboard_enter_escape_tab
    过滤: test_app_js_question_dialog_guards_and_ready_state
    过滤: test_app_js_question_options_guard_and_backlog_badge
    过滤: test_app_js_session_state_restores_controls
    过滤: test_app_js_session_state_surfaces_queue_backlog
    层级: 单元
  假设 审批卡发审批帧且结算摘掉 pending：一个待审批的权限请求卡；键盘面：一张未结算的审批卡；提问对话框的守卫与就绪态：非数组 `questions`、缺失选项、以及有待答积压；会话状态恢复控件与积压：一次重连后的会话状态帧；索引的可访问性标签与实时区：内嵌索引文档；样式表层：内嵌样式表
  当 审批卡发审批帧且结算摘掉 pending：用户作出决定并结算；键盘面：按 Enter / Escape / Tab；提问对话框的守卫与就绪态：渲染对话框；会话状态恢复控件与积压：应用；索引的可访问性标签与实时区：检查可访问性标记；样式表层：检查变量与工具卡片面
  那么 以下各条同时成立：
    - 审批卡发审批帧且结算摘掉 pending：发出审批帧，且结算后摘除 pending class（否则一张已决的卡看起来仍在等待）
    - 键盘面：Enter 走「允许」、Escape 走「拒绝」（与点按钮同一条发送路径，不是第二套逻辑）；
      Tab 只在自己这张卡的两个按钮之间循环，不把焦点放走进而让持卡人按到别处；
      已结算的卡不再响应这三个键（否则审计痕迹会被再编辑一次）
    - 提问对话框的守卫与就绪态：不抛 TypeError，选项渲染有守卫，积压显示徽标
    - 会话状态恢复控件与积压：控件按状态恢复（该停的停、该发的发），队列积压被呈现出来
    - 索引的可访问性标签与实时区：交互控件带标签，时间线区域标注为文本区（**不是** live region：
      逐 token 播报会让屏幕阅读器无法使用；状态变化有独立的 `#live-status`）
    - 样式表层：主题变量与工具卡片的样式面在场（UI 契约的一部分）

### Rule: session-sidebar — 会话侧栏（Phase 3）

侧栏是「这个项目有哪些会话」的唯一入口。它读的是服务端两个只读面（`/api/sessions` 与
`/api/sessions/{id}/events`），**不自己推导会话集合**。

会话内容本身就是敏感面（提示原文、工具参数里的文件体），所以侧栏与回放走的每个请求都
必须带同一个 token；会话行只以文本节点渲染文件名/标题，不用 `innerHTML`。

场景: 侧栏骨架与单一代请求入口 等 2 项见证
  标签: critical
  测试:
    过滤: test_index_html_declares_the_session_sidebar
    过滤: test_sessions_js_has_no_inner_html_and_one_http_helper
    层级: 单元
  假设 内嵌索引文档，以及侧栏脚本的面
  当 检查骨架与脚本的调用形态
  那么 以下各条同时成立：
    - 侧栏骨架在场：索引里有 `#sidebar` 与 `#session-list`，且列表容器带可访问名（它是一个区域，不是一坨 div）
    - 单一取数入口且无 innerHTML：侧栏脚本只有一个 HTTP 取值函数（token 只在一个地方拼），
      且不出现 `innerHTML`——会话标题来自磁盘，任何 HTML 解释都是一个注入面

场景: 会话行与当前驱动会话 等 2 项见证
  测试:
    过滤: test_sessions_js_marks_the_current_session_row
    过滤: test_webui_heading_uses_the_sessions_title_projection
    层级: 集成
  假设 一份列表响应，其中 `current_session_id` 指向某一行；一份首条提示是 harness 注入信封
    （`<skill name=…>` / 继续 --- [planning-with-files]）的会话
  当 渲染侧栏
  那么 以下各条同时成立：
    - 那一行带选中态标记，且行文本回落顺序为 标题 → 首条提示 → id（与 CLI picker 同序）；
      降级的行（oversized/corrupt/too-new）显示其降级原因而不是静默消失
    - 顶栏标题与会话行是**同一个投影**：信封 → 「技能：{name}」/「继续上次的计划」，
      未命名会话 → 「未命名会话」（绝不是一个 UUID）
    - 两个面拿的是同一个函数的输出（`ShadowSessions.titleFor`），顶栏不得自己再推导一遍：
      同一行在两个位置必须逐字相同

### Rule: history-replay — 刷新与重连按文件窗口重建时间线（Phase 3）

刷新页面会丢掉连接，而时间线此前只存在于内存里，所以「刷新 = 白纸」是本 UI 最严重的一条。
回放走的是**会话文件里的 `seq`**（稠密行号），不是传输层经 `renumber` 重编的 wire seq——
两者是不同的序列，混用会请求一个不存在的窗口。

回放不是「把所有事件当噪音行画出来」：未知事件在回放里**跳过**，只在实时流里作为可诊断行
出现（旧形态把 38 种未消费事件画成 `[seq] type`，一次回放就是满屏噪音）。

场景: 首屏按窗口重建且未知事件不产噪音 等 3 项见证
  标签: critical
  测试:
    过滤: test_app_js_replays_history_before_live_frames
    过滤: test_model_supports_reset_and_turn_replacement
    过滤: test_app_js_replay_skips_unknown_events
    层级: 集成
  假设 一个已存在的会话文件窗口；以及一次回放里出现的时间线未消费的事件类型
  当 打开页面 / 重连成功；回放该窗口
  那么 以下各条同时成立：
    - 回放先于实时帧：连接建立时先按窗口重建时间线，再让实时帧追加（顺序反了会把同一段内容画两次）
    - 模型可重置且可按回合替换：模型提供 `reset()` 与按 `turnId` 替换，回放与补齐不需要重建整个渲染器
    - 回放跳过未知事件：未消费的事件类型在回放路径上不产生任何行

场景: 回合结束后按锚点补齐
  测试:
    过滤: test_app_js_tops_up_from_the_replay_anchor
    层级: 集成
  假设 一次重连发生在回合中途（该回合前半段尚未落盘），以及回放窗口的 `last_seq`
  当 那个回合的 `turn_completed` 到达
  那么 用 `after=<锚点>` 拉回该回合的文件版本，按 `turn_id` 替换此前由实时帧渲染的块，
    并把锚点推进到响应的 `last_seq`——否则重连期间的半段会永久缺失或重复

场景: 提问与回答落在同一个回合里
  标签: critical
  测试:
    过滤: test_replay_keeps_prompt_and_answer_in_one_turn
    过滤: test_live_prompt_bubble_is_adopted_by_started_turn
    层级: 集成
  假设 回放：会话文件里同一回合的 `user_prompt` 出现在 `turn_started` 之前（文件就是这个顺序）；
    实时：输入卡在服务端命名该回合之前就画出了操作者的气泡
  当 回放该窗口；提交一条提示
  那么 以下各条同时成立：
    - 一个 id 一个回合：同一 `turn_id` 的两帧落在同一个回合里，不追加同 id 的第二个回合——
      渲染层按 `data-turn-id` 找 section，两个同 id 回合会被并进同一个 section，被挤掉的那个
      回合的块**永远不画**（回放时提问整段消失就是这么来的）
    - 实时气泡被采纳：无 id 的气泡开出一个 pending 回合，`turn_started` 到了就地改名复用，
      不并排长出第二个回合——否则提问与回答渲染成两个回合
    - 顺序与键：提问在回答之前，section 的键是服务端给的 `turn-1`，不是合成 id

### Rule: design-tokens — 设计令牌单源（Phase 4）

界面此前没有字号阶梯、没有间距体系、没有语义色：`h1` 与正文同为 16px，两态卡片底色
对比度实测 1.00:1。令牌表是这些缺陷的共同解。

令牌只定义一次，明暗两套成对出现；语义色必须与 TUI `Palette`（`shadow-tui/src/render/mod.rs`
的 `accent`/`warn`/`error`/`add`/`remove`/`ok`/`user_bg`/`tool_*`）同源，否则两端会各说各话。

场景: 令牌表成对且语义色同源 等 2 项见证
  标签: critical
  测试:
    过滤: test_style_css_surface_variable_and_tool_card_face
    过滤: test_cache_control_policy_is_single_sourced_per_asset
    层级: 单元
  假设 内嵌样式表
  当 检查令牌声明
  那么 以下各条同时成立：
    - 明暗成对：每个语义/文字/描边令牌在浅色 `:root` 与深色块各出现一次，且两值不同
      （一侧缺失会让该主题回落到继承色，实测过的 1.18:1 对比度就是这样来的）
    - 语义色同源：`--accent` / `--warn` / `--error` / `--ok` / `--tool-*` 的浅色值与 TUI
      `Palette` 的浅底可读化值一致（本仓两端只有一份真相）
    - 字号阶梯与间距单源：`--fs-11/12/13/14/15/16/20` 与 `--sp-1..11` 各只声明一次；
      正文 14px 与 TUI 及参考实现的默认一致
    - 卡片同一套令牌：审批卡与工具卡的等待面都消费 `--warn`，不允许两张卡各有一份色

### Rule: markdown-render — 助手正文按 GFM 子集渲染（Phase 4）

助手文本是 markdown。此前它按纯文本显示：表格是竖线、代码块是裸三反引号、行内 code 是
反引号本身。渲染器必须是零依赖手写（本 crate 禁构建工具），且必须是**安全的**——它输出的
每个来自模型的字符串都走文本节点，绝不拼 HTML。

场景: 块级与行内语法 等 4 项见证
  标签: critical
  测试:
    过滤: test_markdown_renders_headings_lists_and_code_fences
    过滤: test_markdown_renders_tables
    过滤: test_markdown_renders_inline_code_and_emphasis
    过滤: test_markdown_leaves_unterminated_fence_literal
    层级: 集成
  假设 一份含标题/有序与无序列表/围栏代码块的文档；一份 GFM 表格；一份含行内 code、粗体、链接的行；一份流式中尚未闭合的围栏
  当 渲染
  那么 以下各条同时成立：
    - 块级语法：标题产出对应级别元素，列表产出列表元素，围栏代码块产出 `pre > code` 且带语言标记
    - 表格：产出 `table`，首行是 `th`，其余是 `td`（GFM 的 `|---|` 分隔行不产出单元格）
    - 行内语法：行内 code 产出 `code`（内容原样，不再解析其中的 markdown）；粗体产出 `strong`；链接产出 `a` 且 `href` 只接受安全协议
    - 未闭合围栏：流式中的半截代码块按纯文本段渲染，不产出半个 `pre`（否则每个 delta 都在重建节点树）

场景: 渲染器绝不解释 HTML 等 2 项见证
  标签: critical
  测试:
    过滤: test_markdown_never_interprets_html
    过滤: test_markdown_rejects_unsafe_link_protocols
    层级: 集成
  假设 模型输出里含 `<script>`、`<img onerror=...>` 与 `javascript:` 链接
  当 渲染
  那么 以下各条同时成立：
    - 标签按字面文本显示：不产出 script/img 元素，尖括号内容作为文本出现在输出里
    - 危险协议链接不可点击：`javascript:` / `data:` 的 `href` 被拒绝（降级为纯文本或空 href），
      只允许 `http(s)` / `mailto` / 站内相对路径

### Rule: tool-projection — 工具结果按类型投影（Phase 4）

原始 JSON 参数与结果此前一律铺开：`write` 的 arguments 是一整份文件体，与结果视觉同级。
投影把每种工具压成「一行的摘要 + 按需展开的体」。

场景: 五类工具的投影 等 3 项见证
  标签: critical
  测试:
    过滤: test_render_projects_each_tool_family
    过滤: test_render_collapses_long_tool_output
    过滤: test_render_strips_ansi_from_tool_output
    过滤: test_embedded_cjk_font_actually_renders
    层级: 集成
  假设 bash / read / edit / grep / 未知工具各一条调用与结果；一条超过折叠阈值的输出；一条含 ANSI 转义序列的输出
  当 渲染工具行
  那么 以下各条同时成立：
    - 每类有专属摘要：bash 显示命令、read/edit 显示路径、grep 显示模式、未知工具回落到自己的名字
      （回落意味着新工具无需改渲染器就可显示）
    - 超长输出折叠：默认显示末 15 行，其余给「展开全部（N 行）」；行数写在按钮上
    - ANSI 剥除：输出里不残留 `\\u001b[` 序列（终端颜色码在浏览器里是乱码）

### Rule: embedded-font — 内嵌 CJK 子集（Phase 4，裁决 3）

不依赖系统字体：两份 woff2 随二进制内嵌，靠 `unicode-range` 分流，纯英文界面永不下载 CJK 段。
代价是二进制 +1.8 MB（实测 29.7 MB → 结构上多 1.83 MB 的 `.rodata`）。

子集必须覆盖 **GB2312 全集**而不是只取一级：「渲」「阈」在二级区，而「渲染」「阈值」是本仓的
核心词。源字体本身缺 `▸ ✕ ✓` 等字形（实测），所以这些符号一律用 CSS 画或用 SVG，不依赖字符。

场景: 字体真的被浏览器加载 等 2 项见证
  标签: critical
  测试:
    过滤: test_embedded_cjk_font_actually_renders
    过滤: test_content_version_hashes_through_the_protocol_single_source
    层级: 集成
  假设 一个已打开的页面，以及一次对 `14px "Shadow UI Sans"` 的显式加载（字串含「渲」「阈」这两个二级区汉字）
  当 等 `document.fonts.ready`，再枚举 `document.fonts`
  那么 以下各条同时成立：
    - 内嵌面全部 `loaded`：任一子集 404 或解析失败都会让该面停在 `unloaded`——那时页面会静默回落到
      系统字体，在恰好有中文字体的机器上看不出问题，这条断言把那种退化变成红
    - 家族名是 `Shadow UI Sans`：OFL 保留字体名，修改版不得沿用 Noto/Source
    - 字形可度量：`渲` 的宽度非零（缺字形会画成豆腐块，仍有宽度——那一层由截图基线兜）

### Rule: right-rail — 右栏三面板（裁决 1，Phase 5）

右栏固定 360px，`≤1080px` 隐藏。三个面板各自的数据来源都已裁决过：

- **改动**：前端从工具参数自算 diff（`edit` 的 `old_string`/`new_string`、`write` 的 `content`、
  `apply_patch` 的 `patch`），行数取 `tool_result` 文本里的 `(+N -M)`。**零新增接口**。
- **文件**：读 `/api/workspace/tree`（新的只读面，见 server 合约），并把本会话的改动**叠加**在
  目录树上（2026-11-04 裁决）：目录行只负责展开/折叠；被本会话改过的文件行显示累计 `+N −M`，
  点击定位到该文件最近一次改动的工具卡。**不读文件内容**——那是 tech-assessment §8.3 明确推迟的
  另一条面。
- **输出**：`tool_call{bash}` + `tool_result`。**不是终端**，不引入 PTY。

三者都用同一条空态规则：没有内容时给文案，不是空白面板。

改动卡的头行同时是**定位入口**（设计规格 §3.16.3）：点击后中间列滚到对应工具卡。身份必须是
**call_id**——同一文件被同一回合改两次时，点哪张卡就落到哪次调用；按路径找会落到错误的那张。
文件行没有单一 call_id（它按文件聚合），所以取**最近一次**改动；匹配按 `/` 边界，绝不按
basename——`src/lib.rs` 与 `vendor/lib.rs` 是两个文件。

场景: 三个面板都有空态且不发明数据 等 3 项见证
  标签: critical
  测试:
    过滤: test_render_rail_panels_have_empty_states
    过滤: test_render_output_panel_is_bash_only
    过滤: test_index_html_declares_the_rail
    层级: 集成
  假设 三个面板都有空态且不发明数据：一个没有任何工具调用的会话；输出面板：一个会话里有 bash 与非 bash 工具各一条；索引文档
  当 渲染右栏
  那么 以下各条同时成立：
    - 空态：三个面板各显示自己的文案，面板不是空白
    - 输出面板只收 bash：非 bash 工具不出现在输出面板里（它是「模型执行的命令」，不是全部工具）
    - 骨架在场：索引里有 `#rail` 与三个面板容器，且带可访问名

场景: 改动面板的 diff 与服务端行数一致
  标签: critical
  测试:
    过滤: test_render_diff_counts_match_server_counts
    层级: 集成
  假设 一条 `edit` 调用：`old_string` 与 `new_string` 各改 3 行，结果文本带 `(+3 -3)`
  当 渲染改动面板
  那么 面板显示的 `+N −M` 与服务端报的完全相等；`write` 只显示 `+N`（文件原本是否存在未知，
    所以不显示 `−M`）；卡上标注「仅显示改动区域」——参数里没有文件其余内容，5 行 diff 不代表
    文件只有 5 行

场景: diff 折叠阈值与统一行渲染 等 2 项见证
  测试:
    过滤: test_render_diff_collapses_beyond_the_threshold
    过滤: test_render_diff_marks_added_and_removed_lines
    层级: 集成
  假设 diff 折叠阈值与统一行渲染：一次改动产生 40 行 diff，以及一次含增删与上下文行的改动
  当 渲染
  那么 折叠阈值是 9 行（参考实现 `CHAT_DIFF_MAX_LINES = 9`），超出给「展开完整 diff（N 行）」；
    增行带 add 类、删行带 del 类、上下文行不带类

场景: 点击改动卡定位到对应工具卡
  测试:
    过滤: test_render_rail_change_card_locates_its_tool_card
    层级: 集成
  假设 两个 `edit` 调用指向同一路径但 call_id 不同（`c1` / `c2`）；目标回合落在渲染窗口之外；
    另有一张 call_id 不在模型里的改动卡
  当 点击改动卡的头行
  那么 以下各条同时成立：
    - 按 call_id 定位：点 `c1` 后中间列滚到 `c1` 的工具卡，视口顶部偏差 ≤ 8px，
      而不是同路径的 `c2`（身份是 call_id，不是路径）
    - 窗口自动展开：目标回合原本在窗口之外，点击后先渲染再滚动，不出现「点了没反应」
    - 落点可见：被定位的卡带 `data-located`，同路径的另一张不带
    - 找不到就不动：call_id 不在模型里时滚动位置不变，绝不落到错误卡片

场景: 文件行叠加本会话改动并可定位
  测试:
    过滤: test_render_rail_file_rows_carry_session_counts_and_locate
    层级: 集成
  假设 一棵工作区树（`src/lib.rs`、`src/other.rs`、`vendor/lib.rs`、`README.md`），以及三次改动：
    `src/lib.rs` 先被 `edit`（+1 −1）、后被 `write`（+2）改，其中 `write` 的参数是带工作区根
    前缀的绝对路径；`README.md` 被 `edit` 一次
  当 渲染文件面板，然后点击 `src/lib.rs` 行，再点击 `src/` 目录行
  那么 以下各条同时成立：
    - 计数按文件累计：`src/lib.rs` 显示 `+3 −1`；`README.md` 显示自己的 `+N −M`
    - 路径按 `/` 边界对齐：绝对路径与树里的相对路径算同一个文件；`vendor/lib.rs` 不带任何计数
      （不许按 basename 匹配）
    - 定位取最近一次：点击落到 `src/lib.rs` 最近一次改动的 call_id，聚合行没有单一身份
    - 无改动的行不是按钮：`src/other.rs` 保持 `div`，不制造死按钮
    - 叶子行标签是条目名：`src/lib.rs` 行显示 `lib.rs`，完整路径在 `data-path` 上——
      父目录行已经把路径拼出来了，叶子再写全路径会把树读成列表
    - 目录行只负责展开：目录行不带计数；有改动的文件所在目录默认展开，点击后就折叠，且
      后续渲染不再强行展开（读者的选择优先）

场景: 文件面板按目录逐层取，不一次拉整棵树
  标签: critical
  测试:
    过滤: test_file_panel_walks_one_directory_at_a_time
    层级: 集成
  假设 一次启动时的工作区根（只有一层，含 `.git` 与 `crates/`），以及读者点开一个目录
  当 渲染文件面板；点开目录；某个目录的列举失败
  那么 以下各条同时成立：
    - 一次一层：每个请求都是 `depth=1`，展开哪层就取哪层——一次拉整棵树会在任何真实工程上
      撞条目上限（本仓深度 4 约 1,100 条对上限 500，旧形态据此整面板空白）
    - 点目录才取：渲染根的时候不发起任何额外请求，点开才取那一层，取到后才展开
    - 点条目不入面板：以 `.` 开头的条目不列出——`.git` 的第二层是数千个哈希目录，
      列出来只会把面板变成噪音，没有任何一行是这里要的
    - 失败只标记自己那一行：列举失败的目录在该行标 `data-load-failed`，不提供死按钮，
      且不在后续每次渲染里重试（那是请求循环）

### Rule: density-tiers — 四档细节（裁决 2，Phase 5）

四档是**四组独立的折叠开关**，不是字号微调。实现形态是容器属性 + CSS：切档位换
`#transcript[data-mode]`，折叠全由选择器驱动，**零重渲染**。

三条硬约束：
1. **运行中的回合永不折叠**（哪一档都一样）——否则看不到它正在做什么；
2. 档位存 `localStorage`（`shadow.webui.mode`），不写服务端：呈现偏好属于客户端；
3. **切档位后保住滚动锚点**，否则用户切一下就被弹回顶部。

场景: 切档位不重建时间线且运行中回合恒展开 等 3 项见证
  标签: critical
  测试:
    过滤: test_render_density_switch_changes_container_attribute_only
    过滤: test_render_density_persists_to_local_storage
    层级: 集成
  假设 切档位不重建时间线且运行中回合恒展开：一条已完成的回合与一条运行中的回合；一次档位切换
  当 切到 `compact` 再切到 `verbose`
  那么 以下各条同时成立：
    - 只改属性：`#transcript` 的 `data-mode` 变了，而 `.turn` 节点身份未变（不是重建）
    - 运行中恒展开：四档下 `[data-state="running"]` 的回合体都可见（这条与上一条由同一个见证覆盖：
      它先切到 `compact` 断言运行中的回合体仍可见，再切到 `verbose` 断言已完成回合体重新可见）
    - 偏好持久：写入 `shadow.webui.mode`，刷新后仍是该档

场景: 档位改变信息密度而不是删内容
  测试:
    过滤: test_render_density_keeps_every_block_in_the_model
    层级: 集成
  假设 一条含推理、工具与助手文本的已完成回合
  当 切到最精简的一档
  那么 模型里的块一个不少（折叠是 CSS 的可见性，不是丢数据）；`compact` 档的组标题不显示实时细节，
    而 `standard` 显示

### Rule: turn-tail — 回合尾统计（Phase 5）

`turn_usage` 事件此前完全不渲染，于是**缓存命中率在界面上不可见**——而本仓的硬红线是稳态
命中率 ≥ 99%。这个指标必须在界面上能看到。

场景: 回合尾显示用量与缓存命中率 等 3 项见证
  标签: critical
  测试:
    过滤: test_render_turn_tail_shows_usage_and_cache_hit
    过滤: test_render_turn_tail_omits_absent_usage
    过滤: test_render_turn_tail_copies_and_retries
    层级: 集成
  假设 回合尾显示用量与缓存命中率：一条带 `prompt_cache_hit_tokens` 与 `completion_tokens` 的 `turn_usage`；一条没有 usage 的回合；一个已完成的回合带动作行
  当 渲染回合尾；点击复制；点击重试
  那么 以下各条同时成立：
    - 统计：命中率按 `hit / (hit + miss)` 算出并带 `%`，输入输出与缓存并列；没有 usage 的回合
      不显示空的统计行（「0 tokens」比没有更误导）
    - 复制：复制该回合的助手正文（不含统计药丸）
    - 重试：用该回合的用户提示词重新提交一条 `user_input`——这是零 wire 变更的重发，
      所以断线与回合在飞时都必须禁用（否则按一下就是一次没有去处的提交）
    - 规格里的第三个动作「反馈」全仓没有落点，本实现**不造空按钮**，作为已知缺口记录

### Rule: composer-input — 输入项（Phase 5，解 P2-1/P2-2/P2-3）

输入此前是单行 `<input type=text>`：Shift+Enter 直接提交，粘贴多行被压成一行，粘贴贴图不可用。

场景: 多行输入与 IME 组合 等 3 项见证
  标签: critical
  测试:
    过滤: test_index_html_uses_a_textarea
    过滤: test_app_js_sends_on_enter_and_breaks_on_shift_enter
    过滤: test_app_js_ignores_enter_during_ime_composition
    层级: 集成
  假设 多行输入与 IME 组合：输入卡；一次 Shift+Enter；一次 IME 组合中的 Enter
  当 键入
  那么 以下各条同时成立：
    - 多行：输入卡是 `textarea`（`<input>` 承载不了换行），且声明 `resize: none` 与自适应高度
    - Enter 发送、Shift+Enter 换行：两者分开处理，Shift+Enter 不提交
    - IME 组合期不发送：`compositionstart` 到 `compositionend` 之间的 Enter 是「确认候选词」，
      不是提交——中文输入法用户会在这里被迫发出半句话

场景: 输入框的 `/` 与 `@` 补全
  标签: critical
  测试:
    过滤: test_completion_matches_commands_like_the_tui
    过滤: test_completion_matches_files_and_mentions_by_path
    过滤: test_composer_slash_menu_lists_the_servers_catalog_and_enter_applies
    过滤: test_composer_mention_menu_reads_one_tree_level
    层级: 集成
  假设 光标前是一个 `/` 开头的命令 token；光标前是一个 `@` 开头的路径 token；普通散文；
    以及一个服务端已下发命令目录的页面
  当 键入 `/re`；键入 `@src/li`；键入一句话；在菜单上按 Enter / Tab / Esc / 上下键
  那么 以下各条同时成立：
    - 命令候选来自服务端目录：菜单只列 `session_state.slash` 里的条目——目录与派发同源，
      列出来的一定执行得了（列一条服务端会拒绝的命令就是骗人）
    - 命令按子序列匹配、文件按路径打分：与 TUI `complete.rs` 同一套规则——命令名用子序列
      （`/comp` 找到 `/compact`），文件用分数表（全名精确 > 名字前缀 > 名字子串 > 路径子串），
      所以 `src/lib.rs` 与 `vendor/lib.rs` 不会互相冒充
    - 文件候选来自同一棵已过评审的树：`@` 只读 `GET /api/workspace/tree` 已加载的那一层，
      与「文件」面板看到的是同一棵；不新增任何 HTTP 面，未加载的层按需取
    - 键面与 TUI 对齐：上下移动、Tab 应用、Enter 应用（下一次 Enter 才提交）、Esc 关闭且不改文本；
      菜单消费的按键不得穿透到提交监听（同一元素上的第二个监听器会把应用当成提交）
    - 只认光标下的 token：段落前面出现过的 `/` 或 `@` 不会让菜单一直开着，空白之后菜单关闭

场景: 任务卡与子代理运行内容
  标签: critical
  测试:
    过滤: test_task_card_names_the_agent_instead_of_dumping_arguments
    过滤: test_subagent_row_shows_the_childs_run_content
    过滤: test_subagent_frames_land_in_the_parent_turn
    过滤: test_background_delegations_render_in_a_pinned_band
    层级: 集成
  假设 一次 `task` 工具调用（带 `description` / `agent` / `background`）；一个子代理行带着
    它自己的推理、动作与结果；一个 detached 委派仍在运行；以及一条子代理事件（其 `turn_id`
    是子代理自己的 id）
  当 渲染工具卡、子代理行与后台带；把子代理事件投进帧分发
  那么 以下各条同时成立：
    - 任务卡不倾倒参数：折叠行显示 `description`（工具 schema 称它为「这次委派的展示身份」）
      与 agent 名，`background: true` 额外标「后台」；提示词正文不进时间线——它是模型写给子代理的
      指令文本，不是操作者内容（TUI 的 task 卡同样不给展开参数面）
    - 子代理行可展开出运行内容：推理 / 动作 / 结果分别带 TUI 的 `✻` / `●` / `⎿` 标记，
      助手文本原样显示；活动尾部有上限（120 条），超出丢最旧的、保留最新的
    - 子代理事件归父回合：子代理事件的 `turn_id` 是子代理 id，拿它当回合键会开出一个永不
      settle 的回合（实测：真模型下父回合整段超时都是 running）——这类事件不带回合键，
      落到父回合当前回合里
    - 后台带：detached 委派渲染在时间线之外（裁剪窗口碰不到它），一行一个，带 agent 名与
      已运行时长（≥1s 一位小数秒 / 否则整毫秒）；集合为空时带整体隐藏，不留空框

场景: 粘贴贴图与排队可见性
  测试:
    过滤: test_app_js_pastes_images_from_the_clipboard
    过滤: test_app_js_renders_the_steer_queue
    层级: 集成
  假设 粘贴贴图与排队可见性：一次剪贴板粘贴（含图片）；一条 `steer` 事件
  当 处理
  那么 粘贴的图片进入附件托盘（与选择文件同一条路径）；插话渲染成「已排队 · 下一请求生效」的一条，
    而不是与普通消息同形——否则用户无法判断插话是否落地

场景: 工具条只读显示模型与 effort 等 2 项见证
  标签: critical
  测试:
    过滤: test_composer_shows_the_model_and_effort_read_only
    过滤: test_composer_focus_ring_uses_the_accent_token
    层级: 集成
  假设 工具条只读显示模型与 effort：当前会话行的 `model` 与摘要帧的 `effort`；输入卡获得焦点
  当 渲染工具条；聚焦输入框
  那么 以下各条同时成立：
    - 只读：模型与 effort 以文本显示，控件是 `span` 而不是 `select`/`button`——切换模型或 effort
      需要新的 wire 面与会话中途换模型的能力（缓存前缀会整段失效），本轮不做。
      模型取自会话列表行的 `model`（存储自己解析的名字），effort 取自摘要帧（服务端契约
      `effort-face` 钉住它来自装配时的同一次解析）
    - effort 缺席不显示空壳：未配置 effort 时该行不出现，而不是显示一个空标签
    - 焦点光环：`:focus-within` 时边框走 `--accent` 并叠 3px `--accent-soft` 光环（只在焦点时出现，
      不是常驻的强调）

### Rule: i18n — 中英双语（裁决 4，Phase 5）

文案**永不由服务端下发翻译好的句子**：服务端只发结构化的码，前端查表。这条是双语的根，也是
为什么协议几乎不用改——事件的 `kind` 早就是码了。

翻译的**边界**（最容易做错的一处）：UI 文案与工具**动作词**翻译；工具**标识名**
（`bash`/`read`/`grep`）、JSON 字段名、命令原文、文件内容、用户输入、模型输出、会话标题、
错误**原文**一律不翻译。时间与数字走 `Intl`，不手写 `MM:SS` 拼接。

场景: 两个语言的 key 集完全相等
  标签: critical
  测试:
    过滤: test_i18n_en_covers_zh_keys
    过滤: test_i18n_lookup_falls_back_to_the_key_itself
    过滤: test_i18n_tables_match_the_json_sources
    层级: 集成
  假设 两份语言表与一次缺失 key 的查找
  当 比对 key 集 / 查一个不存在的 key
  那么 以下各条同时成立：
    - key 集完全相等：缺也红、多也红（缺 key 静默回落等于发布半句外文）
    - 查不到时显示 key 本身：不是空白——失踪的文案必须可定位

场景: 语言解析与 html lang 同步
  标签: critical
  测试:
    过滤: test_i18n_resolves_query_then_storage_then_navigator
    过滤: test_html_lang_tracks_locale
    层级: 集成
  假设 语言解析与 html lang 同步：`?lang=en`、`localStorage['shadow.webui.lang']`、`navigator.languages`、以及都没有
  当 打开页面 / 切语言
  那么 解析顺序是 `?lang=` → localStorage → navigator（先精确 `zh-CN` 再主语言 `zh`）→ `zh`；
    `<html lang>` 跟着变（`zh` → `zh-CN`、`en` → `en`）——AT 与浏览器特性读这个属性，
    过期的值会误报文档语言

场景: UI 字符串不再内联在脚本里 等 5 项见证
  标签: critical
  测试:
    过滤: test_app_js_has_no_inline_ui_strings
    过滤: test_asset_scripts_have_no_inline_ui_strings
    过滤: test_app_js_wording_tracks_protocol_display_text
    过滤: test_sidebar_wording_tracks_locale
    过滤: test_error_classes_are_translated_and_messages_are_not
    层级: 集成
  假设 UI 字符串不再内联在脚本里：`assets/` 下每个脚本的源面；协议侧的显示文本投影；侧栏空态；
    错误事件的 `kind` 码与 `message` 原文
  当 检查脚本里是否有中文字面量或成句英文；切语言后重绘侧栏；渲染一条错误事件
  那么 以下各条同时成立：
    - 无内联文案：UI 句子只能来自 `t(key)`，且守卫覆盖**全部**脚本（只守 app.js 会漏掉
      render.js 里的回合标签）；工具标识名与 JSON 字段名不在检查范围内（它们不翻译）
    - 文案不再钉死协议句子：`cwd_reset` 一类提示改用结构化字段（`notice.kind` + `notice.dir`）
      查表，而不是把协议的英文句子当 UI 文案——否则双语界面里会混进一句英文
    - 表里的键确实被消费：侧栏空态在 `zh` 与 `en` 下分别显示各自语言的句子（只建键不接线
      等于发布半句外文）
    - 错误分类翻译、错误原文不翻译：每个 wire 错误码都映射到两张表里都有的键，
      而 `message` 逐字透传（翻译错误正文会让 operator 搜不到 provider 文档里的原句）

### Rule: reasoning-streaming — 推理行的流式指示（§3.8）

推理行折叠成一行后，读者需要知道它仍在增长：流式中的摘要文字走 `shimmer` 渐变；块完成后
动画撤下，摘要与竖线保留（痕迹可查）。摘要前移只在**段落完成**时发生，所以 shimmer 是
「还在写」的唯一信号，不能被逐字抖动代替。

场景: 流式推理显示 shimmer 且完成即停
  标签: critical
  测试:
    过滤: test_render_reasoning_shimmers_while_streaming
    层级: 集成
  假设 一个正在流式的推理块（`open` 为 true）
  当 渲染，随后该块收到完成态（`open` 为 false）
  那么 流式中摘要元素带 `data-streaming="true"` 且计算样式上跑 shimmer 动画；完成后该属性撤下、
    计算样式的动画为 `none`，摘要文字与竖线仍在

### Rule: code-syntax-colors — 代码块四语义令牌着色（§3.6）

着色只允许四个语义令牌，配色天然跟随主题：关键字 `--tool-edit`、函数 `--tool-read`、
字符串 `--ok`、注释 `--fg-caption`。**着色不是改写**：拼起来的文本必须与源码逐字相等，
否则复制出来的命令就是错的。

场景: 代码块按四类语义令牌着色且文本逐字不变 等 2 项见证
  标签: critical
  测试:
    过滤: test_markdown_colors_code_with_four_semantic_tokens
    过滤: test_code_block_copy_copies_the_verbatim_source
    层级: 集成
  假设 一段同时含关键字、函数调用、字符串与注释的围栏代码
  当 渲染；点击复制按钮
  那么 以下各条同时成立：
    - 四类令牌：生成 `tok-keyword` / `tok-fn` / `tok-string` / `tok-comment` 四类 span
    - 文本逐字不变：代码块的文本拼接与源码逐字相等（不丢字符、不吞空白）——复制的就是这段文本
    - 复制按钮在头部：它是 `<pre>` 的兄弟而不是子节点，否则下一次流式重写正文会把按钮写掉

场景: 着色按语言取词表与注释标记 等 2 项见证
  标签: critical
  测试:
    过滤: test_code_coloring_keeps_rust_lifetimes_out_of_strings
    过滤: test_code_coloring_follows_language_comment_markers
    层级: 集成
  假设 着色按语言取词表与注释标记：一段含生命周期与 char 字面量的 Rust、一段含 `url(//host)` 的 CSS、一段含三引号字符串与 `#` 注释的 Python
  当 渲染
  那么 以下各条同时成立：
    - 生命周期不是字符串：Rust 的 `'a` 不产生 `tok-string`，char 字面量（`'x'`）仍着色为字符串
    - 词表按语言：Rust 里出现的 `and` 不是关键字（它是 Python 的词）
    - 注释标记按语言：CSS 的 `//` 不是注释（`url(//host)` 不被吞掉），Python 的 `#` 是注释
    - 三引号是一个字符串：Python 的 `"""…"""` 是一个 `tok-string`，跨行也不被拆开
    - 文本逐字不变：三段的文本拼接与源码逐字相等

场景: 着色在每个语言族都逐字不变
  标签: critical
  测试:
    过滤: test_code_coloring_is_verbatim_in_every_language_family
    层级: 集成
  假设 一份围栏样本表，覆盖全部语言族标签（rust/js/ts/python/go/c/clike/sh/sql/lua/haskell/elixir/yaml/json/css/html/纯文本/console 转录/未知标签），每份都含该族的注释形状，Rust 那份含一个转义撇号字面量 `'\''`
  当 渲染
  那么 以下各条同时成立：
    - 逐字不变（逐族）：每一族的 `<code>` 文本与源码逐字相等，且 span 拼接回去也相等——块注释扫描漏回标记会在这里红
    - 转义撇号是一个字符串：`'\''` 是一个 `tok-string`，不被当成生命周期也不会提前闭合

### Rule: subagent-row — 子代理行（§3.11）

子代理自己的载荷（文本、工具调用）是 live-only，不进会话文件；生命周期与用量（
`subagent_start` / `subagent_stop` / `subagent_usage`）才落盘。所以：
1. 子代理行由三帧驱动，名称取 `agent_name`，状态取 `ok`；
2. 用量显示轮次与耗时（`subagent_usage` 的 `rounds` / `duration_ms`），没有用量时不编造 0；
3. **child origin 的载荷不得混进主时间线**——否则实时视图里子代理的工具卡与父回合交错，
   而回放时它们又整体消失，同一段历史两种样子。

场景: 子代理生命周期与用量投影成一行 等 2 项见证
  标签: critical
  测试:
    过滤: test_render_subagent_row_shows_lifecycle_and_usage
    过滤: test_render_subagent_payload_stays_off_the_main_timeline
    层级: 集成
  假设 子代理生命周期与用量投影成一行：`subagent_start` → `subagent_usage` → `subagent_stop` 三帧；
    子代理载荷不进主时间线：携带 `origin.subagent_id` 的工具调用帧
  当 渲染
  那么 以下各条同时成立：
    - 一行：时间线上恰一行子代理行，带名称与终态（`ok` / 失败）
    - 用量：显示轮次与耗时；没有 `subagent_usage` 的行不显示「0 轮」
    - 不污染：child origin 的工具调用与文本不生成主时间线的工具卡/正文块

### Rule: turn-rail — 回合导轨（§3.3）

导轨是长会话的定位器：每回合一个刻度，当前阅读位置高亮，失败回合标红。刻度点击把该回合
滚进视口；滚动时刻度高亮跟随，而不是只标「最后一个回合」。

场景: 导轨刻度导航与失败标记
  标签: critical
  测试:
    过滤: test_render_turn_rail_navigates_and_marks_failures
    层级: 集成
  假设 三个回合，其中第二个带错误块（失败）
  当 渲染、点击第二个刻度、再滚动会话
  那么 以下各条同时成立：
    - 刻度：刻度数等于回合数，失败回合的刻度带 `err`
    - 导航：点击第二个刻度后该回合进入视口，且它的刻度带 `on`
    - 跟随：滚动到第三个回合后 `on` 移到第三个刻度（同时只有一个 `on`）

### Rule: context-ring — 输入条的上下文占用环（§3.15）

占用率不是一个可以估的量：它必须来自 agent 自己发布的 `(used, window)` 对（TUI 页脚读的
同一份）。`window` 为 0 表示「尚未发布」，此时环隐藏——画 0% 会把一次未报告的会话说成全新。

场景: 上下文环显示实时占用 等 1 项见证
  标签: critical
  测试:
    过滤: test_context_ring_reads_the_live_pair_from_the_server
    层级: 集成
  假设 一条已连接的会话，服务端已发布上下文对数
  当 收到 session_state 控制帧
  那么 环可见且 `--ctx-ratio` 是 0..1 的分位数（不是百分数、不做除法之外的推算）；
    档位取 `ok`/`warn`/`error` 之一（阈值与 TUI 的 70%/90% 同源）；读数带 `%`；
    环作为 `role="img"` 带可访问名

### Rule: history-paging — 「更早」是显式按钮，不是静默截断（§5 / P1-4）

回合窗口只能遮住视线，不能丢掉数据。折叠头因此是可点的按钮：先展开本地已加载的隐藏回合；
本地也耗尽而服务端仍报 `has_more_before` 时，按 `before=<first_seq>` 取更早一页并重建时间线。
游标是**会话文件的 seq**，不是传输层序号。

场景: 折叠头是按钮并展开本地窗口
  标签: critical
  测试:
    过滤: test_folded_head_loads_earlier_turns
    层级: 集成
  假设 模型里有 40 个回合，渲染窗口为 30
  当 渲染并点击折叠头
  那么 折叠头是 `button` 且文案带隐藏数量；点击后 40 个回合都在 DOM 里，折叠头撤下

场景: 本地窗口耗尽时向服务端取更早页
  测试:
    过滤: test_folded_head_fetches_older_pages_from_the_store
    层级: 集成
  假设 会话文件里的事件多于首屏一页，首屏回放的回合少于文件里的回合
  当 连续点击折叠头直到没有更早的回合
  那么 请求带 `before=<首屏 first_seq>`，更早的回合进入时间线，最终折叠头消失

### Rule: settings-surface — 设置面（主题 / 语言 / 档位 / 折叠时机）

此前面板上没有任何设置入口：深色令牌在样式表里成对定义却**没有写入者**，`ShadowI18n.set()`
存在却**没有调用者**，四档开关有三档只是换个名字。设置面把这三件事接到读者手上，形态是一个
锚在齿轮上方的对话框卡片，三条关闭路径（×、遮罩、Escape）缺一不可，关闭后焦点回到触发元素。

三条必须同时成立的保证：

1. **主题是两处写入**：`html[data-theme]` 选令牌，`html.style.colorScheme` 让原生控件（滚动条、
   radio、插入符）跟随同一套配色。只写前者的后果实测过：深色 OS 下白底页面上出现深色滚动条。
2. **语言是即时重渲染，不是刷新**：草稿与已展开的回合必须活下来。
3. **一个决定一个真源**：主题住在 `ShadowTheme`、栏宽住在 `ShadowLayout`、档位住在
   `ShadowDensity`；设置面板只反映与转发，绝不成为第二个真源。

场景: 设置面板可开可关且焦点回到齿轮 等 2 项见证
  标签: critical
  测试:
    过滤: test_webui_settings_panel_opens_closes_and_restores_focus
    过滤: test_webui_theme_resolves_and_applies_both_directions
    层级: 集成
  假设 设置面板可开可关且焦点回到齿轮：页面已加载；一次真实点击（按钮先获得焦点）；随后按 Escape；再打开后点击遮罩；四种主题偏好（`system` 且系统深色 / `system` 且系统浅色 / `dark` / 未知值）
  当 设置面板可开可关且焦点回到齿轮：点齿轮；按 Escape；点遮罩；调用主题解析器并依次选择深色与浅色
  那么 以下各条同时成立：
    - 三条关闭路径：×、遮罩、Escape 都能关闭；打开时焦点在面板内，关闭后回到齿轮
    - 主题三态解析：`system` 解析为系统色、`dark` 恒为深色、未知值回落到浅色（不空白）
    - 令牌与原生配色同步：`data-theme` 与 `color-scheme` 同时变成 `dark`/`light`，画布颜色真的改变，偏好写入 `localStorage`

场景: 语言即时切换且保住草稿 等 3 项见证
  标签: critical
  测试:
    过滤: test_webui_language_switch_rerenders_and_keeps_the_draft
    过滤: test_asset_scripts_have_no_inline_ui_strings
    过滤: test_webui_language_switch_keeps_the_column_labels_truthful
    层级: 集成
  假设 语言即时切换且保住草稿：输入框里有一段草稿；页面以 `?lang=en` 打开；侧栏已收起
  当 切到中文，再切回英文；收起侧栏后切换语言
  那么 以下各条同时成立：
    - 文案真的换了：档位按钮、附件按钮的 `aria-label` 都变成另一语言的表项
    - 草稿仍在：切换不刷新页面，输入框内容原样保留
    - 文档语言同步：`<html lang>` 跟随界面语言
    - 状态相关标签不被静态键覆盖：收起态侧栏的开关说「展开侧栏 / Show sidebar」，
      展开态右栏的开关说「收起右栏 / Hide details panel」——语言切换后仍然按当前状态取名
    - 全部脚本无内联 UI 文案：`theme.js` / `layout.js` / `settings.js` 也在扫描集内，不得含 CJK 字面量

### Rule: column-layout — 左右栏可收起展开（含窄屏）

三块固定宽度、没有开关，加上两个媒体查询直接 `display:none`，结果是：1024px 的笔记本上右栏
（改动/文件/输出）彻底消失且没有任何入口；390px 的手机上侧栏同样消失，导航全丢。

修法是把「读者的选择」置于「视口的默认」之上：收起不等于消失——侧栏收成 56px 图标栏，
新会话、设置、连接状态三个入口都还在；右栏收起为 0 但顶栏开关始终在；窄屏侧栏变抽屉。

场景: 侧栏收起为图标栏、右栏可收起展开且选择持久 等 3 项见证
  标签: critical
  测试:
    过滤: test_webui_columns_collapse_expand_and_persist
    过滤: test_webui_phone_drawer_keeps_the_topbar_switch_reachable
    过滤: test_webui_debug_entry_is_hidden_at_silent
    层级: 集成
  假设 侧栏收起为图标栏、右栏可收起展开且选择持久：页面已加载；一次 390×844 的手机视口
  当 点顶栏侧栏开关；点右栏开关两次；刷新页面；在手机视口打开抽屉后取指针下的元素
  那么 以下各条同时成立：
    - 侧栏收起是 56px 图标栏：宽度为 56，齿轮与新会话按钮仍可命中（`offsetParent` 非空）
    - 右栏可关可开：同一个开关关闭后再打开
    - 选择持久：刷新后侧栏仍是收起状态（读者的选择压过视口默认）
    - 手机抽屉不盖住自己的开关：抽屉从顶栏下沿开始（`top` = 顶栏高度），
      打开后顶栏开关仍是命中测试命中的元素，因此同一个开关能把抽屉关回去

### Rule: turn-disclosure — 回合可单独展开，折叠后仍有摘要

折叠此前是「内容消失」：折叠头只有 `回合 N · HH:MM:SS`，没有展开控件、没有摘要；没有
`turn_usage` 的回合连复制/重试都没有（动作行被 usage 门控）。四档中 `compact`/`standard`/
`detailed` 渲染完全相同——同一份会话在三种档位下的 `scrollHeight` 一模一样，只有 `verbose`
有差别。

修法：回合头本身是按钮（chevron + 摘要 + `aria-expanded`），展开集合按回合记录、独立于档位；
档位只决定「默认折谁」与「工具体/推理体默认开不开」；动作行恒在。

场景: 回合头单独开合且折叠态带摘要 等 4 项见证
  标签: critical
  测试:
    过滤: test_webui_turn_head_opens_and_closes_its_own_turn
    过滤: test_webui_disclosure_overrides_belong_to_one_session
    过滤: test_webui_turn_actions_do_not_depend_on_usage
    过滤: test_webui_density_tiers_are_measurably_different
    层级: 集成
  假设 回合头单独开合且折叠态带摘要：五条已完成的回合（其中偶数条带助手正文，每条带一个工具卡）；一轮读者点击后再换一段会话（回合 id 从 `turn-1` 重新开始）
  当 在标准档点击一条折叠回合的头，再点一次；点击档位留下的**展开中**回合头；把档位依次切到精简/标准/详细/全部；对一条没有 usage 的回合渲染尾巴；带着某回合的展开选择换到另一段会话
  那么 以下各条同时成立：
    - 单条开合：点头后该回合 `aria-expanded=true` 且回合体可见，再点一次收回；不改变档位
    - 展开中的回合也能折起：第一次点击按**屏幕上的状态**取反，档位留下的展开态不能被当成「已折叠」而空点一次（标准档最新回合同样一次点击即可折叠）
    - 折叠态有摘要：折叠时 `.turn-summary` 非空（助手首行或步骤数），展开时清空
    - 展开选择属于一段会话：换到另一段会话后同 id（`turn-1`…）的回合按新会话的档位默认渲染，同一段会话的翻页重建保留读者的选择
    - 动作与 usage 解耦：没有 usage 的回合仍有 2 个动作、0 个统计药丸
    - 四档可测区分：四档的（可见回合体数, 展开的工具体数, 摘要数）三元组两两不同——精简 0/0/5、标准 1/0/4、详细 3/>0/2、全部 5/>0/0

### Rule: completion-scroll — 补全选中项始终在可视区内

补全菜单是 12 行放在 264px 的滚动容器里；焦点按 combobox 模式留在 textarea，浏览器不会替
选中项滚动。实测按 11 次 ↓ 后选中行落在菜单底边之外 135px，`scrollTop` 仍是 0。

场景: 方向键选择时菜单跟随滚动
  标签: critical
  测试:
    过滤: test_webui_completion_keeps_the_selected_row_in_view
    层级: 集成
  假设 一个超过可视高度的补全候选列表（服务端目录足以填满 12 行）
  当 输入 `/` 后连续按 11 次 ↓
  那么 选中行的矩形完全落在菜单可视区内、`scrollTop>0`、恰有一行高亮，
    且 textarea 的 `aria-activedescendant` 指向该行（焦点不出输入框）

### Rule: debug-surface — 调试入口按配置出现，且三条关闭路径

调试面板此前是：无关闭按钮、Escape 不生效、任何配置下都出现；默认 `level=silent` 时它永远
只有一行「本会话不产生调试行」。一个只能展示「没有内容」的控件，在每一个不调试的会话里都是噪音。

场景: silent 下无入口、verbose 下可开可关 等 2 项见证
  标签: critical
  测试:
    过滤: test_webui_debug_entry_is_hidden_at_silent
    过滤: test_webui_debug_panel_closes_three_ways
    层级: 集成
  假设 silent 下无入口、verbose 下可开可关：一个 `debug_level=silent` 的 serve 与一个 `trace/verbose` 的 serve
  当 打开页面；在 verbose 实例上点入口，然后分别按 Escape、点遮罩、点头部 ×
  那么 以下各条同时成立：
    - 入口按配置出现：`silent` 时顶栏按钮与设置行都不在；`trace/verbose` 时按钮可见
    - 面板是对话框：打开时 `aria-modal=true`、焦点进入面板、遮罩出现
    - 三条关闭路径：×、遮罩、Escape 都能关闭，关闭后焦点回到入口

### Rule: project-lock-banner — 并发进程提醒横幅

同一项目里另一个可写 shadow 进程的存在必须让读者看见一次，而不是藏在日志里。`/meta` 的
`project_lock` 是结构化数据；横幅文案由 i18n 表翻译，浏览器不拼接服务端句子。横幅只出现在
有冲突的页面：无冲突时元素保持 `hidden`，不占布局。

场景: 有冲突时显示、无冲突时隐藏
  标签: critical
  测试:
    过滤: test_project_lock_banner_renders
  层级: 集成
  假设 一个 `/meta` 带两个冲突条目的 serve；一个无冲突的 serve
  当 分别打开首页
  那么 有冲突时页面上出现 `role="alert"` 的横幅，文案含 pid / surface / mode；无冲突时该元素
    `hidden`，且页面无控制台错误

