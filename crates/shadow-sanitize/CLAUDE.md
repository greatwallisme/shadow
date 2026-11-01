# shadow-sanitize — 提示注入防御（033）

清洗是纵深防御的一层，**从不清除对权限管道的需求**：注入的 `rm -rf` 由 `shadow-execpolicy` 拦截。

## 深度层次

1. `unicode.rs` — 外部文本进模型上下文前剥除不可见 / bidi / tag 字符（`strip_invisible`）
2. `boundary.rs` — 全仓单源渲染 helper（参数化逃逸 `escape_delimiter_pairs`、
   `neutralize_angle_brackets` 尖括号中和、`collapse_whitespace` 折行、
   `sanitize_trusted_content` 受信通道清洗〔2026-10-05 批3b修订：受信清洗=
   strip_invisible + 控制字符替换 + 权威标签族逃逸（`<system-reminder>` 族，
   158 收窄定夺），不再全量中和尖括号；producer 侧保持中和形态的走
   `sanitize_trusted_content_neutralized` 单源〕）。生产包裹面是 crate 根的
   `sanitize_for_model_context` / `wrap_for_model_context` 单标记
   `<external-data>` 管线；旧带标签数据块层（`wrap_data_block`/`SourceKind`）
   与 `suspicious_content` 会话事件面零生产消费者，已于 2026-10-04
   第三方复审 SN-1/SN-2 整体退役
   - 参数化逃逸 `escape_delimiter_pairs`（2026-09-23 修订）：`(定界符, 逃逸拼写)` 对把调用方命名的定界符串改写为固定逃逸拼写（`ESCAPED_BEGIN_TAG`/`ESCAPED_END_TAG`），prefix-free 纪律（`ESCAPED_MARKER` 前缀）与固定块同构；多定界符共享同一逃逸拼写时预存拼写只打一层 marker（产物去重）；消费面=023 指令前缀（三 tier 全量改写）+instructions loader
   - `neutralize_angle_brackets` 全仓单源（ASCII 尖括号→全角）：skills/agents 清单、memory 渲染面、172 reminder 头部、023 前缀共用
3. 权限门兜底 — 见 `shadow-execpolicy`（测试在本 crate 断言）
4. 可观测性 — 可疑发现以 `[suspicious content stripped: …]` 前缀呈现在包裹块上（`SUSPICIOUS_CONTENT_PREFIX` 共用词干，防二次包裹守卫同源）

## 接线

- 清洗须真正到达 bash/read/grep 等边界工具输入面（M4 评审教训：曾只做到一半）；清洗单源 `sanitize_for_model_context`，禁止旁路自拼
- MCP 信任分级：untrusted 服务器输出强制清洗；trusted 输出仍过边界隔离

## 验证

```bash
cargo test -p shadow-sanitize  # 内联单测 + defense 集成套（SN-10，批4c1）
cargo clippy -p shadow-sanitize --all-targets
# 改本 crate 任何行为前：先在 specs/generated/shadow-sanitize.spec.md 补场景，再改代码。
# 七步法见仓库根 AGENTS.md（合同先于代码；第 4 步失败只许修码，不许改场景）。
agent-spec lifecycle --code . specs/generated/shadow-sanitize.spec.md   # 跨 crate 一律 --code .
```
