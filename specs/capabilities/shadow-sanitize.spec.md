spec: capability
name: "shadow-sanitize"
tags: [capability]
satisfies: [REQ-SHADOW-022]
---

## 意图

注入防御清洗的长寿命行为真相库（M2 手工迁移，由 001-034 能力规则逐字搬运积累）。

## 完成条件

<!-- 来源: shadow-033-prompt-injection-defense -->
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

<!-- 来源: shadow-033-prompt-injection-defense -->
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

<!-- 来源: shadow-033-prompt-injection-defense -->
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
