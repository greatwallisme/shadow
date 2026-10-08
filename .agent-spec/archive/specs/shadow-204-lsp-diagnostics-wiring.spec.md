spec: task
name: "LSP 诊断注入/Edit-Write 挂钩/全系统装配"
inherits: project
tags: [lsp, shadow-lsp, protocol, wiring, diagnostics, done]
depends: [shadow-203-lsp-manager-tool-config]
estimate: 2d
---

## 意图

shadow-lsp 第三层：诊断被动注入与全系统装配。文件编辑落盘后，LSP server 推回的
新诊断以限量去重的提醒块进入模型上下文（D2 定夺默认开；2026-09-17 修订：drain 点
加密为每次 provider 请求组装前，CC parity）——对齐 CC 的
`<new-diagnostics>` 通道（shell/3068.js 限量去重 + messages/4486.js 附件管线 +
Edit/Write 触发器）。注入事件携带 TUI 摘要/预览面（v18 additive 字段）。
事件词汇入 injected 注入族（EventKind 新变体 + 审计面 +
wire 版本 bump），装配走合约 186 两分模式（后台预备 + 事件循环臂落地）。

## 已定决策

- 事件词汇：`shadow-protocol` 新增 `EventKind::LspDiagnosticsInjected { server, content }`；
  必须同时进入 `injected_reminder_text()` match（event.rs:796-804，新增注入类不进
  此 match 会静默丢体）与 `is_audit_event()`（event.rs:874-932，harness 生成内容
  必须可审计）
- wire：`CURRENT_SESSION_VERSION` v16 → v17（事件变体）→ v18（2026-09-17 修订：
  `LspDiagnosticsInjected` 增 `summary`/`preview` additive 字段，serde default，
  旧事件缺省读空——TUI 对 v17 形事件回退折叠单行）+ shadow-contract 版本化迁移
  钉补步（合约 034 纪律）；旧 v16/v17 会话 JSONL resume 不破
- 注入时机 [2026-09-17 修订定夺]：每次 provider 请求组装前 drain 一次（CC parity：
  回合起点一次覆盖原回合边界臂，回合内每次工具轮之间再一次）——上一工具轮的编辑
  诊断在下一请求即时可达模型，不再等待下一用户回合。修正 D2 原始归因错误：工具轮
  间附加本就是纯尾部追加，既有消息逐字节不变，不破缓存前缀（缓存第一法则约束的是
  「禁止插入既有消息中段」与「注入体确定性可重放」，两者均满足：注入体持久化为
  LspDiagnosticsInjected 事件，resume/重放逐字节还原）。与 174/160 同族的是
  tail-reminder 通道与 system-reminder 包裹，非注入时机；174/160 维持回合边界不动
- 注入成文：`<new-diagnostics>The following new diagnostic issues were detected:` +
  每条 `{path}:{L}:{C}: [{Severity}] {message} [{code}] ({source})` 格式。severity
  用文案词而非 CC process/3066.js:409-425 的 glyph 符号（对模型语义密度更高，且回避
  emoji 硬约束）；`{path}:` 前缀为 shadow 扩展（多文件批次下区分诊断来源）。
  [2026-09-16 评审修复轮 F1 定夺：修订留痕现格式，零改码] 整块按「行预算」截断：
  行粒度停止（不切半行），被预算截断的条目不记入已投递集合（server 原样重推可复活，
  与限量丢弃同语义），尾部加 `...[truncated]` 标注
  [2026-09-16 评审修复轮 C16/C17 定夺：修订留痕溢出标注] 本轮因每文件/每轮上限丢弃
  条目时，块尾追加 `...[N dropped by the caps]` 标注（与 truncated 标注同族）——溢出
  计数必须精确（round-cap 触发时计入全部未注入条目，而非仅当前条）且必须到达消费者，
  注入块是诊断面唯一有读者的位置
  [2026-09-17 复审修复轮定夺：修订留痕消息钳制与零交付不变量] 单条 message 显示层
  钳制 500 字符（尾部 `...[N chars total]` 标注原始长度；去重指纹基于原始结构不受
  钳制影响）——一条超长 message 不得吃掉整块行预算；零交付不变量：回合有 pending
  时注入块必产出（极端不可整行容纳时交付仅含首尾包装与截断标注的最小块），被跳过
  条目不记已投递集合（server 原样重推可复活）；溢出精确计数扩展到 round-cap 触发
  后未访问文件的每文件超限丢弃
  [2026-09-26 评审修复轮定夺：条目行受信清洗缝（033 2026-09-26 修订同源）]
  条目行 `{path}:{L}:{C}: ...` 在 shadow-lsp 渲染缝整行过受信内容清洗单源
  `sanitize_trusted_content`（server 消息可引用任意源文件内容——不可见字符剥离 +
  尖括号中和，防伪造 `</system-reminder>` 提前闭合；清洗在行级、预算计数取清洗后
  长度）；`<new-diagnostics>` 包络为通道自有受信框架，不清洗不包裹——清洗切面在
  渲染缝而非注入缝，包络完整性由 033 同名场景钉住
  [2026-09-17 修订定夺：TUI 摘要/预览面] 注入事件增 `summary`（发出条目的 severity
  计数文案 + caps 丢弃数，单行）与 `preview`（前 6 条注入行原文）两字段——TUI
  notice 从折叠单行升级为「headline + 预览明细」；字段由 shadow-lsp 块整形单源
  产出（DrainedRound——[2026-09-17 评审修复轮定夺：修订留痕] 双份结构退役，
  整形器直接产出 shadow-core `LspDiagnosticsInjection` 单类型，无中间映射），
  core 透传进事件，TUI 只渲染不解析
  [2026-09-17 评审修复轮定夺：修订留痕摘要/预览两则] ①severity 缺省（wire 无
  severity 字段，LSP 合法且部分 server 常态省略）条目按通用标签 `diagnostic(s)`
  兜底计数——有交付则 summary 恒非空，TUI 以空 summary 判 v17 旧事件不歧义；
  ②preview 改述为前 6 条注入行的单行化形态（内嵌换行折叠为空格，防裸控制字符
  进 TUI 单行 ratatui Line），非逐字——注入块体仍 message 原文；计数文案的
  单复数词形走 shadow-protocol `count_phrase` 单源（`1 error`/`N errors`）
- 限量：每文件最多 10 条、每轮总量最多 30 条（对齐 CC shell/3068.js:172-174 常量）；
  跨 server 合并、按 severity（Error > Warning > Info > Hint）排序后限量
- 去重：对照已投递集合做 JSON 归一化去重（已投递记录按 URI 维护 LRU 上限 500）；
  Edit/Write 落盘时先清除该文件已投递记录与 pending 项，使修复后的新诊断可再次
  注入（CC 去重陷阱的关键解法，3118.js:351-361 同款）
- Edit/Write 挂钩：文件编辑工具落盘后依次 清除已投递记录 → didChange（全量文本）→
  didSave；经 ToolContext 携带的 LspManager 句柄（Option，未装配时零开销跳过）
- 闸门：仅主循环注入；per-server `diagnostics = false` 不注册诊断回调
  （subagent 回合不注入，对齐 CC 4486.js:104；默认 true，D2 定夺）
- 可观测：诊断丢弃计数（陈旧版本推送丢弃）入 server 状态面（反面清单 4：CC 仅裸
  WARNING 无计数，shadow 须有可查询计数）
  [2026-09-16 评审修复轮 C15 定夺：修订留痕现语义] 原「诊断回调连续失败计数」依赖的
  host listener 生产无安装者（计数结构性恒 0，死面）；实现删除该 listener 面与
  record_diagnostics_failure，改以 client 陈旧版本丢弃计数为真实丢弃源（每 server
  可查询、可区分），溢出丢弃面由注入块溢出标注承担（见注入成文修订）
- 退出回收：会话退出/终端挂断（145 生命周期路径）时管理器对全部存活 server 执行
  shutdown→exit→kill 顺序回收，进程足迹归零（资源纪律：不留孤儿 LSP 进程）
- /clear 重置：会话清空（contract 178 路径）时诊断 pending、已投递集与文档打开状态
  全清（对齐 CC resetAllState，3859.js:67）；重置后编辑产生的新诊断可正常注入
- 装配（合约 186 两分模式）：启动时解析 [lsp] 建路由表（不 spawn）；lsp 工具以
  reserved 占位注册、首个文件访问触发 spawn 后落地（对齐 McpTool::reserved/
  connect_reserved 先例）；装配失败降级不中止；LSP server 进程不经沙箱
  （本地用户自配信任模型，与 MCP stdio 同判）
- 子代理工具面不含 lsp 工具（D6 定夺）
- 诊断内容信任判定：诊断文本为本地自配 server 产物，不经 033 数据边界隔离改写
  原样成文注入（与 MCP untrusted 工具输出相反判定，依据：server 由用户 shadow.toml
  显式声明，等同本地工具输出信任级）

- 空 push 全集语义（2026-10-05 批3c修订，第三方复审 NL-8，用户定夺=空 push 清 delivered）：
  空 `publishDiagnostics` 视为该 URI 全集 retract——pending 清空之外该 URI delivered 指纹
  同步清空，服务端 retract 后重推同诊断=真复发照常注入（原 delivered 残留使重推被吞）

## 边界

### Allowed Changes
- crates/shadow-protocol/src/**
- crates/shadow-contract/src/**
- crates/shadow-core/src/**（文件编辑工具尾部挂钩 + 装配接线 + 请求组装点 drain）
- crates/shadow-cli/src/**
- crates/shadow-lsp/**
- crates/shadow-audit/src/**（若审计投影需适配新事件）
- crates/shadow-tui/src/**（notice 明细预览渲染，2026-09-17 修订）
- crates/shadow-rollout/src/**（导出边 summary/preview redaction + v18 迁移测试）
- specs/shadow-204-lsp-diagnostics-wiring.spec.md

### 禁止做
- 不改既有注入族（172/174/160/184）的语义与 wire 形状（仅新增变体）
- 不改系统提示组装（诊断不入 system prompt）
- 诊断块不得插入既有消息中段（只能尾部增量附加；每次请求组装前 drain 一次，
  2026-09-17 修订）
- 不改 203 之前的 shadow-lsp 传输/协议语义
- 不把诊断内容写入会话 rollout 的 user prompt 记录（注入事件走自身 EventKind）

## 排除范围

- TUI 重呈现面（状态栏诊断计数 / 浮窗 / 错误跳转导航另行合约；notice 明细预览已由
  2026-09-17 修订纳入本合约）
- 诊断自动修复（codeAction/apply）能力
- 非 stdio 传输、远程会话 LSP
- workspace/diagnostic 拉取式协议（仅 push 式 publishDiagnostics）

## 完成条件
<!-- lint-ack: bdd-rule-grouping — 30 场景继承原规格扁平结构，注入族场景按时间线阅读即分组，不强拆 Rule -->

场景: 编辑落盘后新诊断在下一请求组装注入
  测试:
    过滤: test_lsp_diagnostics_injected_after_edit
    层级: 集成
  假设 已配置桩 server 且 diagnostics 为 true，编辑前的诊断已随 publishDiagnostics
    到达 pending 区
  当 文件编辑工具落盘触发挂钩（清除已投递记录 → didChange 全量文本 → didSave）
    且 server 推回新诊断
  那么 注入时机为下一次 provider 请求组装前：出现 LspDiagnosticsInjected
    事件且内容含行列与 severity 文案，注入位置为尾部附加

场景: 工具轮间新诊断在下一请求即时注入
  测试:
    过滤: test_lsp_diagnostics_injected_midturn_before_next_request
    层级: 单元
  假设 回合内第一工具轮执行期间 server 推回新诊断（编辑挂钩已同步）
  当 第一工具轮结束、第二次 provider 请求组装
  那么 诊断块随第二次请求注入（无需等待回合结束），注入位置为工具结果消息之后的
    尾部附加

场景: 新注入变体进单一访问器
  测试:
    过滤: test_lsp_diagnostics_injected_in_reminder_accessor
    层级: 单元
  假设 构造 LspDiagnosticsInjected 事件
  当 调用 injected_reminder_text
  那么 返回 Some 且内容为注入体（注入族重建守卫含新变体）

场景: 新注入变体进审计投影
  测试:
    过滤: test_lsp_diagnostics_injected_is_audit_event
    层级: 单元
  假设 构造 LspDiagnosticsInjected 事件
  当 调用 is_audit_event
  那么 返回 true（审计投影含该事件），且导出边按 172/174 同款对注入体 redaction

场景: wire v17 迁移后旧会话可 resume
  测试:
    过滤: test_lsp_wire_v17_resume_of_v16_session
    层级: 单元
  假设 一份 v16 会话 JSONL（含旧注入族事件）
  当 以新二进制 resume
  那么 会话重建成功且旧事件语义不变

场景: 注入事件携带摘要与预览（v18 additive）
  测试:
    过滤: test_lsp_diagnostics_injected_event_carries_summary_preview
    层级: 单元
  假设 一次 drain 产出含 Error/Warning 计数与 caps 丢弃的注入块
  当 LspDiagnosticsInjected 事件构造并序列化
  那么 summary 含 severity 计数与丢弃数文案且 preview 为前 6 条注入行，既有
    server/content 字段语义不变

场景: v17 旧事件反序列化回退
  测试:
    过滤: test_lsp_wire_v18_deserializes_v17_diagnostics_event
    层级: 单元
  假设 一条不含 summary/preview 字段的 v17 形 lsp_diagnostics_injected 事件行
  当 以 v18 读取器反序列化
  那么 两字段为空缺省且 server/content 语义不变（TUI 回退折叠单行）

场景: wire v18 迁移后旧会话可 resume
  测试:
    过滤: test_lsp_wire_v18_resume_of_v17_session
    层级: 单元
  假设 一份 v17 会话 JSONL（含 lsp_diagnostics_injected 事件）
  当 以新二进制 resume
  那么 会话重建成功且旧事件语义不变

场景: 每文件诊断限量十条
  测试:
    过滤: test_lsp_diagnostics_capped_per_file
    层级: 单元
  假设 单文件单轮到达 14 条诊断
  当 注入整形
  那么 注入内容仅含 severity 排序后的前 10 条

场景: 每轮诊断总量限量三十条
  测试:
    过滤: test_lsp_diagnostics_capped_per_round
    层级: 单元
  假设 两个 server 合计到达 40 条诊断
  当 注入整形
  那么 注入内容仅含 30 条且 Error 类优先保留

场景: 超四千字符截断
  测试:
    过滤: test_lsp_diagnostics_block_truncated_at_4000
    层级: 单元
  假设 诊断块文本超 4000 字符
  当 注入整形
  那么 块在 4000 字符内且带截断标注

场景: 条目行注入前受信清洗且包络完整（2026-09-26 修订）
  测试:
    过滤: test_lsp_diagnostics_entry_lines_sanitized_before_injection
    层级: 单元
  假设 单条诊断 message 含不可见字符、伪造 `</system-reminder>` 与尖括号标签
  当 drain 块条目行渲染
  那么 条目行不可见字符被剥离、伪造闭合与尖括号被中和且不打数据边界，
    `<new-diagnostics>` 包络完整保留（清洗切面在渲染缝，preview 同行同清洗）

场景: 单条超长消息钳制不吞整轮
  测试:
    过滤: test_lsp_diagnostics_oversized_message_does_not_swallow_the_round
    层级: 单元
  假设 一条 5000 字符 message 的诊断与另一文件两条正常诊断同时 pending
  当 注入整形
  那么 正常诊断行照常注入且超长行以钳制形式落地并带 `...[5000 chars total]` 长度标注

场景: 零交付时仍交付最小注入块
  测试:
    过滤: test_lsp_diagnostics_zero_delivery_still_delivers_the_wrapper
    层级: 单元
  假设 单条诊断的路径行超整块行预算无法容纳
  当 注入整形
  那么 产出仅含首尾包装与 `...[truncated]` 标注的最小块（有 pending 必有输出）且
    被跳过条目不记入已投递集合

场景: 已投递诊断去重不重复注入
  测试:
    过滤: test_lsp_diagnostics_deduplicated_across_rounds
    层级: 单元
  假设 同一批诊断已随上一轮注入
  当 server 原样重推同一批诊断
  那么 下一次请求组装无 LspDiagnosticsInjected 事件

场景: 编辑清已投递记录使修复后诊断可再注入
  测试:
    过滤: test_lsp_edit_clears_delivered_for_reinjection
    层级: 单元
  假设 文件 A 的诊断已注入过（去重集已收录）
  当 文件 A 再次编辑落盘且 server 推回内容不同的新诊断
  那么 新诊断正常注入（未被去重集吞掉）

场景: per-server 关闭不注入
  测试:
    过滤: test_lsp_diagnostics_disabled_per_server
    层级: 集成
  假设 server 配置 `diagnostics = false` 且该 server 推回诊断
  当 请求组装到达
  那么 无该 server 的 LspDiagnosticsInjected 事件（lsp 工具仍可用）

场景: 子代理回合不注入诊断
  测试:
    过滤: test_lsp_diagnostics_absent_in_subagent_turns
    层级: 单元
  假设 子代理回合内发生编辑并产生新诊断
  当 子代理回合的请求组装到达
  那么 无 LspDiagnosticsInjected 事件（主循环闸门生效，主循环回合照常注入）

场景: 注入不改动既有消息序列
  测试:
    过滤: test_lsp_diagnostics_injection_preserves_prefix
    层级: 单元
  假设 一段固定历史消息序列
  当 任意请求组装点注入诊断（回合起点或工具轮间）
  那么 既有消息数组逐条不变且注入体仅附加于增量位置（缓存前缀守卫）

场景: 导出边摘要与预览同样 redaction
  测试:
    过滤: test_lsp_diagnostics_export_redacts_summary_and_preview
    层级: 单元
  假设 注入事件 summary/preview 含凭证形态行
  当 导出边投影
  那么 summary 与 preview 逐条过 049 文本 redaction（与 content 同款）

场景: TUI notice 展示摘要与预览
  测试:
    过滤: test_lsp_diagnostics_notice_shows_details
    层级: 单元
  假设 渲染器收到带 summary/preview 的 LspDiagnosticsInjected 事件
  当 投影时间线
  那么 notice headline 含 server 与 summary 且预览行以明细形式可见

场景: TUI 对旧事件回退折叠单行
  测试:
    过滤: test_lsp_diagnostics_notice_folds_for_legacy_event
    层级: 单元
  假设 渲染器收到无 summary/preview 的 v17 形事件
  当 投影时间线
  那么 notice 为折叠单行（无明细区）

场景: 摘要与预览由 drain 同源剪裁
  测试:
    过滤: test_lsp_diagnostics_round_summary_and_preview
    层级: 单元
  假设 一轮含 Error/Warning/Hint 多 severity 条目的诊断推送
  当 drain 产出注入轮
  那么 summary 含按固定序的 severity 计数文案且 preview 每条均为注入块内对应行
    （块与预览无漂移）

场景: 预览限量六条
  测试:
    过滤: test_lsp_diagnostics_preview_capped_at_six
    层级: 单元
  假设 单文件单轮到达 9 条诊断
  当 drain 产出注入轮
  那么 preview 恰为前 6 条注入行（注入块仍保留全部已投递条目）

场景: 摘要携带 caps 丢弃尾注
  测试:
    过滤: test_lsp_diagnostics_summary_carries_caps_tail
    层级: 单元
  假设 单文件单轮到达 14 条诊断触发每文件限量
  当 drain 产出注入轮
  那么 summary 含发出条目计数与「N dropped by the caps」尾注（无需读块即可见丢弃）

场景: 摘要携带截断尾注
  测试:
    过滤: test_lsp_diagnostics_summary_carries_truncation_tail
    层级: 单元
  假设 一条超出整块字符预算的诊断使本轮零交付
  当 drain 产出最小注入块
  那么 summary 为「block truncated」且 preview 为空（零交付不退化为空摘要）

场景: severity 缺省条目计入兜底计数
  测试:
    过滤: test_lsp_diagnostics_summary_counts_severityless
    层级: 单元
  假设 server 推送 3 条无 severity 字段诊断（LSP 合法缺省）
  当 drain 产出注入轮
  那么 summary 含「N diagnostics」兜底计数而非空串（v18 事件不被误判为 v17
    旧事件）；混合轮次 severity 缺省条目与带标签条目并列计数

场景: 预览行单行化
  测试:
    过滤: test_lsp_diagnostics_preview_flattens_newlines
    层级: 单元
  假设 server 推送一条 message 含内嵌换行的诊断
  当 drain 产出注入轮
  那么 preview 行不含裸换行（内嵌换行折叠为空格），注入块体内 message 原文不变

场景: TUI 明细行测量与渲染逐格同源
  测试:
    过滤: test_lsp_diagnostics_notice_details_measured_with_indent
    层级: 单元
  假设 渲染器收到 preview 含恰为终端宽度显示格明细行的 LspDiagnosticsInjected 事件
  当 投影时间线并测量块高
  那么 测量行数与实绘行数一致（明细行 2 格缩进计入测量，滚动下界不藏尾部行）

场景: 诊断丢弃计数可查询
  测试:
    过滤: test_lsp_diagnostics_stale_drops_counted
    层级: 集成
  假设 某 server 收到一条陈旧版本诊断推送（另一 server 无丢弃）
  当 查询 server 状态面（可观测语义源为陈旧版本丢弃计数）
  那么 丢弃计数为 1 且可区分于其他 server

场景: 上限丢弃精确计数并标注进注入块
  测试:
    过滤: test_lsp_diagnostics_round_cap_counts_every_drop
    层级: 单元
  假设 四个文件各 14 条诊断（每文件限量 10、每轮限量 30）
  当 注入整形触发每轮上限
  那么 溢出计数为全部被丢弃条目数（每文件超限 16 + 每轮截断 10 = 26）且注入块尾
    带 `...[26 dropped by the caps]` 溢出标注

场景: 上限丢弃计数覆盖触发后未访问文件
  测试:
    过滤: test_lsp_diagnostics_round_cap_counts_drops_in_unvisited_files
    层级: 单元
  假设 六个文件各 14 条诊断（每文件限量 10、每轮限量 30）
  当 注入整形触发每轮上限
  那么 溢出计数含全部六个文件的每文件超限丢弃（24 + 每轮截断 30 = 54）且注入块尾
    带 `...[54 dropped by the caps]` 溢出标注

场景: 装配失败降级会话继续
  测试:
    过滤: test_lsp_wiring_failure_degrades_session_build
    层级: 单元
  假设 [lsp] 配置的 server 命令不存在
  当 会话装配
  那么 lsp 工具调用返回 is_error 且会话与其他工具照常构建（不中止）

场景: 会话退出回收全部 server 进程
  测试:
    过滤: test_lsp_session_exit_reaps_all_servers
    层级: 集成
  假设 两个 server 处于存活状态
  当 会话退出（终端挂断路径）
  那么 两 server 均按 shutdown→exit→kill 顺序回收且无残留子进程
  <!-- lint-ack: verification-metadata-suggestion — 替身：两个真实桩 server 进程（假设步已声明存活）；回收以进程表无残留断言 -->

场景: 会话清空重置诊断状态
  测试:
    过滤: test_lsp_clear_resets_diagnostics_state
    层级: 集成
  假设 文件 A 的诊断已投递（去重集收录）
  当 /clear 清空会话
  那么 诊断 pending 与已投递集全清，此后文件 A 编辑产生的新诊断可再次注入

场景: 非路由文件编辑零开销跳过挂钩
  测试:
    过滤: test_lsp_edit_unrouted_file_skips_hook
    层级: 集成
  假设 会话已配置仅 rs 扩展名路由
  当 编辑扩展名 md 的文件落盘
  那么 不发 didChange/didSave 且诊断状态不变

场景: 诊断内容不经 033 改写
  测试:
    过滤: test_lsp_diagnostics_bypass_data_boundary
    层级: 集成
  假设 server 推回的诊断 message 含 prompt 注入模式串
  当 诊断注入整形
  那么 内容原样成文进入注入块（不经 033 数据边界隔离改写，信任模型判定钉）

场景: 子代理工具面不含 lsp 工具
  测试:
    过滤: test_lsp_tool_absent_in_subagent_registry
    层级: 单元
  假设 已配置 LSP 的会话派生子代理
  当 构建子代理工具面
  那么 其中不含 lsp 工具

场景: retract 后重推照常注入
  测试:
    过滤: test_diagnostics_empty_push_clears_delivered
    层级: 单元
  假设 某 URI 诊断已投递后服务端推空 publishDiagnostics
  当 服务端随后重推同一诊断
  那么 该诊断作为新发生照常注入（不被 delivered 残留吞掉）
