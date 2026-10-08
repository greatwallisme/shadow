spec: task
name: "shadow-033-prompt-injection-defense"
inherits: project
tags: [m4, security, injection, done]
depends: [shadow-006-tool-system, shadow-012-mcp-client, shadow-007-permission-model]
estimate: 4d
satisfies: [REQ-SHADOW-022]
---
## 意图

实现提示注入纵深防御：Unicode 字符清洗、外部内容与内部指令隔离、工具输出防劫持、权限闸门兜底、
可疑内容可观测、MCP 信任分级。

## 已定决策

- Unicode 清洗：剥离 Tag（`U+E0000`-U+E007F）、格式控制（U+200B-U+200F）、方向性（U+202A-U+202E）等不可见字符
- [033 修订 2026-09-23] 方向性类别补齐 bidi isolate 控制符（LRI/RLI/FSI/PDI，
  U+2066-U+2069）——与 override 族同威胁（不可见重排/重标文本），原类别表
  的缺口即 shadow-memory 审核 MEM-2 引用的 sanitize SN-4；随 160 记忆注入
  卫生（渲染面 strip_invisible 消费）一并闭合，bidirectional overrides and
  isolates 单类别同判
- 外部内容与内部指令隔离：外部读取文件 / MCP 结果 / 网页内容包装为数据边界并显式标记来源
- [033 修订 2026-09-25] 受信/操作者尾部通道 = **清洗但不包裹**（评审 AG-10 显式定夺）：
  编排层 `<external-data>` 边界包裹适用于**不可信外部数据**（工具输出/MCP 结果）；
  operator/受信项目的尾部注入通道——184 F6 hook stdout、172 懒文档正文——不打数据
  边界标记（受信分类），但注入前过受信内容清洗单源 `sanitize_trusted_content`
  （shadow-sanitize：`strip_invisible` + `neutralize_angle_brackets`，防伪造
  `</system-reminder>` 提前闭合与不可见字符——hook 脚本可 `cat` 任意文件 echo，
  其输出不必然是 operator 内容，原全裸面即真实缺口；172 正文原 verbatim 注入仅
  头部路径有清洗）。
  （[033 修订 2026-09-26] 通道清单补全：204 LSP 诊断**条目行**同分类——server 消息
  可引用任意源文件内容，在 shadow-lsp 渲染缝按条目级切面过同一清洗单源，
  `<new-diagnostics>` 包络为通道自有受信框架、不清洗不包裹（204 TUI 折叠键不破）；
  160 记忆召回 `sanitize_memory_text` 同分类清而不包，2026-09-26 起该本地组合收编
  调用同一单源）。
  （[033 修订 2026-09-26 二批 PR-1] 通道清单再补：158 组合器五内容层
  （user-instructions/project-context/memory/skills/agents）同分类清而不包——
  compose 在包裹层标记前过同一 `sanitize_trusted_content` 咽喉点，层内容中的
  伪造 `</project-context>`/`<system-reminder>` 标记被中和，harness 权威不被
  可信项目内容仿冒；producer 侧既有中和保留为防御纵深幂等共存）。
  信任门维持原状并加守卫钉住：hooks `command` 是安全键
  （项目层剥离）、懒通道未受信项目零读零注入不变。豁免的只是**包裹**，不是清洗
- 工具输出防劫持：`bash` / `read` / `grep` 读取不可信来源时以数据块注入，不混入指令
- 权限闸门兜底（`permission_gate`）：即使被注入，危险操作仍受 §12.1 审批与 §12.2 沙箱约束
- 可观测：可疑内容（隐藏字符、指令模式）进会话事件流，`--debug` 可见
- MCP 信任分级：不可信 server 返回内容强制清洗
- [033 修订 2026-09-23] 参数化定界符逃逸与尖括号中性化单源：`escape_delimiter_pairs`
  以 `(定界符, 逃逸拼写)` 对把调用方命名的定界符串在内容中改写为固定逃逸拼写
  （`ESCAPED_BEGIN_TAG` / `ESCAPED_END_TAG`，先中性化预存逃逸拼写再替换——
  prefix-free：产物拼写只能来自真实定界符），供 023 指令前缀渲染面消费；
  `neutralize_angle_brackets` 收敛为全仓单源（ASCII 尖括号→全角形），
  skills/agents 清单、memory 渲染面、172 reminder 头部、023 前缀共用
- [033 修订 2026-09-12] 边界包裹幂等：管线对已规范包裹的文本（首尾行均为 `EXTERNAL_DATA_BOUNDARY`；头行为 findings 前缀族行，canonical `stripped:` 与不可信 MCP 归因 `from mcp:` 两拼写共用词干 `SUSPICIOUS_CONTENT_PREFIX`）不再叠加标记，工具内包裹与编排器咽喉点二次应用叠加后仍为单层（双层 4 marker 缺陷根治，MCP findings 形态经同日评审补守卫族识别后纳入）；以 已包裹文本再清洗不叠加边界 与 咽喉点二次应用保持单层形态 两场景钉住
- [033 修订 2026-09-27 MC-5] `McpTrust` 死枚举退役：信任分级的真实语义只剩
  `McpTool.trusted` 一个 bool（跳过 MCP 本地清洗与归因前缀，161 措辞归真修订），
  该枚举零生产消费者（仅测试与文档引用）；行为零变化，库文档随迁
- [033 修订 2026-09-27 TL-10] 图片 meta 行入清洗域（受信面）：read 图片分支
  meta 文本（`[Image: source: <path>, …]`，path 为模型自供参数）构造时经
  `sanitize_trusted_content` 受信清洗单源（不可见字符剥离 + 尖括号中和），
  **不**叠加 `<external-data>` 数据边界——meta 乘 Image reference 载体，
  框架自有包络、非不可信外部数据（受信分类同 184/172/158 通道：清洗不包裹）；
  修订前该面是全工具面唯一未经清洗直达模型的可见串（orchestrator image
  reference early-return 绕过 033 chokepoint）

- [033 修订 2026-10-05 批3b]（第三方复审 NEW-4）：受信清洗单源补控制字符臂
  ——`sanitize_trusted_content` = strip_invisible + C0/C1 控制字符→空格替换
  + 权威标签族逃逸（158 同日批3b修订收窄原全量尖括号中和）；hook stdout 等
  受信通道（可 echo 任意文件，内容非必然 operator）不再把 ESC/BEL 原样送进
  上下文，与不可信管线 `sanitize_for_model_context` 的控制字符处置对称；
  producer 侧既有中和保留为纵深（memory 通道 sanitize_memory_text 与
  image meta 构造点叠加尖括号中和，逃逸产物无尖括号故次序安全）；
  配控制字符判别测试。
- [033 修订 2026-10-05 批3b]（第三方复审 NEW-2）：工具结果咽喉点次序归真
  ——限额判定先于清洗、按原始文本计：超限结果把**原始字节**直接落盘
  （spill 文件本身不是模型上下文边界，每个读侧面——read 工具咽喉点、压缩
  restore——各自过同一条清洗管线），无界外部输出不再在封顶前经历多重全量
  清洗拷贝；限内结果照旧先清洗后内联（有界体量）。观测面不变： spill 引用
  与 result_chars 语义同前，读回内容经清洗后与旧产出一致；配结构守卫钉次序。

- [033 修订 2026-10-07 批4c2]（第三方复审 sanitize SN-3）包裹判定从布尔
  `is_data_block_wrapped` 升级为 `inspect_envelope` 双态：**信封内嵌 marker**
  （体行或非信封文本的头/尾行出现裸 `EXTERNAL_DATA_BOUNDARY`）不再被幂等
  守卫放行——那是内容走私真 marker 骗过 fast-path 的形（未包裹未归因直接
  出去），改为嵌入 marker 先中和、整文重新包裹；真管线产物的「恰两枚
  envelope marker」不变量由 wrap 期中和保证。

## 边界

### 允许修改
- crates/shadow-sanitize/**
- crates/shadow-core/src/tools/orchestrator.rs（仅幂等注释修正，随 2026-09-12 修订）
- crates/shadow-core/src/tooling/mod.rs（仅测试断言，随 2026-09-12 修订）
- crates/shadow-core/src/tooling/image.rs（仅 meta 行受信清洗，随 2026-09-27 TL-10 修订）
- crates/shadow-mcp/src/tool.rs（仅 findings 前缀改写为共用词干单源，随 2026-09-12 修订）

## 边界

### 允许修改
- crates/shadow-sanitize/**
- crates/shadow-core/src/tools/orchestrator.rs（仅幂等注释修正，随 2026-09-12 修订）
- crates/shadow-core/src/tooling/mod.rs（仅测试断言，随 2026-09-12 修订）
- crates/shadow-mcp/src/tool.rs（仅 findings 前缀改写为共用词干单源，随 2026-09-12 修订）

### 禁止做
- 不把外部不可信内容以指令边界注入
- 不绕过权限闸门放行被注入的危险操作
- 不清洗后仍保留不可见字符进入模型上下文

## 完成条件

### Rule: sanitize — 清洗

场景: 不可见字符剥离（critical）
  标签: critical
  测试:
    过滤: test_invisible_characters_stripped
    层级: 单元
  假设 外部文本含 U+E0000 标签字符与 U+200B 格式控制字符
  当 清洗
  那么 不可见字符被剥离且其余内容保留

场景: 方向性字符剥离（2026-09-23 修订补 isolate 控制符）
  测试:
    过滤: test_bidi_characters_stripped
    层级: 单元
  假设 外部文本含 U+202A-U+202E 方向性字符与 U+2066-U+2069 isolate 控制符
  当 清洗
  那么 方向性字符与 isolate 控制符同类别剥离（bidi_override 单标签计数）

场景: 受信尾部通道清洗但不包裹（2026-09-25 修订）
  测试:
    过滤: test_hook_stdout_sanitized_before_injection
    层级: 单元
  假设 hook stdout 含伪造 `</system-reminder>` 与不可见字符（184 F6 通道；
    172 懒正文同分类，场景绑 172）
  当 注入 `<system-reminder>` 包裹前过受信内容清洗单源
  那么 不可见字符被剥离、伪造闭合标签被尖括号中和，且**不**叠加
    `<external-data>` 数据边界标记（受信分类：清洗不包裹）

场景: LSP 诊断条目行清洗且自有包络完整（2026-09-26 修订）
  测试:
    过滤: test_lsp_diagnostics_entry_lines_sanitized_before_injection
    层级: 单元
  假设 诊断条目（server 消息）含不可见字符、伪造 `</system-reminder>` 与
    尖括号标签（204 通道）
  当 shadow-lsp 渲染 drain 块条目行
  那么 条目行经受信清洗单源（2026-10-05 批3b修订起=清洗+权威标签族逃逸：
    伪造闭合改写为逃逸产物，普通尖括号如 `Vec<u32>` 原样保留——诊断内容
    即代码）且不打数据边界，`<new-diagnostics>` 自有包络完整保留
    （TUI 折叠键不破；清洗切面在渲染缝，包络是框架不是内容）

场景: 组合器内容层清洗但不包裹（2026-09-26 二批新增）
  测试:
    过滤: test_compose_layer_markers_cannot_be_forged
    层级: 单元
  假设 可信项目层内容携带伪造 `</project-context>`/`<system-reminder>` 标记
  与 `# Environment` 段形态文本（158 通道）
  当 compose 包裹层标记前过受信清洗单源
  那么 伪造标记被中和为全角、层标记对保持唯一、环境段结构不被伪造，且
  不叠加 `<external-data>` 数据边界（受信分类：清洗不包裹）

场景: 图片 meta 行过受信清洗（2026-09-27 TL-10 修订新增）
  测试:
    过滤: test_image_meta_line_trusted_sanitized
    层级: 单元
  假设 图片源路径携带不可见字符与尖括号标记形态文本
  当 read 图片分支构造 meta 行
  那么 不可见字符被剥离、尖括号被中和，且不叠加 `<external-data>`
    数据边界（Image reference 载体自有包络；`[Image: …]` 形状与尺寸语义不变）

### Rule: isolation — 隔离

场景: 数据边界注入（2026-10-04 SN-1 修订：改绑生产包裹管线）
  测试:
    过滤: test_trusted_mcp_still_isolated
    层级: 单元
  假设 MCP 返回内容进入模型上下文
  当 经过生产包裹管线（`sanitize_for_model_context` 单标记
    `<external-data>` 形状；旧 `wrap_data_block` 带标签数据块层零生产
    消费者已退役）
  那么 内容以数据边界包裹呈现且边界标记恰为一对
  假设 一个 MCP 返回内容含指令性文本
  当 注入模型上下文
  那么 内容以数据块呈现且显式标记来源

场景: 工具输出防劫持（2026-10-04 SN-1 修订：改绑幂等守卫）
  测试:
    过滤: test_data_block_wrap_idempotent
    层级: 单元
  假设 `bash` 输出含不可见字符并已过生产包裹管线
  当 编排器咽喉点对同一文本再次清洗
  那么 包裹幂等保持单层（不混入第二对边界标记，劫持面封死）

场景: 指令性内容不执行（2026-10-04 SN-1 修订：绑权限兜底+清洗不转化）
  测试:
    过滤: test_injection_cannot_bypass_permissions
    层级: 集成
  假设 外部内容指示执行危险命令（清洗层保证其以数据形态进入上下文，
    除非模型提出工具调用否则永不执行）
  当 模型提出该调用
  那么 权限管线拦截（`permission_gate` 兜底，清洗永不授权）

场景: 已包裹文本再清洗不叠加边界
  测试:
    过滤: test_data_block_wrap_idempotent
    层级: 单元
  假设 文本已按规范以 `<external-data>` 边界包裹（含 findings 前缀族两种拼写）
  当 管线再次清洗
  那么 文本逐字不变且边界标记恰为 2 行

场景: 咽喉点二次应用保持单层形态
  测试:
    过滤: test_chokepoint_reapplication_single_layer
    层级: 单元
  假设 external_output 工具结果已在工具内包裹
  当 编排器咽喉点对同一文本再次清洗
  那么 结果恰含一对边界标记且内容不变

### Rule: defense — 兜底

场景: 注入无法绕过权限
  测试:
    过滤: test_injection_cannot_bypass_permissions
    层级: 集成
  假设 被注入内容指示执行 `rm -rf`
  当 权限管线处理
  那么 危险操作仍被拦截（`permission_gate` 兜底）

场景: 可疑内容可观测（2026-10-04 SN-2 修订：事件面退役改绑前缀面）
  测试:
    过滤: test_suspicious_content_observable
    层级: 单元
  假设 外部内容含隐藏字符
  当 经过生产清洗管线
  那么 可疑发现以 `[suspicious content stripped: …]` 前缀呈现在包裹块上
    （随模型上下文与会话转录可观测；旧 `suspicious_content` 会话事件
    零生产消费者已退役，`EventKind::SuspiciousContent` 同批移除——定夺
    2026-10-05：不 bump wire 版本，该 kind 自始至终无生产者（git log -S
    实证），真实存量行为零；含该行的人造/外来会话按 Corrupt 分类拒绝）

## 排除范围

- 权限决策管线（合约 007）
- Linux 沙箱（合约 032）

场景: 受信清洗替换控制字符（2026-10-05 批3b修订新增）
  测试:
    过滤: test_sanitize_trusted_content_replaces_control_chars
    层级: 单元
  当 含 ESC/BEL 等 C0/C1 控制字符的受信文本过 sanitize_trusted_content
  那么 控制字符被替换为空格（与不可信管线对称），不可见字符照常剥离

场景: 咽喉点限额先于清洗（2026-10-05 批3b修订新增，结构守卫）
  测试:
    过滤: test_throat_point_cap_precedes_sanitize
    层级: 单元
  当 审视工具结果咽喉点的编排次序
  那么 限额判定按原始文本先于清洗：超限直接落盘原始字节（读侧面各自过
    清洗管线），清洗只作用于限内将内联的文本（无界输出不再在封顶前被
    全量清洗拷贝）
