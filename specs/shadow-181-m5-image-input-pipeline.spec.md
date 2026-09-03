spec: task
name: "shadow-181-m5-image-input-pipeline"
inherits: project
tags: [m5, feature, multimodal, provider, protocol, server, webui]
depends:
  - shadow-002-core-loop
  - shadow-003-session-persistence
  - shadow-004-provider-deepseek
  - shadow-029-remote-server
  - shadow-034-contract-stability
estimate: 2d
---

## 意图

兑现用户 2026-09-03 定夺：shadow 当前无法把任何图片送进模型上下文（此能力为空白）——`read` 工具把
一切文件当 UTF-8 文本读（二进制直接 InvalidData）、`ToolOutput`/`ChatMessage`/
协议 wire/适配器请求体/能力模型五层全无图片载体——该能力空白已被本合约补齐（取证与三家对照见
`doc/reference/` 下 read-image 对照文档）。CC 与 codex 均有完整读图链路
（CC 在 Read 工具内分支；codex 独立 view_image 工具）。本合约落地**图片输入全链路**：
`read` 工具读图 + 消息模型多模态 content parts + 协议 wire schema 扩展 +
provider 适配器映射 + 能力位门控 + server/WebUI 图片上传入口
（WS 帧 `UserInputImage`：图片与文本同条 user 消息进 provider 请求）。
TUI 粘贴/拖拽入口搁置（用户 2026-09-03 定夺；crossterm 0.28 `Event::Paste(String)`
仅文本载荷，探针实证无图片通道）。

## 已定决策

- **工具形态（用户定夺 Q1：read 工具内分支，CC 同型）**：`read` 工具增加图片分支，
  工具表不变、无新工具名。判定链 = 扩展名清单 `{png,jpg,jpeg,gif,webp}`（CC 同款
  五扩展名，FileReadTool.ts:187）→ magic bytes 探测真实 MIME（不信扩展名，
  image crate `guess_format`；探测失败 → 显式错误）。非多模态模型调 read 读图 →
  显式报错（codex 同型文案形态，view_image.rs:92-101）。输入 schema 不变
  （仍只有 `path`）。
- **消息模型（五层中破坏面最大的一层）**：`ChatMessage` 新增多模态 content parts
  附加字段（`ContentPart` 枚举：`Text(String)` / `Image { media_type: String,
  data: String }`）；原 `content: Option<String>` 保留——纯文本消息零扰动，
  两字段二选一互斥（文本面读 `content`、多模态面读 `content_parts`，读侧归一器单源）。
- **协议词汇表扩展（本合约是 173「协议词汇表零新增」红线的显式例外，例外入约）**：
  `ToolResultRef` 增加 `Image { media_type: String, data: String }` 形态；会话
  JSONL `version` 由 7 → 8（`CURRENT_SESSION_VERSION` 单源移动，shadow-contract
  注册 v7→v8 迁移步骤）。base64 进 JSONL（用户定夺 Q2：CC sessionStorage.ts:1950
  与 codex policy.rs:26 两家原样落盘同型；resume 后图片仍可见；文件体积随图片
  数量线性增长为已接受代价）。
- **provider 适配器映射（按 provider 分治）**：Anthropic 线 tool_result content
  数组携带 `{type:'image', source:{type:'base64', data, media_type}}`（CC 同型，
  FileReadTool.ts:655-671）。OpenAI 兼容线（红线内 `/chat/completions`）：
  **tool 角色消息的 content part 只允许 text（OpenAPI schema
  ChatCompletionRequestToolMessageContentPart oneOf 仅 Text 实证），图片必须拆段
  映射**——tool 消息携带文本部分，紧随其后插入一条携带 `image_url`（data URL）
  content parts 的 user 消息（官方 user 消息 image_url part 文档实证）；拆段是
  适配器层投影，不改 core 消息模型。DeepSeek 线：当前线上 chat 模型无多模态输入
  （官方模型表），read 图片分支恒报「模型不支持图片输入」，请求体与 181 之前一致。
- **能力位**：`ProviderCapability` 新增 `input_modalities: Vec<InputModality>`
  （`Text` / `Image`；codex 同型，view_image.rs:92-101）。anthropic 与 openai
  兼容适配器声明含 Image，deepseek 声明仅 Text。core 读能力位（不读厂商名）
  门控 read 图片分支。
- **尺寸帽与降质（用户定夺 Q3：CC 同型）**：像素帽 2000×2000、原始字节帽 3.75MB
  （5MB base64 上限 × 3/4，CC apiLimits.ts:22-43）；超限等比缩放（保宽高比），
  仍超则 JPEG 逐级降质 80→60→40→20（CC imageResizer.ts:241-283 同型）；超限不报错，
  静默降质；meta 文本 `[Image: source: <path>, original WxH, displayed at WxH]`
  附加在工具输出（CC 同型，imageResizer.ts:835-876）。解码/缩放/重编码用 `image`
  crate（workspace 新增依赖，编码面仅 png/jpeg 输出）。
- **server WS 协议**：`ClientMessage` 新增 `UserInputImage { text: String,
  images: Vec<ImagePart> }`（`ImagePart { media_type, data_base64 }`）。图片进当前
  回合 user 消息 content parts（与文本同条消息）。server 侧帽：单图 base64 解码后
  ≤3.75MB、单回合 ≤4 张。非多模态 provider 会话收到图片输入 → 既有 Error 事件
  词汇表显式报错（零新 Error kind）。`images` 空数组时与 `UserInput{text}` 同型
  处理（零图片词出现）。
- **WebUI 上传控件**：shadow-webui `index.html`/`app.js` 文件选择 + 拖拽落 dropzone
  + 缩略图预览 + 发送时 base64 化走 `UserInputImage` 帧；零构建纪律不破
  （Vanilla JS，无 npm/bundler）。服务端拒绝（超帽/超张数）→ 错误帧回显。
- **审计红线**：审计投影对图片字节零落地——审计面图片仅 `{media_type, byte_len}`
  （脱敏与 codex `log_preview` 的 `<image data URL omitted: N bytes>` 同型）；
  会话 JSONL 原样 base64（Q2 定夺）与审计脱敏分治，两 face 各自合规。
- **缓存纪律**：图片 content parts 一经写入消息历史即不可变（005/044 既定纪律延续）；
  缩放降质只发生在进入历史前的工具执行面；历史内图片位于既有缓存断点之后，
  不破坏已建立断点。
- **渲染面**：TUI 时间线 ToolResult 块渲染摘要行（`[image: png 1.2MB → 640KB 缩放]`
  形态；不渲染像素；TUI 只订阅 Event 不决策不变量不变）；server 事件帧同型摘要
  （base64 不进 UI 面）。base64 物理字节在三面（审计 JSON/事件帧/TUI 时间线）
  均零出现——唯一落盘面是会话 JSONL。
- **resume 语义**：resume 后图片消息原样重放（wire v8 形态直读）；v7 旧文件迁移
  零扰动。

## 边界

### 允许修改
- crates/shadow-provider/src/**（ChatMessage/ContentPart、capability、anthropic、
  openai、deepseek 适配器）
- crates/shadow-protocol/src/**（ToolResultRef 图片形态、session version 8）
- crates/shadow-core/src/tooling/mod.rs（read 图片分支）
- crates/shadow-core/src/tools/mod.rs（ToolOutput 结构化输出形态）
- crates/shadow-core/src/agent/**（消息组装、门控、ctx 快照估算）
- crates/shadow-core/src/compaction/**（多模态消息估算/投影）
- crates/shadow-core/src/subagent/**（subagent 结果消息面）
- crates/shadow-audit/src/**（图片脱敏投影）
- crates/shadow-contract/src/**（v8 迁移注册 + upstream 快照）
- crates/shadow-server/src/**（WS ClientMessage 扩展 + 图片帽处理）
- crates/shadow-webui/assets/**（上传控件）
- crates/shadow-tui/src/**（ToolResult 图片摘要行渲染）
- crates/shadow-cli/src/**（装配点：能力位接线、WS 帧到 loop 的映射）
- Cargo.toml 与 crates 内 Cargo.toml（workspace `image` crate 依赖声明）

### 禁止做
- 禁止为图片引入向量或 embedding 或语义检索（project.spec §1.3 红线）
- 禁止使用 Responses API 传输（PRD §1.3 红线；该排除由 021 合约的 test_openai_no_responses_api 场景绑定守卫，本合约不重复扫描）
- 禁止动 shadow-protocol 敏感键 redaction 单源清单（零增删）
- 非多模态模型读图必须显式报错，禁止静默失败或占位文本（codex 占位文本形态被
  Q1 决策排除）
- 禁止在审计面落地图片字节（审计红线决策条）
- 禁止在 TUI 渲染像素图片（摘要行三面同型）
- 禁止对已入历史消息的图片字节做二次处理（缓存纪律决策条）
- 禁止在会话 JSONL 之外再落任何图片文件副本（单源：JSONL 即唯一落盘面）
- 门控判定禁止读厂商名（capability 单源纪律，只读 `input_modalities`）
- 禁止新增协议 Error kind 词汇（181 新增错误形态全部走既有 Error 词汇表）

## 完成条件

### Rule: read-image-branch — read 图片分支与门控

场景: 多模态模型下 read 图片返回图片块与 meta 行（critical）
  标签: critical
  测试:
    过滤: test_read_image_returns_image_part
    层级: 单元
  假设 多模态模型（能力位含 Image）会话中存在 png 文件
  当 read 该 png
  那么 工具输出含 image content part（base64 与 media_type）与 meta 文本行
  并且 provider 请求中该 tool 结果消息携带 image content part

场景: read 图片尺寸超帽等比缩放并附 meta 行
  测试:
    过滤: test_read_image_oversize_resizes_with_meta
    层级: 单元
  假设 存在 3000x2000 的 png（原始字节不超 3.75MB）
  当 read 该 png
  那么 输出图片 part 尺寸不超 2000x2000
  并且 meta 行携带 original 与 displayed 两组尺寸
  并且 工具调用不报错

场景: read 图片字节超帽 JPEG 逐级降质
  测试:
    过滤: test_read_image_over_byte_cap_downgrades
    层级: 单元
  假设 存在字节超 3.75MB 的 1500x1500 png
  当 read 该 png
  那么 输出 part 为 JPEG 重编码且输出字节不超 3.75MB
  并且 降质后仍不超帽时不报错

场景: 非多模态模型读图显式报错（critical）
  标签: critical
  测试:
    过滤: test_read_image_rejected_on_text_only_model
    层级: 单元
  假设 deepseek 线会话（能力位仅 Text）
  当 read 一个 png
  那么 工具输出 is_error 为 true 且消息含「不支持图片输入」字样
  并且 消息历史零图片 part 进入

场景: 非图片二进制文件 read 报错形态不变
  测试:
    过滤: test_read_binary_non_image_error_unchanged
    层级: 单元
  假设 存在非图片二进制文件（如 .so）
  当 read 该文件
  那么 错误消息与 181 之前形态同型（UTF-8 InvalidData 面）

场景: 扩展名与 magic bytes 不一致被拒
  测试:
    过滤: test_read_image_extension_mime_mismatch_rejected
    层级: 单元
  假设 存在扩展名为 .png 但内容为纯文本的文件
  当 read 该文件
  那么 工具输出 is_error 为 true 且消息含「不是有效图片」字样

### Rule: wire-and-capability — 协议 wire、迁移与审计

场景: 图片 tool result 落会话 JSONL 且 resume 后图片仍可见（critical）
  标签: critical
  测试:
    过滤: test_image_result_roundtrip_resume_visible
    层级: 单元
  假设 图片 tool result 已写入会话 JSONL（version 8，ToolResultRef 的 Image 形态）
  当 resume 该会话并推进回合
  那么 provider 请求重建的 tool 结果消息仍携带同一 media_type 的 image part
  并且 resume 语义为图片消息原样重放（wire v8 形态直读）

场景: v7 会话文件迁移到 v8 零扰动
  测试:
    过滤: test_v7_session_migrates_to_v8_untouched
    层级: 单元
  假设 存在 version 7 的会话文件（无任何图片字段）
  当 经 shadow-contract 注册的 v7→v8 迁移读到 v8
  那么 迁移成功且原事件零丢失
  并且 协议词汇表扩展引入的图片字段缺省反序列化零错误

场景: capability 单源门控不读厂商名
  测试:
    过滤: test_gate_reads_modalities_not_vendor
    层级: 单元
  当 适配器声明含 Image 时 read 图片分支放行、声明仅 Text 时报错
  那么 门控判定路径只读 input_modalities 字段，无厂商名分支

场景: 审计面图片脱敏三面 base64 零出现
  测试:
    过滤: test_audit_and_event_frames_image_bytes_absent
    层级: 单元
  假设 一轮含图片 tool result 的会话
  当 产出审计记录、事件帧、TUI 时间线文本三面
  那么 三面输出均不含任何 base64 图片字节片段（审计红线）
  并且 审计记录图片仅以 {media_type, byte_len} 表达

### Rule: provider-mapping — 适配器 wire 映射

场景: anthropic 适配器 tool_result 携带 image source block
  测试:
    过滤: test_anthropic_tool_result_image_block
    层级: 单元
  当 含图片 tool 结果消息 build_body
  那么 该消息 content 数组含 image source base64 块且 media_type 原样

场景: 纯文本会话请求字节零扰动（anthropic）
  测试:
    过滤: test_anthropic_plain_text_session_bytes_unchanged
    层级: 单元
  当 纯文本会话（无任何图片消息）build_body
  那么 请求体与 181 之前形态逐字节一致

场景: openai 兼容线 tool 文本加紧随 user image_url 拆段映射
  测试:
    过滤: test_openai_tool_image_splits_to_user_message
    层级: 单元
  当 含图片 tool 结果消息 build_body
  那么 wire 为 tool 消息（仅 text part）加紧随 user 消息（image_url data URL part）
  并且 tool 消息自身零 image 词汇

场景: deepseek 线请求体与 181 前一致
  测试:
    过滤: test_deepseek_request_body_image_free
    层级: 单元
  当 deepseek 线任意会话 build_body
  那么 请求体不含 content_parts 或 image 词汇（与 181 之前逐字节同型）

### Rule: server-upload — server/WebUI 上传入口

场景: WS UserInputImage 帧全链路（critical）
  标签: critical
  测试:
    过滤: test_ws_user_input_image_full_chain
    层级: 单元
  假设 serve 模式多模态会话
  当 WS 客户端发 UserInputImage（文本加一张 png base64）
  那么 当前回合 user 消息携带 image part 进入 provider 请求
  并且 事件帧序列含摘要行且 base64 零出现

场景: server 侧尺寸与张数帽拒绝
  测试:
    过滤: test_ws_user_input_image_caps_reject
    层级: 单元
  当 单图解码后超 3.75MB 或单回合超 4 张的 UserInputImage 帧
  那么 返回既有 Error 词汇表的错误帧、被拒图片零进入消息历史
  并且 无新增 Error kind 词汇

场景: UserInputImage 空图片数组退化为纯文本
  测试:
    过滤: test_ws_user_input_image_empty_degrades
    层级: 单元
  当 images 为空数组的 UserInputImage 帧
  那么 与 UserInput{text} 同型处理，请求体零图片词汇

### Rule: regression — 估算面与全局回归

场景: ctx 快照与 compaction 估算计入图片字节
  测试:
    过滤: test_ctx_estimate_counts_image_bytes
    层级: 单元
  假设 消息历史含一条图片消息（base64 N 字节）
  当 估算 ctx 用量
  那么 估算值计入图片字节且与文本同用 CJK 加权口径单源

场景: 历史内图片消息不可变
  测试:
    过滤: test_image_message_immutable_in_history
    层级: 单元
  当 图片消息已入历史后再触发缩放类操作
  那么 历史内字节零变化（005/044 不可变边界延续）

场景: workspace 全量测试 1898 基线全绿只增不减
  <!-- lint-ack: testability — workspace 全量与 clippy 由 CI 命令验证（cargo test --workspace / cargo clippy --workspace --all-targets），非单测选择器可绑定；实现验证记录 1915 tests 全绿零失败 -->
  测试:
    过滤: test_session_file_matches_record_sample_asset
    层级: 集成
  当 跑 workspace 全量测试
  那么 全绿且总数不少于 1898（当前基线），clippy 零警告
  并且 会话样本资产头版本与 CURRENT_SESSION_VERSION 单源一致

## 排除范围

- TUI 粘贴/拖拽图片入口（用户 2026-09-03 搁置定夺；crossterm 0.28 无图片通道）
- PDF 读取（另立后置合约）
- 图片生成/输出（本合约只做输入面）
- WebUI 之外的远程入口（ssh 面、rpc 面图片输入另立）
- 图片 OCR/本地模型处理（红线：禁本地模型）

<!-- lint-ack: bdd-implementation-detail-step — 三处触发词（read/推进回合/build_body）是行为级 API 步骤而非 UI 程序步骤，属启发词误报 -->
<!-- lint-ack: decision-coverage — WebUI 上传控件为零构建静态资产（Vanilla JS），无 Rust 测试面；其行为由 server-upload Rule 三场景在 WS 协议层覆盖 -->
<!-- lint-ack: external-io-error-strength — 解码失败/超帽/拒绝面各有错误场景覆盖 -->
