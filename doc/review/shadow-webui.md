# 审核报告：shadow-webui

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-20 |
| 审核方式 | 静态审查（逐行读 `lib.rs` + 三个资产文件 + 全仓调用点计数 + `shadow-server` 帧形状与路由对照 + `shadow-protocol`/`shadow-core` 回答契约对照；`addFiles` 上限失效已在 node 中逐字复刻复现） |
| crate 规模 | 182 LOC（`src/lib.rs` 182）+ 495 行资产（`app.js` 342 / `style.css` 126 / `index.html` 27） |
| 依赖位置 | 无内部依赖；被 `shadow-server`（`ServeState.assets` + 三个路由 + `/meta` 消费方）与 `shadow-cli`（`serve.rs:67` 装配）消费 |
| 合约 | 029（内建 Web UI 本体）+ 123（WS seq 会话级，重连语义）+ 181（图片上传）+ 189（AskUserQuestion 对话框）+ 205（minimal 剖面标记） |
| 需求追溯 | REQ-SHADOW-016；HLD §5（Web UI 选型，用户定案） |
| 审核范围 | `crates/shadow-webui/**` 全部源码与资产、`shadow-server/src/lib.rs` 的 `ServerFrame`/路由/`renumber`、`shadow-server/tests/serve.rs` 的 6 个 webui 相关测试、`shadow-core/src/tools/ask.rs:151-211`（`build_outcome`）、HLD §5、spec 029/123 |

## 结论

这是一个**形状对得上、但能力只兑现了一部分**的 crate。我把客户端与服务端的帧契约逐字核对过：`ServerFrame` 是 `#[serde(flatten)] Event` + `#[serde(rename = "type")] type_name`，所以帧上同时存在顶层 `type`（判别符镜像）与嵌套 `kind`（`EventKind` 内部标签对象），客户端 `event.type` 取判别符、`event.kind.*` 取载荷——**两边一致，不是 bug**。上传白名单在 `index.html` 的 `accept`、`app.js` 的正则、服务端 `UPLOAD_MEDIA_TYPES` 三处一致；`question_answer` 帧的四个字段与 `RawQuestionAnswer`（`deny_unknown_fields`）逐字匹配，且 `other_text: ""` 经 core 的 `build_outcome` trim 语义不会产生幽灵 annotation。XSS 面也守住了（资产零 `innerHTML`，由 crate 内测试钉死）。

**但 HLD §5 定案的「按 §2.3 事件协议渲染流式文本 / 工具卡片 / 状态」里，「工具卡片」没有实现**：客户端只显式处理 `text_delta` / `user_prompt` / `error` / `suspicious_content` / `tool_call`（且仅 `AskUserQuestion`）/ `tool_result`（且仅对话框开启时），**其余全部事件类型**——`turn_started`、`tool_call`（其他工具）、`tool_result`（无对话框）、`reasoning_delta`、`turn_usage`、`subagent_*`、`compaction`、`memory_updated`、`permission_*`——落进 `event.seq !== undefined` 的兜底分支，渲染成一行原始文本 `[N] type`。spec 029 的 webui 场景只钉了 `text_delta` 与资产存在性（`app.contains("/ws")`、`app.contains("user_input")`），所以 `agent-spec lifecycle` 全绿也看不出这个缺口。

另外 HLD §5 写的形态是「**单文件** `webui/index.html`（内联 CSS+JS，**ES modules**）」，实现是三文件 + 普通 IIFE（`(function(){...})()`），且 spec 123 的意图段已按 `app.js` 命名——属 HLD 未回填的漂移，不是实现擅自偏离，但两份"定案"仍互相矛盾。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| WU-1 | **P2** | HLD §5 定案的「工具卡片」渲染缺失：除 6 个类型外，全部事件落兜底分支渲染为 `[N] type` 原始行；spec 029 只钉 `text_delta` 故查不出 | `assets/app.js:196-221` |
| WU-2 | P3 | 客户端 4 张图片上限在批量选择/拖放时**失效**（同步长度检查 + 异步 `FileReader`）：实测一次拖 10 张全部入队、零提示 | `assets/app.js:262-286` |
| WU-3 | P3 | `WebAssets::embedded()` 文档写 `# Errors` 会返回 `MissingAsset`，签名却是 `-> Self`（结构上不可能失败）；`#[must_use]` 同属 Result 形态的照搬 | `src/lib.rs:26-32` |
| WU-4 | P3 | `Asset.path` 字段全仓零读取（server 只用 `mime`/`body`，查找键是 map key）——重复真源 + 死公开字段 | `src/lib.rs:12-21` |
| WU-5 | P3 | `openQuestionDialog` 对模型形状参数无守卫：`questions` 若为非数组真值则 `.forEach` 抛 TypeError，整个 `onmessage` 中断，对话框不渲染 | `assets/app.js:32-40` |
| WU-6 | P3 | 对话框 Submit/Decline 不检查 `ws.readyState`（composer 的 submit 检查了）→ 断线期间点击抛 `InvalidStateError`，且对话框不关闭 | `assets/app.js:103-119` |
| WU-7 | P3 | `.qdialog` 用 `var(--bg, #1e1e2e)`，而 `--bg` 全仓未定义 → 浅色主题下对话框恒为深色；`#attachments` 作为 row-flex 子项带 `margin-bottom`/`flex-wrap`，chips 挤进输入行 | `assets/style.css:116`、`:74-80` |
| WU-8 | P3 | crate 内零测试覆盖 `WebAssets::get` 的 `/index.html` 归一化与 `MissingAsset` 臂；spec 029 标 `层级: 单元` 的 `test_webui_asset_load_failure` 实际在 `shadow-server/tests/serve.rs`（集成层） | `src/lib.rs:64-72`；`specs/shadow-029-remote-server.spec.md` |
| WU-9 | P3 | 断线重连后 transcript 全丢：客户端只把状态改回 connected，服务端不回放历史，也没有任何面用会话级 seq 做续传 | `assets/app.js:222-227` |

## 详细发现

### WU-1（P2）HLD 定案的工具卡片渲染缺失，兜底分支吞掉整个事件面

客户端的事件分派（`app.js:196-221`）：

```js
if (event.type === "tool_call" && kind.tool_name === "AskUserQuestion") { ... }
else if (event.type === "tool_result" && questionDialog && kind.call_id === questionDialog.callId) { ... }
else if (event.type === "text_delta") { appendDelta(kind.text || ""); }
else if (event.type === "user_prompt") { closeAssistantBlock(); }
else if (event.type === "error") { ... }
else if (event.type === "suspicious_content") { ... }
else if (event.seq !== undefined) {
  appendEvent("info", "[" + event.seq + "] " + event.type);
  closeAssistantBlock();
}
```

最后那个 `else if (event.seq !== undefined)` 在 `ServerFrame` 形状下**恒真**（`seq` 是 envelope 的必填字段），所以它是「所有未列类型」的兜底。我按 `shadow-protocol/src/event.rs` 的变体表逐条比对，落进兜底的有：

| 事件类型 | 浏览器表现 |
| --- | --- |
| `tool_call`（非 AskUserQuestion） | `[42] tool_call` |
| `tool_result`（无对话框开启） | `[43] tool_result` |
| `reasoning_delta` | `[N] reasoning_delta`（且不参与 assistant 块） |
| `turn_started` / `turn_completed` | `[N] turn_started` / `[N] turn_completed` |
| `turn_usage` | `[N] turn_usage` |
| `subagent_start` / `subagent_stop` | `[N] subagent_start` |
| `compaction` / `memory_updated` / `permission_request` / … | 同上 |

HLD §5 的定案句是「直连 `ws://<addr>/ws`，按 §2.3 事件协议渲染**流式文本 / 工具卡片 / 状态**」——工具卡片是明确列出的三项之一，实现只有流式文本与连接状态（`conn-state` pill），工具卡零实现。同一节还有「Web UI 仅作远程查看/轻交互，完整能力以 CLI / SDK 为准」的定位，**这是我不把 WU-1 判 P1 的唯一理由**：定位句给了「轻交互」的余地。但「工具卡片」既然被写进定案，就应当要么实现、要么按 025 的纪律把它从 HLD 移除并记录修订——现状是定案与实现相左且无修订痕迹。

同节还有第二处漂移：「**单文件** `webui/index.html`（内联 CSS+JS，**ES modules**，无外部 CDN 依赖）」。实现是 `index.html` + `<link rel=stylesheet href=/style.css>` + `<script src=/app.js>`（非内联、非 ES modules、普通 IIFE），服务端为此多了两个路由（`server/lib.rs:110-111`）。这一处**有授权痕迹**（spec 123 的意图段写「WebUI 断线自动重连（app.js 指数退避）」，crate `CLAUDE.md` 也写「改 UI 直接改 `assets/` 三个文件」），属 HLD 未回填；两处漂移应一并回填 HLD §5。

**复现**：静态可判定（分派链的兜底条件恒真 + 变体表比对），无需运行。

### WU-2（P3）客户端图片上限在批量选择/拖放时失效

`addFiles`（`app.js:262-286`）：

```js
function addFiles(files) {
  Array.prototype.forEach.call(files, function (file) {
    if (pendingImages.length >= MAX_IMAGES) { appendEvent("notice", "at most " + MAX_IMAGES + " images per message"); return; }
    ...
    var reader = new FileReader();
    reader.onload = function () { ...; pendingImages.push({...}); renderAttachments(); };
    reader.readAsDataURL(file);
  });
}
```

长度检查是**同步**的，`pendingImages.push` 在 `reader.onload` 里**异步**发生。同一次 `forEach` 里 `pendingImages.length` 恒为进入时的值，所以「选 10 张」的每一次迭代都通过检查，10 个 `onload` 全部 push。

**复现**（node 中逐字复刻 `addFiles` + 桩 `FileReader`）：

```
MAX_IMAGES = 4
pendingImages after one 10-file batch = 10
notices = []
```

服务端 `validate_upload` 的 `UPLOAD_MAX_COUNT = 4` 会兜住（返回 `too many images: 10 attached, at most 4 per message` 错误帧），所以后果是**客户端提示缺失 + 整批提交被拒**，而不是越权上传。修法：把检查改到 `onload` 里（push 前再判一次并提示），或用一个同步的 `inFlight` 计数。

### WU-3（P3）`embedded()` 的文档描述了一条走不到的错误路径

```rust
    /// # Errors
    ///
    /// Returns [`WebUiError::MissingAsset`] only if the compile-time asset
    /// table is inconsistent (cannot happen with the static table below).
    #[must_use]
    pub fn embedded() -> Self {
```

签名 `-> Self`，无法返回 `WebUiError`；`# Errors` 段落（含 intra-doc link）是死文档，`#[must_use]` 亦是从 `Result<Self, _>` 形态照搬。真正的错误臂在 `get()`（`src/lib.rs:64-72`，文档正确）。这是"文档描述了一个不存在的契约"，与上一轮 AU-2（`_ => String::new()` 掩盖臂表失同步）同族但更轻。

### WU-4（P3）`Asset.path` 是零读取的重复真源

`Asset` 同时有 map key（`&'static str`）和 `pub path: &'static str`，两者在 `embedded()` 里逐字重复写两遍（`("/", Asset { path: "/", ... })`）。全仓 grep 的读取点只有两处：`asset.mime` 与 `asset.body`（`server/lib.rs:172-173`）；`Asset.path` 零读取。要么删字段（key 已是真源），要么让 `get()` 返回 `(key, asset)` 二者取一。仓库有「不留零调用公开 API」纪律（上一轮 AU-4/FL-2 同族）。

### WU-5（P3）对话框对模型形状参数无守卫

```js
openQuestionDialog(kind.call_id, (kind.arguments || {}).questions || []);
```

`arguments` 是模型产出的 JSON。若 `questions` 是**非数组真值**（对象、字符串、数字），`|| []` 不会兜住，`openQuestionDialog` 内的 `questions.forEach` 抛 `TypeError`；异常从 `ws.onmessage` 抛出，对话框不渲染、`appendEvent("info", "the assistant is asking you a question")` 也不执行（它在该调用之后），而用户看到的是一个"什么也没发生"的回合。缺 `Array.isArray(questions) ? questions : []` 与同级的 `q.options`/`opt.label` 守卫。

需要注意 AskUserQuestion 的载荷校验在 core（`QuestionPayload::validate`），而 `tool_call` 事件携带的是**模型原始 arguments**——校验发生在工具执行阶段，晚于事件发射，所以这条路径确实可达。

### WU-6（P3）对话框的发送不做连接态检查

composer 的 submit 有 `if ((!text && !pendingImages.length) || !ws || ws.readyState !== WebSocket.OPEN) { return; }`（`app.js:295`），而对话框的两个按钮直接 `ws.send(...)`（`app.js:104,112`）。`onclose` 只把状态改回 disconnected 并排重连，**不关闭 `questionDialog`**，所以断线窗口内点击 Submit 会抛 `InvalidStateError`，对话框留在屏幕上、答案丢失。修法：发送前同款 `readyState` 检查（失败则提示并把对话框保留到重连）。

### WU-7（P3）CSS 两处：未定义的 `--bg`、附件行的 flex 归属

- `style.css:116` `background: var(--bg, #1e1e2e);`——全仓（资产 + Rust + 文档）grep `--bg` 只有这一处，`:root` 只定义了 `color-scheme: light dark`，所以永远走 `#1e1e2e` 深色回退。`color-scheme: light dark` 下浅色系统的用户会看到一个深色对话框。
- `style.css:74-80`：`#composer { display: flex; gap: .5rem; }` 是**行**方向，`#attachments` 作为其子项被写成块级容器（`flex-wrap: wrap; margin-bottom: 6px`）。附件 chips 会挤在输入框同一行而不是独占一行；`margin-bottom` 也无效果。若要 chips 在上方，`#composer` 需要 `flex-wrap: wrap` + `#attachments { flex-basis: 100% }` 或把 `#attachments` 移出 composer。

### WU-8（P3）测试面：crate 内零覆盖 + spec 层级标注与实际不符

crate 内只有 `upload_dom_safety_tests`（2 个资产字符串断言，均已通过）。以下三条生产逻辑在 crate 内无测试：

1. `get()` 的 `/index.html` → `/` 归一化（`src/lib.rs:66`）；
2. `MissingAsset` 错误臂与 `path` 回填；
3. 三个资产的 MIME 值（`text/html; charset=utf-8` 等）——只在 `shadow-server` 的集成测试里被间接断言。

另：spec 029 的 `Web UI 资源加载失败` 场景标 `层级: 单元`，实际测试 `test_webui_asset_load_failure` 位于 `crates/shadow-server/tests/serve.rs:393`（集成层）。spec 的层级元数据与实际不符。

### WU-9（P3）重连后 transcript 清空

`ws.onclose` 只做 `setState("disconnected")` + 指数退避重连（`app.js:222-227`）；服务端 `ws_session` 不向新连接回放任何历史（我读了 `server/lib.rs:345-420` 的收帧循环，唯一的状态是会话级 seq 计数器）。于是：网络闪断 → 自动重连成功 → 状态灯变绿 → **但屏幕上此前所有内容都是空的**，用户视角是"对话被清空"，而服务端会话其实完好。

spec 123 的意图段提到「以 seq 做去重/排序/**断点续传**的消费方」，但实现里没有任何面消费 seq 做续传。这是"能力没接线"，不是形状错误；判 P3 是因为 spec 029/123 都没有把"重连回放"列为场景，且 HLD §5 给了"仅作远程查看"的定位。

## 通过的检查项

- **帧契约一致（重点核对）**：`ServerFrame` 的 `#[serde(flatten)] Event` + `#[serde(rename = "type")] type_name` 与客户端「顶层 `type` 判别符 + 嵌套 `kind` 载荷」的读法逐字对应；`tool_call.call_id` / `tool_result.call_id` / `text_delta.text` / `error.kind`+`error.message` / `suspicious_content.source`+`findings` 字段名全部正确。
- **上传白名单三处一致**：`index.html` 的 `accept="image/png,image/jpeg,image/gif,image/webp"`、`app.js` 的 `/^image\//`、服务端 `UPLOAD_MEDIA_TYPES`；服务端另有 base64 预检长度上限（`div_ceil(3)*4`）与解码后字节上限，客户端只做提示性拦截。
- **回答帧契约**：客户端发的 `{question, selected, other_selected, other_text}` 与 `RawQuestionAnswer`（`deny_unknown_fields`）字段名/类型逐字匹配；`other_text: ""` 与 `other_selected: false` 的组合经 `build_outcome` 的 `map_or("", str::trim)` 语义落空，不产生幽灵 annotation、不污染 answer。
- **XSS 面**：三个资产零 `innerHTML`（`test_app_js_renders_external_strings_text_only` 钉死），文件名/正文/事件文本一律 `textContent` 或 `createTextNode`；`test_app_js_mime_check_is_regex_test_call_form` 用状态机钉住「正则字面量不得当函数调用」这一历史上真出过的 TypeError 形态（该检测器我逐分支走过，对 `"//" + location.host`、`"https:"` 等含斜杠字面量不会误报）。
- **零构建纪律**：无 bundler / npm / 前端框架 / 外部 CDN；`Cargo.toml` 唯一依赖 `thiserror`；`lib.rs` 只有 `include_str!` 与一张静态表。
- **服务端路由面**：`/`、`/app.js`、`/style.css` 三路由与资产表一一对应；`/index.html` 与 `/` 同文档；`/meta`（205 的 minimal 标记来源）刻意不鉴权且只回 `startup_profile` 一个词，不泄会话内容；`/ws` 走 `ws_auth_middleware`。
- **代码纪律**：零 `unwrap()` / `todo!()` / `unimplemented!()` / `unsafe` / `#![allow]`；`WebUiError` 用 `thiserror` 且 item 级 allow 带 reason（`src/lib.rs:76-77`）。
- **验证**：`cargo test -p shadow-webui` **2 passed**；`cargo clippy -p shadow-webui --all-targets` **零警告**。

## 建议优先级

1. **WU-1**：先做决策——实现工具卡（至少 `tool_call`/`tool_result` 的一行摘要 + 三态状态符，与 TUI 131 的观感对齐）或修订 HLD §5 并把「工具卡片」移出定案。同时把「单文件/ES modules」一并回填为三文件形态，消除 HLD 与 spec 123 / crate CLAUDE.md 的矛盾。顺带给 spec 029 补一条覆盖工具帧渲染的资产契约场景（否则这类缺口下次仍然查不出）。
2. **WU-2 / WU-5 / WU-6**：三个客户端健壮性小修，合计改动量在 20 行内，且都能用资产字符串测试或 node 桩覆盖。
3. **WU-3 / WU-4**：`embedded()` 的假 `# Errors` + `Asset.path` 死字段，一次删干净。
4. **WU-7 / WU-8 / WU-9**：样式与测试面收尾；WU-9 若要修需在服务端加"连接时回放当前 turn 之后的事件"，属跨 crate 决策，建议单独立合约而不是在本 crate 里打补丁。
