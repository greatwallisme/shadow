spec: task
name: "shadow-181-m5-image-input-pipeline"
inherits: project
tags: [m5, feature, multimodal, provider, protocol, server, webui, done]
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
  `ToolResultRef` 增加 `Image { kind, media_type, data, text }` 形态（`text` 携带
  meta 行随图片同载体进历史与 provider 请求，可空）；`UserPrompt` 事件增加
  additive 可选 `images` 字段（非空才序列化，纯文本提示零字节扰动）——上传图片
  的持久化载体（resume 后上传图片原样重放的唯一词汇）。
  **Image 形态再扩展 additive `width`/`height` 可选字段（2026-09-04 评审定夺：
  尺寸单源走协议）**：`#[serde(default)]`，旧会话/旧读者双向零 Corrupt
  （缺字段反序列化为 None、未知字段被忽略），`min_session_version` 保持 8；
  `finish_outcome` 从 ContentPart 原样盖章（read 管线解码时已知）、历史回填与
  resume 重建臂读回——尺寸经协议走完全程，ctx 分辨率公式对 read 路径真实生效
  （修订前尺寸在 ToolResultRef 边界被剥、回填恒 None、公式对 read 恒落常数）。
  两者含图形态的
  `min_session_version` 均报 8；会话 JSONL `version` 由 7 → 8
  （`ChatMessage::image_parts()` 旧 base64 计价消费者已绝迹，随本修订删除——
  其 base64 字符计价语义正是 ctx 计量条明令禁止的口径，留着即复诱因）
  （`CURRENT_SESSION_VERSION` 单源移动，shadow-contract 注册 v7→v8 迁移步骤）。
  base64 进 JSONL（用户定夺 Q2：CC sessionStorage.ts:1950
  与 codex policy.rs:26 两家原样落盘同型；resume 后图片仍可见；文件体积随图片
  数量线性增长为已接受代价）。旧头（<8）文件续写时按头版本降级投影：图片
  reference → Inline 摘要行、上传图片字段丢弃（155「additive 事件 × append-only ×
  头版本门」纪律的 v8 延续，防旧读者 Corrupt；新会话文件即 v8 头不受影响）。
- **provider 适配器映射（按 provider 分治）**：Anthropic 线 tool_result content
  数组携带 `{type:'image', source:{type:'base64', data, media_type}}`（CC 同型，
  FileReadTool.ts:656-668——CC 的图片 tool_result content 数组**只有 image block
  不前置空文本块**；Anthropic Messages API 拒绝空 text block，parts 面 tool 消息
  content 为 None 时不得合成 text:"" 块）。parts 面 user 消息独占一条 user 消息，
  且**并入相邻 plain user 的合并 run 语义**（把其 blocks 并进 pending run 而非
  跳过——尾随注入通道 lazy/steer/memory/todo 会紧随上传消息追加 plain user，
  独立成条即产生相邻 user → roles must alternate 400）。OpenAI 兼容线
  （红线内 `/chat/completions`）：**tool 角色消息的 content part 只允许 text
  （OpenAPI schema ChatCompletionRequestToolMessageContentPart oneOf 仅 Text
  实证），图片必须拆段映射**——tool 消息携带文本部分，紧随其后插入一条携带
  `image_url`（data URL）content parts 的 user 消息（官方 user 消息 image_url
  part 文档实证）；拆段是适配器层投影，不改 core 消息模型；投影产物为纯 wire
  形（内部表示字段 `content_parts` 等不得残留在请求 JSON 上）。DeepSeek 线：
  当前线上 chat 模型无多模态输入（官方模型表），read 图片分支恒报「模型不支持
  图片输入」，请求体与 181 之前一致（build_body 原样序列化，纯文本会话逐字节
  不变；parts 面 ChatMessage 对 deepseek 请求体零可达）。
- **能力位**：`ProviderCapability` 新增 `input_modalities: Vec<InputModality>`
  （`Text` / `Image`；codex 同型，view_image.rs:92-101）。anthropic 与 openai
  兼容适配器声明含 Image，deepseek 声明仅 Text。core 读能力位（不读厂商名）
  门控 read 图片分支。
- **尺寸帽与降质（用户定夺 Q3：CC 同型）**：像素帽 2000×2000、原始字节帽 3.75MB
  （5MB base64 上限 × 3/4，CC apiLimits.ts:22-43）；超限等比缩放（保宽高比），
  仍超则 JPEG 逐级降质 80→60→40→20（CC imageResizer.ts:241-283 同型）；超限不报错，
  静默降质；meta 文本 `[Image: source: <path>, original WxH, displayed at WxH]`
  附加在工具输出（CC 同型，imageResizer.ts:835-876）。**media_type 单源判定**：
  按实际编码产物定（JPEG 源未触发降质时重编码产物即 JPEG → 报 `image/jpeg`；
  quality_note 空 ≠ png），wire/JSONL 声明与字节实际格式一致。**编码错误显式化**：
  `encode`/`encode_jpeg` 检查 Result，编码失败走「非有效图片」错误面，禁止 `let _ =`
  吞掉后产出空字节或误导性帽错误。解码/缩放/重编码用 `image`
  crate（workspace 新增依赖，编码面仅 png/jpeg 输出）。**三级防线分工**：读取帽
  （元数据层先拒超 64MiB 的文件，防巨型文件整读进内存；3.75MB 线帽之上、降质阶梯
  之上——阶梯的输入正是超线帽的源文件，预检不得设在 3.75MB 否则阶梯失活）→
  解码帽（image crate 512MiB 分配预算，超限走「非有效图片」错误面）→ 线帽
  （编码产物 ≤3.75MB，超则等比缩放 + JPEG 阶梯）。
- **server WS 协议**：`ClientMessage` 新增 `UserInputImage { text: String,
  images: Vec<ImagePart> }`（`ImagePart { media_type, data_base64 }`）。图片进当前
  回合 user 消息 content parts（与文本同条消息）。server 侧帽：单图 base64
  解码前先按线长预拒（`data_base64.len()` 直查，防超帽帧先整量解码的瞬时分配）、
  解码后 ≤3.75MB、单回合 ≤4 张；`media_type` 白名单四值
  `{image/png, image/jpeg, image/gif, image/webp}`（spec 明文，非白名单值 →
  拒绝错误帧，任意字符串不得直达 wire/历史/JSONL）。非多模态 provider 会话收到
  图片输入 → 既有 Error 事件词汇表显式报错（零新 Error kind）。`images` 空数组时
  与 `UserInput{text}` 同型处理（零图片词出现）。
- **WebUI 上传控件**：shadow-webui `index.html`/`app.js` 文件选择 + 拖拽落 dropzone
  + 缩略图预览 + 发送时 base64 化走 `UserInputImage` 帧；零构建纪律不破
  （Vanilla JS，无 npm/bundler）。服务端拒绝（超帽/超张数）→ 错误帧回显。
- **审计红线**：审计投影对图片字节零落地——审计面图片仅 `{media_type, byte_len}`
  （脱敏与 codex `log_preview` 的 `<image data URL omitted: N bytes>` 同型）；
  会话 JSONL 原样 base64（Q2 定夺）与审计脱敏分治，两 face 各自合规。
- **缓存纪律**：图片 content parts 一经写入消息历史即不可变（005/044 既定纪律延续）；
  缩放降质只发生在进入历史前的工具执行面；历史内图片位于既有缓存断点之后，
  不破坏已建立断点。
- **预算语义（2026-09-04 用户实图失败定夺：CC 同型，图片不占文本预算）**：图片
  result **不计入回合聚合文本预算**（`apply_aggregate_budget` 对 Image reference
  零计费）——聚合预算守的是 provider 上下文窗口的**文本**经济（200K 字符 ≈ 50K
  token），一张 163KB 截图的 base64 即 21.7 万「字符」，若计入文本账本则单图必
  degraded（真实故障：1661×986/163KB 截图 read 报「aggregate budget exceeded」，
  CC/codex 同图可读——图片走 vision token 计价与文本预算隔离，shadow 应同型）。
  图片结果的 spill 预算同样豁免（`budget_kind="image"` 已不走文本 spill 管线）。
- **ctx 计量架构（2026-09-04 用户定夺：三家同型 = usage 锚定 + 尾部估算）**：
  ctx% 不再每次全量文本重估（旧架构与 provider 实报脱节 12 倍：436K base64 字符
  按 1/4 计 ≈ 10.9 万 token，而 provider 实报该回合 miss 仅 9005）。新架构 =
  **provider 真实 usage 锚定 + 锚后增量粗估**（CC `tokens.ts:230-260` /
  codex `history.rs:387-404` / pi `compaction.ts:165-243` 三家同型）：① 锚 =
  最近一次 provider 回报的 `hit + miss + completion`（图片由 API vision 计价含在
  miss 内，session 实证 1661×986 图 API 实收 ≈ 2179 token，与 (w×h)/750 分毫不
  差）；② 尾部 = 锚后未发送增量消息按文本粗估 + 图片常数计。锚随每个回合的
  usage 更新；无锚（首轮未发送）时全量粗估。**图片估算公式（用户定夺）** =
  `(width × height) / 750`（CC vision 官方公式，tokenEstimation.ts:459-460），
  尺寸由 `ContentPart::Image` 携带（`width`/`height` 可选字段，serde skip 序列化
  零 wire 扰动；read 管线解码时已知、上传面解析 header）；无尺寸回落保守常数
  2000（CC `IMAGE_MAX_TOKEN_SIZE`，estimateTokens.ts:5）。**禁止按 base64 字符数
  计图片 token**（CC tokenEstimation.ts:458-461 明文警告：1MB PDF ≈ 1.33M base64
  字符 → 32.5 万估算 token，API 实收 ~2000）。`keep_region` 边界成本与触发估算
  同口径（同一图片公式）。
  **锚覆盖面与压缩触发同源（2026-09-04 评审定夺）**：
  ① 锚值 = `hit + miss + completion` 不变，但覆盖面必须钉准——usage 回报锚定
  请求面的全量（`hit+miss` 计请求可见前缀、`completion` 计紧随其后入史的那条
  assistant 消息），故该 assistant 消息恰落锚界时**索引前移一位**，completion
  所计回复不得在尾部再估一次（修订前双计一份回复长度）；失败/空响应等无 usage
  锚更新路径不前移。② 压缩触发与 ctx 快照**同一总量单源**：`should_compact`
  读锚定总量（锚 + 尾部；无锚回落全量粗估），禁止回到全量本地重估的旧双轨
  （修订前触发面全量重估与 spec 句子脱节，锚定只喂了显示面）。③ store 结构
  变更必须废锚或平移：compaction 两重建点废锚之外，`ensure_role_alternation`
  的边界下 gap-filler 插入同样重置锚界（修订前漏网，多计一条已计价消息）。
  锚废后至下次 usage 回报前为全量粗估窗口（方向偏安全，下次回报自愈）。
- **渲染面**：TUI 时间线 ToolResult 块渲染摘要行（`[image: png 1.2MB → 640KB 缩放]`
  形态；不渲染像素；TUI 只订阅 Event 不决策不变量不变）；server 事件帧同型摘要
  （base64 不进 UI 面）。base64 物理字节在三面（审计 JSON/事件帧/TUI 时间线）
  均零出现——唯一落盘面是会话 JSONL。**事件帧面投影单源**：WS `ServerFrame`
  序列化 ToolResult 事件时 reference 为 Image 形态的，`data` 投影为摘要行
  （`display_text` 单源），base64 不得进帧面（flatten 整量透传为违例形态）。
- **resume 语义**：resume 后图片消息原样重放（wire v8 形态直读）；v7 旧文件迁移
  零扰动。**上传图片同样原样重放**：上传图片持久化为 UserPrompt 事件 additive
  `images` 字段，resume 重建臂读取该字段重建 parts 面 user 消息（与
  reconstruct_tool_result 的 Image 臂同纪律）——resume 重建只丢字节即破坏缓存
  前缀第一法则，上传面与工具结果面不得不对称。
- [181 修订 2026-09-27 TL-10] meta 文本入受信清洗域：meta 行构造时经
  `sanitize_trusted_content`（不可见字符剥离 + 尖括号中和，**不**叠加
  `<external-data>` 数据边界——Image reference 框架自有载体，meta 非不可信
  外部数据）；`[Image: …]` 形状、尺寸语义与 033 chokepoint 豁免面不变
  （清洗发生在构造点，orchestrator image reference 分支照旧 verbatim 透传
  已清洗文本）。清洗决策与场景详见 shadow-033

- [181 修订 2026-10-05 批3b]（第三方复审 core-tools N-1）聚合帽击穿不波及
  未计量 outcome：degraded 分支只降级自身有文本计量且越帽的结果——图片
  （budget_kind=image）与 Spilled（无 result_chars）在任一文本结果击穿
  200K 帽后不再被无差别降级丢像素（既有「图片隔离于文本经济」决策的
  text→image 反向补全，原测试只盖 image→text）；配反向判别测试。
- [181 修订 2026-10-05 批3b]（第三方复审 provider PN-1）DeepSeek 请求体零
  parts 可达改结构性事实：build_body 接消息投影——剥 `content_parts` 内部
  字段，图片 part 以文本占位替代（同 openai 拆段投影的 text 侧形状，无
  image user 消息）；纯文本会话投影后逐字节不变（73 既定承诺保持），换
  provider 续跑 / `accept_images` 覆盖两条能力位旁路不再漏内部字段进请求体
  （上游 400 面封死）；测试夹具补 parts 负例（原「ANY session shape」注释
  下夹具只有纯文本=覆盖不到）。

## 边界

### 允许修改
- crates/shadow-provider/src/**（ChatMessage/ContentPart、capability、anthropic、
  openai、deepseek 适配器）
- crates/shadow-protocol/src/**（ToolResultRef 图片形态、session version 8）
- crates/shadow-core/src/tooling/mod.rs（read 图片分支）
- crates/shadow-core/src/tools/mod.rs（ToolOutput 结构化输出形态）
- crates/shadow-core/src/tools/orchestrator.rs（finish_outcome 尺寸盖章进协议 reference）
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
- 禁止 base64 进 WS 事件帧面（ServerFrame 序列化必须投影 Image reference 为
  摘要行，渲染面决策条的单源延伸）
- 禁止 Anthropic 线合成空 text content block（tool_result 与 user 面均然，
  Messages API 拒绝空文本块；parts 面 content None 时零合成）
- 禁止 openai 投影产物携带内部表示字段（content_parts 等非 schema 字段不得
  残留在请求 JSON 上）
- 禁止 subagent/子上下文漏复制 accepts_images（子代理图片门控与父会话同源，
  clone_from 字段清单必须含该位）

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
  并且 provider 请求中该 tool 结果消息携带 image content part 与 meta 文本
  并且 图片 tool 消息经完整回合后消息面 meta 行非空（模型可见来源与尺寸）
  并且 meta 行为受信清洗后文本（2026-09-27 TL-10 修订：不可见字符/尖括号
    已在构造点中和，无 `<external-data>` 包裹）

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

场景: JPEG 源未降质时 media_type 与字节格式一致
  测试:
    过滤: test_read_image_jpeg_source_reports_jpeg_media_type
    层级: 单元
  假设 存在小于 3.75MB 的 jpg 文件（走源格式重编码路径）
  当 read 该 jpg
  那么 输出 part 的 media_type 为 image/jpeg（quality_note 空 ≠ png）
  并且 wire 声明与 base64 解码后的实际字节格式一致

场景: 图片读取入口前置读取帽
  测试:
    过滤: test_read_image_preflight_byte_cap
    层级: 单元
  假设 存在原始字节超 64MiB 读取帽的图片扩展名文件
  当 read 该文件
  那么 元数据层先拒（错误面显式），零整读进内存
  并且 超线帽但未超读取帽的文件仍走降质阶梯（阶梯不失活）

场景: 非多模态模型读图显式报错（critical）
  标签: critical
  测试:
    过滤: test_read_image_rejected_on_text_only_model
    层级: 单元
  假设 deepseek 线会话（能力位仅 Text）
  当 read 一个 png
  那么 工具输出 is_error 为 true 且消息含「不支持图片输入」字样
  并且 消息历史零图片 part 进入

场景: 非图片二进制文件 read 应答字节计数事实（2026-10-05 批3b修订重锚：
  225 的 2026-09-30b 修订把 InvalidData 裸错误改为字节计数事实——裸错误
  让既有二进制文件永远进不了已读台账、write 前必读门无路可走；事实面
  零原始字节泄漏。原场景仍钉 181 之前的裸错误形，随迁重锚）
  测试:
    过滤: test_read_binary_non_image_answers_byte_count_fact
    层级: 单元
  假设 存在非图片二进制文件（如 .so）
  当 read 该文件
  那么 应答为字节计数事实（含 "not valid UTF-8 text"）且零原始字节进入回复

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
  并且 断言遍历含图片回合的全部事件（非空集合，防 last_events 空真）

场景: WS 事件帧对图片 reference 投影摘要零 base64
  测试:
    过滤: test_audit_and_event_frames_image_bytes_absent
    层级: 单元
  假设 ToolResult 事件的 reference 为 Image 形态
  当 ServerFrame 序列化该事件
  那么 帧内 reference.data 为摘要行（display_text 单源）而非 base64
  并且 帧序列化产物零 base64 图片字节

场景: 上传图片持久化且 resume 后原样重放
  测试:
    过滤: test_uploaded_images_persist_and_resume_replays_parts
    层级: 单元
  假设 vision 会话经 submit_prompt_with_images 提交文本加一张 png
  当 回合落盘后 resume 该会话并推进回合
  那么 UserPrompt 事件携带 additive images 字段（media_type 与 base64 原样）
  并且 resume 重建的 user 消息为 parts 面且图片字节与提交时一致

场景: 旧头文件续写图片事件按头版本降级
  测试:
    过滤: test_image_events_downgrade_to_old_header
    层级: 单元
  假设 会话文件头版本 <8 且本批事件含图片 reference 或上传 images
  当 append_batch 写入该文件
  那么 图片 reference 降级为 Inline 摘要行、上传 images 字段丢弃
  并且 写入行均为该头版本词汇（旧读者零 Corrupt）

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

场景: WS 事件帧投影与 TUI 摘要同源
  测试:
    过滤: test_app_js_mime_check_is_regex_test_call_form
    层级: 单元
  当 app.js 渲染附件条或转录文本
  那么 文件名等外部字符串只经 textContent/createTextNode 进 DOM（零 innerHTML 拼接）
  并且 MIME 检查为 regex.test 调用形态（零正则对象直接调用语法）

场景: openai 兼容线 tool 文本加紧随 user image_url 拆段映射
  测试:
    过滤: test_openai_tool_image_splits_to_user_message
    层级: 单元
  当 含图片 tool 结果消息 build_body
  那么 wire 为 tool 消息（仅 text part）加紧随 user 消息（image_url data URL part）
  并且 tool 消息自身零 image 词汇
  并且 parts 消息的请求 JSON 零内部表示字段（content_parts 不残留）

场景: openai 兼容线相邻 user 不因 parts 面产生
  测试:
    过滤: test_anthropic_parts_user_joins_pending_run
    层级: 单元
  假设 含图片 tool 结果的 anthropic build_body
  当 parts 面 tool 消息携带文本与图片
  那么 该 tool_result content 数组为 [text(非空 meta), image]（零空 text 块）
  并且 紧随的 plain user 尾随注入与 parts user 并入同一条 user 消息（零相邻 user）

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
  假设 serve 模式多模态会话（夹具 with_accepts_images(true) 装配）
  当 WS 客户端发 UserInputImage（文本加一张 png base64）
  那么 当前回合 user 消息携带 image part 进入 provider 请求
  并且 事件帧序列含摘要行且 base64 零出现
  并且 被接受上传的真实回合被断言（非门控拒绝路径）

场景: server 侧尺寸与张数帽拒绝
  测试:
    过滤: test_ws_user_input_image_caps_reject
    层级: 单元
  当 单图解码后超 3.75MB 或单回合超 4 张的 UserInputImage 帧
  那么 返回既有 Error 词汇表的错误帧、被拒图片零进入消息历史
  并且 无新增 Error kind 词汇

场景: server 侧 media_type 白名单拒绝
  测试:
    过滤: test_ws_user_input_image_media_type_whitelist
    层级: 单元
  当 media_type 不属 {image/png, image/jpeg, image/gif, image/webp} 的上传帧
  那么 返回错误帧、该帧零进入消息历史与 JSONL

场景: 上传面解码前线长预拒
  测试:
    过滤: test_ws_user_input_image_preflight_length_reject
    层级: 单元
  当 data_base64 线长超过解码后帽对应线长上界的上传帧
  那么 解码前即拒绝（零整量解码分配）、返回错误帧

场景: UserInputImage 空图片数组退化为纯文本
  测试:
    过滤: test_ws_user_input_image_empty_degrades
    层级: 单元
  当 images 为空数组的 UserInputImage 帧
  那么 与 UserInput{text} 同型处理，请求体零图片词汇

### Rule: regression — 估算面与全局回归

场景: ctx 快照按 usage 锚定加尾部估算（critical）
  标签: critical
  测试:
    过滤: test_ctx_snapshot_anchored_on_provider_usage
    层级: 单元
  假设 一个已发送多回合的会话（provider 已回报 usage）与新注入的未发送消息
  当 发布 ctx 快照
  那么 锚 = 最近 provider 回报的 hit+miss+completion（图片含在实报内）
  并且 尾部 = 锚后未发送增量的文本粗估加图片公式计价
  并且 读图回合的 ctx% 与 provider 实报同量级（base64 字符计费零出现）
  并且 compaction 重建后锚已废（快照回落全量粗估直至下次 usage 回报）

场景: 图片按分辨率公式计价
  测试:
    过滤: test_ctx_estimate_counts_image_bytes
    层级: 单元
  假设 一条消息携带携带尺寸的图片 part（w×h 已知）
  当 估算该消息 token
  那么 图片计 (w×h)/750（CC vision 官方公式）
  并且 无尺寸图片回落保守常数 2000
  并且 keep_region 与触发估算同口径（同一公式）

场景: 图片尺寸经协议走全程（critical）
  标签: critical
  测试:
    过滤: test_read_image_dimensions_survive_protocol_roundtrip
    层级: 单元
  假设 多模态会话 read 一张已知尺寸的 png
  当 工具结果经 finish_outcome 进协议 reference 并回填消息历史
  那么 协议 ToolResultRef::Image 携带与解码产物一致的 width/height
  并且 历史回填的消息图片 part 尺寸与协议一致（分辨率公式真实生效）
  并且 provider 请求 JSON 零该二字段（adapter 面），JSONL 落盘含已知尺寸、
  未知尺寸零新增字节（skip-None，旧形态逐字节不变）

场景: resume 后图片尺寸原样重放
  测试:
    过滤: test_image_dimensions_roundtrip_resume
    层级: 单元
  假设 含尺寸的图片 tool result 已落会话 JSONL（version 8）
  当 resume 该会话并重建消息
  那么 重建的图片 part 尺寸与落盘时一致（缺字段旧会话反序列化为 None）

场景: 锚界前移零双计 completion
  测试:
    过滤: test_usage_anchor_covers_assistant_reply
    层级: 单元
  假设 一个 usage 回报后 assistant 回复恰好入史
  当 发布 ctx 快照
  那么 锚界把该 assistant 消息含入覆盖面（尾部零重复估算同一份回复）
  并且 失败与空响应路径不前移锚界

场景: 压缩触发与 ctx 快照同源锚定总量
  测试:
    过滤: test_auto_compact_trigger_uses_anchored_total
    层级: 单元
  假设 会话锚定 provider 实报（远低于全量文本重估值）
  当 锚定总量越过 auto-compact 阈值
  那么 压缩触发读锚定总量（与 ctx 快照同一数字）
  并且 全量本地重估不再参与触发判定（旧双轨禁绝）

场景: gap-filler 插入重置锚界
  测试:
    过滤: test_alternation_repair_drops_usage_anchor
    层级: 单元
  假设 锚活跃时 ensure_role_alternation 在边界下插入 gap-filler
  当 修复重建 store
  那么 锚已重置（快照回落全量粗估，不再按旧锚界切片）

场景: 图片结果不计入回合聚合文本预算
  测试:
    过滤: test_image_result_excluded_from_aggregate_budget
    层级: 单元
  假设 单回合一个图片 tool 结果（base64 超过聚合文本上限）
  当 apply_aggregate_budget 结账该回合
  那么 图片结果零计费、零 degrade（照常 ok=true 携带完整 base64）
  并且 其后同回合的文本结果不受该图挤占（图片与文本经济隔离）
  并且 纯文本结果仍受同一聚合上限约束（文本预算语义不变）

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


场景: 文本击穿聚合帽后图片存活（2026-10-05 批3b修订新增）
  测试:
    过滤: test_image_after_text_overflow_survives
    层级: 单元
  当 同批先读若干大文本合计击穿 200K 聚合帽、再读一张图片
  那么 图片 outcome 不被降级（像素保留、ok=true），其后的文本结果仍按
    degrade 语义降级

场景: DeepSeek 请求体零 parts 可达（2026-10-05 批3b修订新增）
  测试:
    过滤: test_deepseek_request_strips_content_parts
    层级: 单元
  当 图片会话消息（含 content_parts）经 DeepSeek build_body 序列化
  那么 请求体不含 content_parts 字段、图片以文本占位呈现、纯文本会话
    逐字节不变

## 排除范围

- TUI 粘贴/拖拽图片入口（用户 2026-09-03 搁置定夺；crossterm 0.28 无图片通道）
- PDF 读取（另立后置合约）
- 图片生成/输出（本合约只做输入面）
- WebUI 之外的远程入口（ssh 面、rpc 面图片输入另立）
- 图片 OCR/本地模型处理（红线：禁本地模型）
- 锚值构成改为仅 hit+miss（2026-09-04 评审定夺：completion 属三家同型锚值的
  一部分，只修覆盖面钉准，不翻原定夺）

<!-- lint-ack: bdd-implementation-detail-step — 三处触发词（read/推进回合/build_body）是行为级 API 步骤而非 UI 程序步骤，属启发词误报 -->
<!-- lint-ack: decision-coverage — WebUI 上传控件为零构建静态资产（Vanilla JS），无 Rust 测试面；其行为由 server-upload Rule 场景在 WS 协议层覆盖，DOM 安全面由 test_app_js_mime_check_is_regex_test_call_form 结构断言钉住 -->
<!-- lint-ack: external-io-error-strength — 解码失败/超帽/拒绝面各有错误场景覆盖 -->
