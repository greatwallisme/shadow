# shadow-webui — 内嵌 Web UI 资产（029）

零构建 Vanilla JS（HLD §5 定案）：浏览器客户端是纯 HTML/JS/CSS，**无 bundler、无构建步骤、无框架**。

## 结构

- `assets/` 下的文件**源文件即产物**；`lib.rs` 编译期内嵌进 `shadow` 二进制，由
  `shadow-server` 消费。加载顺序 = 依赖顺序（见 `index.html`）：
  - `model.js` — 时间线模型（`turns → blocks`，**纯数据，零 DOM**）
  - `markdown.js` — markdown → DOM（GFM 子集，**安全边界：禁 `innerHTML`、链接协议白名单**）
  - `sessions.js` — 会话侧栏 + 历史取数（**唯一 fetch 位点，因此唯一 token 位点**）
  - `render.js` — 模型 → DOM 的**键控对账**（`data-turn-id` / `data-block-id`），滚动跟随意图
  - `density.js` — 四档细节（`#transcript[data-mode]` 一个属性 + CSS；切档位保滚动锚点）
  - `rail.js` — 右栏三面板（改动 = 前端从工具参数算 diff；文件 = `/api/workspace/tree`
    目录树 + 本会话改动叠加：有改动的文件累计 `+N −M` 且可定位，目录行只负责展开；输出 = 只读）
  - `i18n.js` + `i18n-tables.js` — 文案查表（后者由 `scripts/i18n-tables.py` 从
    `i18n/{zh,en}.json` 生成，**不要手改**；守卫是双向的）
  - `theme.js` — 主题解析：`system|light|dark` → 一个 scheme；**同时**写
    `html[data-theme]` 与 `colorScheme`（只写前者会让原生滚动条/radio 跟随 OS，而页面的令牌
    还是浅色——实测过）；`system` 监听 `prefers-color-scheme` 的变化
  - `layout.js` — 三栏状态：侧栏开/收（收起是 56px 图标栏，不是 `display:none`）、右栏开/关、
    右栏拖拽宽度（300–560）；读者的显式选择写 `localStorage` 并把 `data-pinned` 钉在侧栏上，
    媒体查询只供应「默认」
  - `settings.js` — 设置对话框：三条关闭路径（×、遮罩、Escape）+ 焦点陷阱 + 焦点回到齿轮；
    只反映和转发三个真源（主题/布局/档位），不自己存状态
  - `app.js` — WS 接线 + 控制面（发送/停止、提问对话框、审批、历史回放与补齐、上下文环、
    新会话、语言切换重渲染、debug 抽屉）
  - `style.css` — 令牌与组件样式（`lib.rs` 在加载时把字体 URL 换成带内容哈希的形式）
  - `index.html` — 骨架；空态与 `#approval-slot` 在文档里而不是脚本里
  - `favicon.svg` — 内嵌图标（`/favicon.ico` 与 `/favicon.svg` 双路由，避免每次加载一条 404）
  - `font-core.woff2` / `font-cjk.woff2` — 内嵌 CJK 子集（二进制，`include_bytes!`），由
    `scripts/font-subset.sh` 生成；附 `OFL.txt` 与 `NOTICE`
- **资产类型是字节**（`Asset::body: Cow<'static, [u8]>`），文本面走 `Asset::text()`；字体是二进制，
  一条资产表同时容纳两者。新增资产要改**两处**：资产表与 `shadow-server` 的 `/router` 显式路径表
  （漏了会 404，实测过一次）
- 调试面板（REQ-SHADOW-DEBUG）：右侧抽屉 + 遮罩，连 `/ws/debug`，行数上限 `MAX_DEBUG_ROWS`
  并裁剪；`debug_gap`（带 drop 计数）与 `debug_unavailable` 两种控制帧都渲染。入口**只在
  `/meta` 报告 `debug_level` 为 `trace`/`verbose` 时存在**（`silent`/`off` 下通道本来就不发任何行，
  一个只能显示「没有内容」的控件在每个不调试的会话里都是噪音）；关闭路径三条：×、遮罩、Escape
- **协议噪音不进正文**：未消费的事件走 `traceEvent()` 进调试抽屉（或直接丢弃），绝不
  `pushNotice("[seq] type")` 到时间线——设计规格 P1-3 明令，实测它会把 `[1847] bash failed`
  塞进对话
- **回合折叠是读者动作**：回合头是 `<button aria-expanded>`，点击只切换**该回合**；档位只决定
  「默认折谁」和「工具体/推理体默认开不开」。折叠态必须有摘要（助手首行或步骤数），
  没有 usage 的回合也必须保留复制/重试
- **四档必须两两可测区分**：精简（全折，无摘要文字但给步骤数）、标准（除最新外折，带摘要）、
  详细（只折最近 3 个之外，工具体默认展开）、全部（不折，推理展开）。CDP 用
  （可见回合体数, 展开工具体数, 摘要数）三元组判定

## 边界

- 禁止引入任何构建工具链 / npm 依赖 / 前端框架——改 UI 直接改 `assets/` 下的文件，
  新增资产必须同步 `lib.rs` 的资产表（`include_str!` + MIME + 缓存姿态）与 `index.html`
  的引用（带 `?v=` 内容哈希，`test_embedded_index_references_versioned_subresources` 会强制）
- **子代理的载荷不进主时间线**：child origin（`origin.subagent_id`）的文本/工具调用是
  live-only、从不落盘，所以在 `handleEvent` 的**第一段**就过滤掉，只在子代理行上计数；
  渲染它们会让同一段历史在实时与回放里是两种样子
- **文案只从语言表来**：任何脚本里出现 UI 句子（中文或成句英文）都是缺陷，
  `test_asset_scripts_have_no_inline_ui_strings` 会扫全部脚本；工具标识名与 JSON 字段名例外。
  错误**分类**翻译，错误**原文**透传
- **控制面状态不得持有 DOM 节点句柄**：挂起审批/提问/工具卡的存活由数据判定，节点被裁掉
  不等于状态消失（旧形态曾让长回合静默吞掉下一次审批）
- 客户端消费 WS 事件流并承载**控制面行为**（合约 231，视觉形态以用户批准的
  `.planning/2026-10-02-serve-ws-control-face/ui-design.md` 为准）：
  - 发送按钮四态：idle=`Send`（提交）/ running=`Stop`（发 `cancel` 帧，输入框仍可
    打字=steer）/ stopping=`Stop…` 禁用（防连点）/ 断线禁用；状态骑 `turn_started`
    / `turn_completed`，同一 `<button type=submit>` 原地转化（用户定夺形态）
  - 审批=对话流内联卡片（非弹窗）：`permission_request`(decision=ask) 触发，No/Yes
    发 `approval` 帧，裁决帧或回合终态翻转为 allowed/denied（卡片留存，审计观感；
    sent/settled 分离——本页自答的卡片由裁决帧结算，未决卡随断线结算 denied，
    stale 项不阻塞重连后的新卡渲染）
  - `session_state` 摘要帧（连接建立先发）：恢复按钮态、重建挂起审批卡、重开提问对话框
  - 提交语义注意：运行中回车提交=steer 注入（在下一 provider 请求前生效；单请求
    回合无注入点，插话落下一回合）

## 验证

```bash
cargo test -p shadow-webui                                    # 含真浏览器 markdown/投影见证
cargo test -p shadow-server --test webui_e2e                  # 设置/主题/语言/栏位/折叠/补全/debug 的 CDP 见证
cargo clippy -p shadow-webui --all-targets
bash scripts/font-subset.sh                                   # 重新生成字体子集（需 uv fonttools+brotli）
# 改本 crate 任何行为前：先在 specs/generated/shadow-webui.spec.md 补场景，再改代码。
# 七步法见仓库根 AGENTS.md（合同先于代码；第 4 步失败只许修码，不许改场景）。
agent-spec lifecycle --code . specs/generated/shadow-webui.spec.md   # 跨 crate 一律 --code .
cargo clippy -p shadow-webui --all-targets
```
