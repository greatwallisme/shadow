# Read 工具图片读取能力：三家对照与 shadow 缺口清单

> 任务：用户问「shadow 的 Read 工具在模型为多模态模型的前提下是否支持读取图片」（CC/codex 均可）。
> 本文为取证真源；对话只留一句话结论。所有 file:line 均已实际读取（三家源码在本地克隆）。
> 取证日期：2026-09-03。

## 1. 结论一句话

**shadow 不支持。** 即使模型是多模态的，图片也进不了模型上下文：
`read` 工具把一切文件当 UTF-8 文本读（二进制直接报错），工具输出、会话消息模型、
协议 wire schema、provider 请求体、能力模型五层全部没有图片载体。
CC 与 codex 都有完整的读图链路，但形态不同：CC 在 Read 工具内分支，codex 用独立 `view_image` 工具。

## 2. 三家机制对照

| 维度 | CC | codex | shadow 现状 |
| --- | --- | --- | --- |
| 工具入口 | 单一 Read 工具，`call()` 内按扩展名分支（FileReadTool.ts:851） | 独立 `view_image` 工具（无内置 Read；文件读取走 shell）；feature 门控 default-on（features/src/lib.rs:807-812） | 单一 `read` 工具，无图片分支（tooling/mod.rs:496-534） |
| 图片判定 | 扩展名清单 `{png,jpg,jpeg,gif,webp}` 决定走图片分支（:187）；MIME 靠 magic bytes 探测不信扩展名（imageResizer.ts:769-812） | **不看扩展名**：`image::load_from_memory` 魔数硬校验 + `guess_format` 白名单 Png/Jpeg/Gif/WebP（view_image.rs:180-182、utils/image/src/lib.rs:106-114）；Gif 及其他重编码为 PNG（:318-325） | 无判定；二进制在 `String::from_utf8` 报 InvalidData（tooling/mod.rs:482） |
| 返回/注入形态 | `tool_result.content` 数组内单个 image block `{type:'image', source:{type:'base64', data, media_type}}`（FileReadTool.ts:655-671）；缩放 meta 文本走旁路 isMeta user 消息（:866-873） | tool output 的 content items 内 `{"type":"input_image","image_url":"data:{mime};base64,…"}`（view_image.rs:228-243、protocol/src/models.rs:1891-1898）；**不单独注入消息**（core/tests/suite/view_image.rs:525-528） | 无；`ToolOutput{text,is_error}` 纯文本（tools/mod.rs:68-71） |
| 消息模型载体 | Anthropic tool_result content blocks（多模态原生） | `FunctionCallOutputContentItem::InputImage`（protocol/src/models.rs:1891-1898） | `ChatMessage.content: Option<String>` 无 parts（shadow-provider/provider.rs:21-38）；`ToolResultRef` 仅 Inline/Spilled 文本 |
| provider 请求体 | image block 直接进 API 请求 | data URL 进 `/v1/responses` input items | anthropic/openai `build_body` 只序列化 text/thinking/tool 块，无 image 序列化路径 |
| 尺寸/大小限制 | 像素帽 2000×2000（apiLimits.ts:42-43）；字节目标 3.75MB（:22,29）；超限等比缩放 + JPEG 降质 80→60→40→20（imageResizer.ts:241-283）；token 预算 base64×0.125 默认 25000（limits.ts:18） | HIGH=2048px/2500 patches、UNIFIED=6000px/10000（image_preparation.rs:33-40）；原始字节 1GiB 哨兵、缓存单图 64MB（utils/image/src/lib.rs:24-32）；超限→占位文本（:44-58） | 无（N/A） |
| 能力门控 | `isPDFSupported()` 型模型名单（PDF）；读图无显式门控（prompt 假设多模态） | 模型 `input_modalities` 须含 Image，否则显式报错（view_image.rs:92-101） | `ProviderCapability` 无 vision/多模态位（capability.rs:65-100） |
| 用户入口（旁证） | 粘贴/拖拽图片进对话 | TUI `LocalImageAttachment` 粘贴路径（tui/src/chatwidget/input_submission.rs:171-172），与 view_image 独立 | server WS `UserInput{text}` 纯文本（server/src/lib.rs:252）；TUI 无图片入口 |
| PDF（附带） | 支持：pages ≤20/请求（apiLimits.ts:77），>10 页必须给 pages（FileReadTool.ts:947-956）；pdfium 逐页转 jpg 进 isMeta user 消息（:878-935） | 无（shell 外部处理） | 无 |

## 3. shadow 缺口分层清单（若要支持，需动五层）

缺口是**全链路**的，逐层列出（自下而上）：

1. **能力模型**（shadow-provider capability.rs）：`ProviderCapability` 增加输入模态位
   （如 `input_modalities: Vec<Modality>` 或 `vision: bool`）。三家对照：codex 用
   `input_modalities` 枚举（可扩展），CC 用模型名单特判（不可扩展）。取 codex 形态。
2. **会话消息模型**（shadow-provider provider.rs:21-38）：`ChatMessage.content` 需支持
   结构化 content parts（text/image 并存）。这是破坏面最大的一层——影响 core 循环、
   compaction、estimate_tokens、缓存前缀指纹、rollout 投影、audit、TUI 渲染、sdk 协议。
   三家对照：CC 用 content blocks 数组；codex 用 content items。任何一家都必须有这一层。
3. **协议层**（shadow-protocol）：wire schema 增加图片形态（event / ToolResultRef /
   会话 JSONL 持久化格式）。**持久化对照（2026-09-03 补充取证，纠正早期误判）**：两家都把
   图片字节落进会话文件——
   - CC：transcript 持久化消息含 image block（sessionStorage.ts:1950-1955 对存储消息按
     `block.type === 'image'` 做可见性检查，证明落盘消息携带 image block，base64 在文件内）
   - codex：rollout policy 对 `FunctionCallOutput` 无过滤原样持久化（policy.rs:26），
     其 content items（含 data URL）经自定义 Serialize 原样序列化（models.rs:2039-2048）；
     脱敏只在日志预览面（`log_preview` → `<image data URL omitted: N bytes>`，view_image.rs:219）
     与 UI 事件面（`TurnItem::ImageView` 只存 `{id, path}`，items.rs:337-344）
   即 shadow 的会话 JSONL 若含 base64 是与两家同型的选择，代价是文件膨胀（一张 1MB 图
   ≈1.37MB base64 文本）；UI/日志面可参照 codex 的「事件只存路径、日志预览脱敏」双层。
4. **工具层**（shadow-core tooling）：`ToolOutput` 增加结构化输出形态（或 read 工具
   产出 image 变体）；read 增加图片分支（扩展名判定 + magic bytes + 尺寸帽 + 降质）。
   codex 形态也可以是独立 `view_image` 工具。
5. **provider 适配器**（shadow-provider anthropic/openai）：tool_result → wire 请求体
   的 image block / data URL 序列化；DeepSeek 线暂无多模态 chat 模型，需按能力位门控
   （非多模态模型读图→显式错误，同 codex view_image.rs:92-101 的错误形态）。

另有两处旁证缺口（v1 可不做，但呈报完整）：用户侧图片入口（粘贴/拖拽/路径引用）与
PDF 支持。PRD §6.8 keyboard-protocol 已实现的是键盘事件协议，不含图片粘贴。

## 4. 需求侧现状

- PRD：`image` 仅出现于 §7 缓存一致性条款（「tools/images 逐字节一致」）——那是 OpenAI
  缓存规则描述，非读图需求。26 REQ 无读图条目。
- specs：156 明确「图片/视频结果消费（解析忽略 images/videos 段）」为排除；
  其余合约无读图条目。
- 结论：**读图从未进入需求范围**，非「实现了但有缺陷」。这是一个 v1 范围外的能力空白，
  是否补、什么形态补（Read 内分支 vs 独立工具、消息模型改造范围、会话 JSONL 是否落 base64），
  属于用户定夺事项。

## 5. 证据文件索引

- shadow：`crates/shadow-core/src/tooling/mod.rs:482,496-534`；`crates/shadow-core/src/tools/mod.rs:68-71`；
  `crates/shadow-provider/src/provider.rs:21-38`；`crates/shadow-provider/src/capability.rs:65-100`；
  `crates/shadow-protocol/src/event.rs:492`；`crates/shadow-server/src/lib.rs:252`
- CC：`/root/project/reference/claude-code/packages/tool-registry/src/tools/FileReadTool/FileReadTool.ts`
  （:187 :226-320 :472-479 :655-671 :759-783 :866-873 :947-956）；
  `packages/storage/src/imageResizer.ts`（:186-189 :241-283 :769-812 :835-876）；
  `packages/provider/src/apiLimits.ts`（:22-43 :55-77）；`packages/storage/src/pdfUtils.ts:47-58`
- codex：`/root/project/reference/codex/codex-rs/core/src/tools/handlers/view_image.rs`
  （:55-61 :70-72 :92-101 :127-136 :180-196 :228-243）；
  `codex-rs/utils/image/src/lib.rs`（:24-32 :55-58 :106-114 :318-325 :415-422）；
  `codex-rs/core/src/image_preparation.rs`（:33-58 :247-306）；
  `codex-rs/protocol/src/models.rs`（:759-766 :1436 :1891-1898）；
  `codex-rs/core/src/tools/handlers/view_image_spec.rs:16-51`；
  `codex-rs/core/tests/suite/view_image.rs:525-545`；`codex-rs/features/src/lib.rs:91,807-812`
