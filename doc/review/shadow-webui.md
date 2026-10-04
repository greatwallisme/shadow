# 审核报告：shadow-webui（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前源码/资产 + 旧 finding 逐条复核 + server 对接面核对；未跑 cargo） |
| crate 规模 | 1041 LOC：`src/lib.rs` 306 + 资产 735（`assets/app.js` 557 / `assets/style.css` 151 / `assets/index.html` 27） |
| 依赖位置 | 无内部依赖（`Cargo.toml` 仅 `thiserror`）；被 `shadow-server`（`ServeState.assets` + `/`、`/app.js`、`/style.css`、`/meta` 路由）与 `shadow-cli`（`serve.rs:140` `WebAssets::embedded()`）消费 |
| 参照合约 | 029 / 123 / 181 / 189 / 205 / 231 |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性复核 + 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo/浏览器实测；未审 `shadow-server` driver 并发内部、SSH/rpc 图片输入面、TUI 对话框面 |

## 0. 结论摘要

旧报告写于 2026-09-20，其后 231 控制面大改（发送按钮四态、内联审批卡、`session_state` 摘要帧、`/meta` 标记）确实落地，本 crate 6 条资产字符串守卫也已补齐，控制面在客户端一侧**接线正确**。但**旧 9 条 finding 全部未闭环**：WU-1（工具卡片缺失）仍是 P2 未决——231 只加了控制面，HLD §5 定案的「工具卡片」依旧无实现，且 HLD 仍写「单文件 `webui/index.html`（内联 CSS+JS，ES modules）」与实际三文件 + IIFE 相左；WU-2..WU-8 逐条可复现（图片上限同步/异步竞态、`embedded()` 假 `# Errors`、`Asset.path` 死字段、`questions` 无守卫、对话框不检查 `readyState`、`--bg` 未定义、`get()` 零单元测试 + spec 029 层级标注错位）；WU-9 属**部分修复**（`session_state` 恢复了按钮态/挂起卡，但 transcript 仍不回放）。本轮另发现：231 把 `turn_completed`/`turn_started` 从兜底分支改为显式分支后**丢掉了 `closeAssistantBlock()`**（潜在跨回合文本合并回归，NU-1）；客户端 MIME 门比服务端白名单宽、无字节上限（NU-3）；提问对话框无 role/焦点/Escape 且断线不关闭（NU-2）；资源无缓存/压缩头（NU-8）。无 P1。

严重度定义：P1=合约违反/崩溃/数据错误且生产路径可达；P2=明确缺陷；P3=健壮性/合约-实现漂移/边界待定夺；P4=卫生。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| WU-1（旧，仍存在） | P2 | HLD §5 定案的「工具卡片」渲染缺失，除 11 个显式类型外全部事件落兜底成 `[N] type` 原始行 | `assets/app.js:436-438` |
| WU-2（旧，仍存在） | P3 | 图片上限同步检查 + 异步 push，批量拖放一次全入队 | `assets/app.js:478-497` |
| WU-3（旧，仍存在） | P3 | `embedded()` 文档写 `# Errors`/`MissingAsset`，签名 `-> Self` 走不到 | `src/lib.rs:26-35` |
| WU-4（旧，仍存在） | P3 | `Asset.path` 全仓零读取（server 只用 `mime`/`body`） | `src/lib.rs:12-21` |
| WU-5（旧，仍存在） | P3 | `openQuestionDialog` 对非数组 `questions` 直接 `forEach` 抛 TypeError | `assets/app.js:69,76,416` |
| WU-6（旧，仍存在） | P3 | 提问对话框 Submit/Decline 不检查 `ws.readyState`（composer 检查了） | `assets/app.js:149-167` |
| WU-7（旧，仍存在） | P3 | `var(--bg, #1e1e2e)` 的 `--bg` 全仓未定义；`#attachments` 挤在 `#composer` 行内 | `assets/style.css:116,73-90` |
| WU-8（旧，仍存在） | P3 | crate 零覆盖 `get()` 归一化/`MissingAsset`；spec 029 标「单元」的测试实为集成层 | `src/lib.rs:64-72`；`specs/shadow-029-remote-server.spec.md:70` |
| WU-9（旧，部分修复） | P3 | `session_state` 恢复控制面，但重连后 transcript 仍不回放 | `assets/app.js:442-452` |
| NU-1（新） | P3 | 231 后 `turn_completed` 不再关闭 assistant 块（潜在跨回合文本合并） | `assets/app.js:399-404` |
| NU-2（新） | P3 | 提问对话框无 `role`/焦点管理/Escape，断线不关闭 | `assets/app.js:65-168,442-452` |
| NU-3（新） | P3 | 客户端 MIME 门比服务端白名单宽且无字节上限，拖放后才被服务端拒 | `assets/app.js:484`；`index.html:20`；`server/src/lib.rs:280,287` |
| NU-4（新） | P4 | 错误帧不关闭提问对话框（spec 189 明列「作答错误帧关闭」） | `assets/app.js:429-430` |
| NU-5（新） | P4 | `FileReader` 无 `onerror`，读取失败静默丢弃 | `assets/app.js:488-495` |
| NU-6（新） | P4 | 审批卡 settle 后 `pending` class 未移除；重复 request 帧仍追加信息行 | `assets/app.js:190,261-267,405-408` |
| NU-7（新） | P4 | `#message` 只有 placeholder 无 label；`#conn-state` 非 live region；`.qdialog` 无 dialog 语义 | `index.html:13,19`；`assets/app.js:65-116` |
| NU-8（新） | P4 | 静态资源无 `Cache-Control`/压缩，只发 `Content-Type` | `server/src/lib.rs:190-196` |

## 1. 旧 finding 复核

| 旧编号 | 旧结论 | 当前状态 | 证据 |
| --- | --- | --- | --- |
| WU-1 | 工具卡片缺失，兜底吞整个事件面 | **仍存在** | `app.js:391-439` 仍只显式处理 `turn_started`/`turn_completed`/`permission_request`/`permission_granted`/`permission_denied`/`tool_call`(AskUserQuestion)/`tool_result`(对话框)/`text_delta`/`user_prompt`/`error`/`suspicious_content`；`event.rs:229-855` 的 MCP/TUI 变体（`tool_call_started`、`reasoning_delta`、`turn_usage`、`subagent_*`、`compaction`、`memory_*`、`permission_*`(非 ask)、`hook_failed` 等）无一有专门渲染，`else if (event.seq !== undefined)` 恒真 |
| WU-2 | 图片上限批量失效 | **仍存在** | `app.js:480` 同步 `pendingImages.length >= MAX_IMAGES` 检查，`app.js:492` 异步 `reader.onload` 里 push；同批迭代期间 `length` 不变 |
| WU-3 | `embedded()` 文档描述走不到的错误路径 | **仍存在** | `lib.rs:26-34` `# Errors` 段 + `lib.rs:35` `#[must_use]`，签名 `lib.rs:36` `pub fn embedded() -> Self` |
| WU-4 | `Asset.path` 零读取 | **仍存在** | `lib.rs:15,41,49,57` 声明/赋值；全仓读取点只有 `server/src/lib.rs:194` `asset.mime`、`:195` `asset.body`（`grep asset.path` 仅命中 doc 注释） |
| WU-5 | 对话框对模型形状无守卫 | **仍存在** | `app.js:416` `openQuestionDialog(kind.call_id, (kind.arguments || {}).questions || [])`；`app.js:69` `questions.forEach`、`:76` `q.options.forEach` 均无 `Array.isArray` 守卫；`session_state` 路径 `app.js:383` 仅做真值判断 |
| WU-6 | 对话框发送不检查连接态 | **仍存在** | `app.js:151` 与 `:160` 直接 `ws.send(...)`，无 `ws.readyState` 判断；对照 `app.js:532` composer 的 `ws.readyState !== WebSocket.OPEN` 检查 |
| WU-7 | 未定义 `--bg` + 附件行 flex 归属 | **仍存在** | `style.css:116` `background: var(--bg, #1e1e2e);`（全仓 `grep --bg` 仅此一处）；`style.css:73-78` `#composer { display:flex; gap }` 行方向，`style.css:85-90` `#attachments` 作为其子项写 `flex-wrap`/`margin-bottom` |
| WU-8 | crate 零覆盖 + spec 层级错位 | **仍存在** | `src/lib.rs:94-286` 仅 5 个资产字符串守卫（2+3），无 `get()`/`MissingAsset`/MIME 单测；`specs/shadow-029-remote-server.spec.md:70` `层级: 单元`，实际测试在 `crates/shadow-server/tests/serve.rs:535`（集成） |
| WU-9 | 重连后 transcript 全丢 | **部分修复** | `app.js:372-386` 新增 `session_state` 恢复按钮态/挂起审批卡/挂起提问对话框；但 `app.js:442-452` `ws.onclose` 仍只重连、服务端 `server/src/lib.rs:392-411` 摘要帧不含历史，`send_event`（`server/src/lib.rs:865`）只写单 socket，transcript 无回放/去重 |

## 2. 本轮新发现

### P1
无。

### P2
无（WU-1 为唯一 P2，已在旧 finding 表）。

### P3

**NU-1（P3）231 显式分支丢失 `closeAssistantBlock()`——潜在跨回合文本合并**
旧代码里 `turn_started`/`turn_completed` 落兜底分支，而兜底调用 `closeAssistantBlock()`（`app.js:438`）。231 把它们改成显式分支后不再关闭 assistant 块：

```js
} else if (event.type === "turn_completed") {
  turnRunning = false;
  stopPending = false;
  renderSendButton();
  expireApprovalCards();
  appendEvent("info", "[" + event.seq + "] " + event.type);
}
```

`app.js:399-404`。当前之所以未显形，是因为每回合前必有 `user_prompt`（`app.js:426-428` 关闭块）；一旦出现不经 `user_prompt` 的回合（或将来新增的回合触发源），上一回合的 `text_delta` 会与新回合合并进同一 DOM 节点。**修法**：`turn_completed` 分支补 `closeAssistantBlock();`；`turn_started` 亦建议对称补上。

**NU-2（P3）提问对话框缺语义、焦点与生命周期**
`openQuestionDialog`（`app.js:65-168`）把 `.qdialog`（`app.js:67-68`）直接 `document.body.appendChild`（`:116`），全程无 `role="dialog"`/`aria-modal`/`tabindex`，无打开时聚焦、无 Escape 关闭、无焦点陷阱；`ws.onclose`（`app.js:442-452`）只 `expireApprovalCards()`，**不** `closeQuestionDialog()`，断线后对话框悬留，用户在新 socket 上点 Submit 会把答案发给已 Declined 的 park（服务端回错误帧）。**修法**：加 `role="dialog"` + `aria-modal` + 打开即 `focus()` 首个选项、Escape 走 Decline；`onclose` 里 `closeQuestionDialog()`。

**NU-3（P3）客户端图片门比服务端白名单宽，且无字节上限**
客户端 `app.js:484` 用 `/^image\//.test(file.type || "")`，服务端 `server/src/lib.rs:287` 只收 `["image/png","image/jpeg","image/gif","image/webp"]`；`index.html:20` 的 `accept` 只约束文件选择器，**拖放路径**（`app.js:509-514`）完全绕过。于是拖入一张 `image/bmp`：客户端通过、显示 chip，提交后由 `validate_upload`（`server/src/lib.rs:302`）拒绝为错误帧。客户端也**无** `UPLOAD_MAX_BYTES`（`server/src/lib.rs:280`）对应的体积预检，大图会在浏览器内 base64 编码后整包发出再被拒。**修法**：客户端以允许列表（4 种）替代 `/^image\//`，`addFiles` 里加 `file.size` 上限预检与提示。

### P4

**NU-4（P4）错误帧不关闭提问对话框**
spec 189 明写「对话框随对应回合的 ToolResult 帧或**作答错误帧**关闭（多标签页不留陈旧对话框）」（`specs/shadow-189-askuserquestion-tool.spec.md:26`），但 `app.js:429-430` 的 `error` 分支只 `appendEvent`，不 `closeQuestionDialog()`。可达性取决于错误帧路由到哪个连接（服务端 `send_event` 只写提交连接，`server/src/lib.rs:865`），**本页提交路径已本地关闭**，故实际影响低——属契约-实现漂移，标记「待核实可达性」。**修法**：`error` 且 `kind.kind === "question"` 时关闭对话框。

**NU-5（P4）`FileReader` 无错误处理**
`app.js:488-495` 只设 `reader.onload`，无 `reader.onerror`；读取失败的图片静默消失，用户无感。**修法**：补 `reader.onerror` 提示。

**NU-6（P4）审批卡残留 `pending` class 与重复信息行**
`openApprovalCard` 建的卡片 class 为 `"approval-card pending"`（`app.js:190`），`settleApprovalCard`（`app.js:261-267`）只改 `status` 的 class，不移除卡片上的 `pending`（CSS 未定义该 class，暂无视觉影响，属卫生）。另 `app.js:405-408`：当已有未决卡时 `openApprovalCard` 早返（`:182-188`），但 `appendEvent("info","waiting for your approval: ...")` 仍照发，第二次 request 会留下重复信息行。**修法**：settle 时 `entry.root.classList.remove("pending")`；信息行改在 `openApprovalCard` 返回是否新建后再发。

**NU-7（P4）无障碍/语义缺口**
`index.html:19` 的 `#message` 仅有 `placeholder`、无可访问名称；`index.html:13` 的 `#conn-state` 非 live region，连接状态变化不被读屏播报；`.qdialog`（见 NU-2）无 dialog 语义。**修法**：`#message` 加 `aria-label`；`#conn-state` 加 `role="status"`。

**NU-8（P4）静态资源无缓存与压缩**
`asset_response`（`server/src/lib.rs:190-196`）只设 `Content-Type`，无 `Cache-Control`/`ETag`，也未挂压缩层（`router` `server/src/lib.rs:123-140` 无 `CompressionLayer`）。`app.js` 557 行、`style.css` 151 行每次加载全文重传。**修法**：资源由 `include_str!` 编译期内嵌，可为每份内容算 ETag/带内容 hash 的缓存头；挂 `tower_http::compression::CompressionLayer`。

## 3. 性能优化建议

1. **流式渲染强制回流**：`appendDelta`（`app.js:335`）与 `appendEvent`（`app.js:322`）、`openApprovalCard`（`app.js:224`）在每个 delta/事件后同步写 `transcript.scrollTop = transcript.scrollHeight`，每次都触发强制布局。高频 `text_delta` 下这是最热路径。建议用 `requestAnimationFrame` 合并滚动（一个待处理标志 + 帧末统一 `scrollTop`），delta 路径只做 `appendChild`。
2. **未识别事件逐条建 DOM**：兜底分支（`app.js:436-438`）对 `reasoning_delta`、`stream_retried`、`turn_usage`、`subagent_*` 等每条建一个节点并回流。建议对非关键类型聚合（如按类型累加计数）或默认不渲染，仅提供 debug 视窗；`text_delta` 已有合块，可作为参考模型（`app.js:327-336`）。
3. **静态资源传输**：见 NU-8。`include_str!` 内容在构建期固定，可给 `/app.js`、`/style.css` 设长 `max-age` + 内容 ETag，并启用 gzip/brotli；这是 `shadow serve` 页面加载的关键路径（`server/src/lib.rs:190-201`）。
4. **`trimTranscript` 逐条删除**：`app.js:310-314` 每次 append 都 `while` 单个 `removeChild`；在 500 节点上限下通常只删 1 个，成本可忽略，但可与 rAF 批处理合并，避免在每 delta 路径上触碰 children 长度。
5. **附件重建**：`renderAttachments`（`app.js:458-476`）每次 `textContent = ""` 全量重建，4 张上限下影响极小，保持现状即可。

## 4. 易用性优化建议

1. **无早期校验反馈**（NU-3）：客户端放行 `image/bmp` 或超限大图，用户要等提交后从服务端错误帧才知道被拒。把允许列表与体积上限前置到 `addFiles`（`app.js:478-497`），就地提示。
2. **未知事件可读性**（NU-1 同源）：`[42] tool_call`、`[43] turn_usage` 对用户无意义（`app.js:437`）。至少给常见类型友好摘要（工具名、usage 数字），或把原始行收进默认折叠的 debug 面板。
3. **断线状态不可感知**：`#conn-state` 非 live region（NU-7）；重连（`app.js:450-451`）期间也无「重连中/第 N 次」文案，用户看到 disable 的 Send 却不知原因。建议状态 pill 文案细化 + `aria-live`。
4. **对话框键盘与关闭**（NU-2）：无 Escape、无焦点管理，键盘用户需 Tab 遍历整页；Submit 前也不校验「是否每问都答」（`collectAnswers` 见未答即跳过，`app.js:137`），建议未答项就地高亮。
5. **错误文案**（`app.js:430`）：`error` 帧渲染为 `kind + ": " + message`，无恢复建议。可对 `busy`/`invalid_prompt`/`question` 等分类给出「可重试/需修正」提示。
6. **重连接续**（WU-9）：重连后屏幕空白，用户误以为会话被清空。短期可在 UI 顶部提示「已重连，历史不再回放」，长期见 §7。

## 5. 稳定性优化建议

1. **对话框发送无连接保护**（WU-6）：`app.js:151,160` 直发 `ws.send`，断线窗口内点击抛 `InvalidStateError` 且对话框不关闭。补 `ws.readyState !== WebSocket.OPEN` 判断（失败保留对话框待重连）。
2. **对话框形状无守卫**（WU-5）：`questions`/`options` 非数组时 `forEach` 抛异常，中断整个 `onmessage`，对话框与提示行都不渲染。补 `Array.isArray(questions) ? questions : []` 与 `q.options`/`opt.label` 守卫（`app.js:69,76`）。
3. **断线不清理对话框**（NU-2）：`onclose` 应关闭提问对话框；否则陈旧对话框在新 socket 上提交，换来一个必然失败的 `question` 错误帧。
4. **文件读取无失败臂**（NU-5）：补 `reader.onerror`，并对超限文件在读取前拒绝，避免把整个大文件读入内存做 base64。
5. **退避在成功即归零**（`app.js:358`）：`ws.onopen` 把 `reconnectDelayMs` 重置为 1000，服务端「接受后立即断开」的抖动场景会以 1s 无限重连。建议仅在连接稳定一段时间后才归零，或给重连次数上限/告警。
6. **裁剪可吞挂起卡**：`trimTranscript`（`app.js:310-314`）可能移除仍在 `pendingApproval` 中的审批卡 DOM；`settleApprovalCard`（`:261-267`）随后操作的是已分离节点，用户看不到结算翻转。建议对含 `pendingApproval`/`questionDialog` 的节点免裁剪。
7. **发送失败无处理**：全 crate 无 `ws.onerror`，`ws.send` 在 half-closed socket 上静默丢弃。可保留待发队列或在 `onclose` 统一提示。
8. **`stopPending` 可能挂死**：`app.js:44-49` 仅在 `turn_started`/`turn_completed`/`session_state` 复位；若取消后 `turn_completed` 丢失（且不再重连），按钮停在 `Stop…` 禁用态。

## 6. 通过的检查项

- **帧契约一致（核对通过）**：`ServerFrame` 为 `#[serde(flatten)] Event` + `#[serde(rename = "type")] type_name`（`server/src/lib.rs:338-350`），与客户端「顶层 `type` 判别符 + 嵌套 `kind` 载荷」读法（`app.js:388-390`）逐字对应；`text_delta.text`、`error.kind`/`message`（`app.js:425,430`；`event.rs:484`）、`permission_request.{tool,permission_kind,text,decision}`、`tool_call.arguments`、`tool_result.call_id`、`suspicious_content.{source,findings}` 字段名全部正确。
- **`session_state` 控制面契约（231）**：服务端摘要帧字段（`server/src/lib.rs:393-411`）与客户端消费（`app.js:372-386`）字段名一致；`pending_question.questions` 由已校验的 `QuestionPayload::questions`（`question.rs:65,74` 的 `multiSelect` 重命名）序列化，与客户端 `q.multiSelect`/`q.question`/`q.options` 读取匹配。
- **回答帧契约**：客户端发的 `{question, selected, other_selected, other_text}`（`app.js:138-143`）与 `RawQuestionAnswer`（`question.rs:96-116`，`deny_unknown_fields`）逐字匹配；答案组装全部交服务端 core `build_outcome`，客户端不旁路自建文案（单源纪律守住）。
- **上传白名单（服务端）**：`index.html:20` `accept` 与服务端 `UPLOAD_MEDIA_TYPES`（`server/src/lib.rs:287`）一致；服务端另有 `UPLOAD_MAX_BYTES`（`:280`）与 `UPLOAD_MAX_COUNT`（`:283`）兜底。客户端更宽的问题已单列 NU-3。
- **XSS 面**：三份资产零 `innerHTML`，外源字符串一律 `textContent`/`createTextNode`；由 `lib.rs:124`、`lib.rs:278` 两条测试钉死。
- **代码纪律**：`src/lib.rs` 全文件零 `unwrap()` / `todo!()` / `unimplemented!()` / `unsafe` / 文件级 `#![allow]`/`#![expect]`（grep 仅命中注释与测试断言字符串）；`WebUiError` 用 `thiserror`（`lib.rs:85-92`）。
- **零构建纪律**：`Cargo.toml` 唯一依赖 `thiserror`，无 bundler/npm/CDN；`lib.rs` 仅 `include_str!` + 静态 `BTreeMap`。
- **服务端路由面**：`/`、`/app.js`、`/style.css` 三路由与资产表一一对应（`server/src/lib.rs:132-133`、`lib.rs:37-62`）；`/index.html` 经 `get()` 归一化到 `/`（`lib.rs:77`）；`/meta` 不鉴权且只回 `startup_profile`（`server/src/lib.rs:175-179`）不泄会话内容；`/ws` 走 `ws_auth_middleware`（`server/src/lib.rs:127-131`）。
- **crate 内测试**：5 条资产字符串守卫均针对 `include_str!` 的真源（`lib.rs:94-286`），231 场景（`specs/shadow-231-serve-ws-control-face.spec.md:201-229`）有对应钉点。

## 7. 建议优先级

1. **WU-1 + HLD 回填**：决定「工具卡片」是补实现还是按修订纪律移出 HLD §5，同时把「单文件 `webui/index.html`（内联 CSS+JS，ES modules）」回填为实际三文件 + IIFE，并给 spec 029 补一条工具帧渲染的资产契约场景。
2. **NU-1**：`turn_completed`/`turn_started` 分支补 `closeAssistantBlock()`（一行级回归修复）。
3. **WU-2 + NU-3 + NU-5**：上传门与上限一致化（允许列表、体积预检、`onerror`），20 行内且可资产字符串测试覆盖。
4. **WU-5 + NU-2 + 稳定性 1/3**：提问对话框的 `Array.isArray`/`readyState`/断线关闭/role+焦点守卫，一处集中修。
5. **WU-3 + WU-4**：删 `embedded()` 的假 `# Errors` 与 `#[must_use]` 照搬；`Asset.path` 与 map key 二选一，消除重复真源。
6. **WU-7 + NU-7 + NU-4**：CSS 两处（`--bg`、附件行 flex 归属）与无障碍/错误帧关闭收尾。
7. **WU-8**：补 `get()` 归一化与 `MissingAsset` 的 crate 内单元测试；把 spec 029「Web UI 资源加载失败」的 `层级` 归位为集成。
8. **WU-9 + NU-8 + 稳定性 5**：transcript 回放属跨 crate 决策（建议单独立合约），与资源缓存头、重连退避独立推进。
9. **AU/NU-6 + 稳定性 6/7/8**：`pending` class、信息行去重、裁剪免吞挂起卡、`onerror`/`stopPending` 长尾。

## 8. 设计与实现差距（2026-10-04 补审）

**一句话结论**：HLD §5 的「零构建 Vanilla JS + WebSocket / `include_str!` 内嵌 / 直连 `/ws` / 无外部 CDN / 无 node 构建链」全部落地，231 控制面行为也已按合约接线；差距是 HLD §5 的三项**选型措辞与实现不符**（「单文件 `index.html`（内联 CSS+JS）」→ 实际三文件分文件、`ES modules` → 实际 IIFE + `<script src>`）与 HLD §5「渲染流式文本/**工具卡片**/状态」中**工具卡片至今未实现**（WU-1，唯一 P2）；另有 HLD §5「仅作远程查看/轻交互」定位与 231 扩展成完整控制面之间的措辞漂移。

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据(file:line) |
| --- | --- | --- | --- | --- |
| HLD §5（hld.md:178） | 单文件 `webui/index.html`（内联 CSS+JS） | 实际为三文件 `assets/index.html` + `assets/app.js` + `assets/style.css`，各自 `include_str!` | 文档未回改 | `crates/shadow-webui/src/lib.rs:37-62`；`crates/shadow-webui/assets/index.html:7,25` |
| HLD §5（hld.md:178） | ES modules | `app.js` 为 IIFE（`(function(){...})()`），经普通 `<script src="/app.js">` 加载，非 `type="module"` | 文档未回改 | `crates/shadow-webui/assets/app.js:4`；`crates/shadow-webui/assets/index.html:25` |
| HLD §5（hld.md:178） | 经 `include_str!` 嵌入 shadow-server 二进制 | `shadow-webui` 用三处 `include_str!` 静态表，`shadow-server` 经 `WebAssets::embedded()` 消费 | 一致 | `crates/shadow-webui/src/lib.rs:42,50,58`；`crates/shadow-cli/src/serve.rs:140` |
| HLD §5（hld.md:179） | 直连 `ws://<addr>/ws`，按 §2.3 事件协议渲染 | 客户端以 `location.host` + `/ws` 构造 URL，消费顶层 `type` + `kind` 事件形状 | 一致 | `crates/shadow-webui/assets/app.js:349-354, 388-390` |
| HLD §5（hld.md:178,180） | 无外部 CDN 依赖 / 无 node 构建链 | `index.html` 无外链（仅本地 `/style.css`、`/app.js`）；`Cargo.toml` 唯一依赖 `thiserror` | 一致 | `crates/shadow-webui/assets/index.html:7,25`；`crates/shadow-webui/Cargo.toml` |
| HLD §5（hld.md:179） | 渲染流式文本 / **工具卡片** / 状态 | 流式文本（`text_delta`→`appendDelta`）与连接状态（`conn-state`）实现；**通用工具卡片未实现**——普通 `tool_call`（非 AskUserQuestion）落兜底 `[N] tool_call` 原始行，`tool_result` 仅用于关闭提问对话框 | 未实现 | `crates/shadow-webui/assets/app.js:391-439`（尤其 `:436-438` 兜底） |
| HLD §5（hld.md:181） | 「Web UI 仅作远程查看/轻交互，完整能力以 CLI / SDK 为准」 | 231 把 WebUI 扩为完整控制面（发送/停止、审批 Allow/Deny、提问作答、steer），超出「轻交互」 | 偏离（HLD 未回改）/ 与 231 一致 | `specs/shadow-231-serve-ws-control-face.spec.md:60-72`；`crates/shadow-webui/assets/app.js:36-168` |
| 231 已定决策（spec:60-65） | 发送按钮两态/（前稿）→ 用户批准四态；`permission_request`(ask) 触发审批对话框，Allow/Deny 发 `approval` 帧 | 实现为同一 `<button type=submit>` 原地四态（Send/Stop/Stop…/禁用）+ 对话流内联审批卡 | 一致 | `crates/shadow-webui/assets/app.js:36-168`；`crates/shadow-webui/src/lib.rs:197-281`（资产守卫） |
| 231 已定决策（spec:66-72） | `session_state` 摘要帧恢复按钮态、重建 pending 审批卡、重开提问对话框 | 客户端消费 `turn_in_flight`/`pending_approval`/`pending_question` 并恢复三面 | 一致 | `crates/shadow-webui/assets/app.js:372-386`；`crates/shadow-webui/src/lib.rs:283-305` |
| 029 已定决策（spec:23）/WU-9 | 「浏览器面以资产契约钉住」 | 6 条资产字符串守卫针对 `include_str!` 真源；但重连后 transcript 不回放（WU-9 部分修复）、`get()` 归一化/`MissingAsset` 无 crate 内单测 | 部分实现 | `crates/shadow-webui/src/lib.rs:94-305`；`crates/shadow-webui/assets/app.js:442-452`；`specs/shadow-029-remote-server.spec.md:70` |

**明确 deferred / excluded（非差距）**

| 项 | 设计出处 | 定性 |
| --- | --- | --- |
| WebUI 完整能力对标 CLI/SDK | HLD §5（hld.md:181） | 定位声明；231 已把控制面扩展成合约行为，属设计演进，非缺陷 |
| 无头浏览器端到端测试 | 029 修订注（specs/shadow-029…:23） | v1 明示不在范围，浏览器面以资产契约钉住，非差距 |
| 前端构建工具 / npm / 框架 / 外部 CDN | 231 Forbidden（specs/shadow-231…:97） | 硬约束，实现零命中（`Cargo.toml` 仅 `thiserror`），非差距 |
| `WebUI 页面功能扩展（资源托管不变）` 以外的服务侧前端改造 | 162 排除范围（specs/shadow-162…:126,267） | 明示排除，非差距 |
