# PRD 非 v1 内容盘点

日期：2026-09-12。依据：`doc/prd.md`（HEAD=16660f2 时点原文，行号可定位）。目的：回答「PRD 除 v1（M1–M4，34 合约）之外还有哪些内容、各自现状」。结论先行：非 v1 内容共 **12 项仍开放 + 2 项已被实现消耗 + 4 类明确不做 + 1 笔 PRD 治理欠账**。

## 一、已被实现消耗的 roadmap 项（勾销）

| 项 | PRD 出处 | 兑现记录 |
| --- | --- | --- |
| 并行子代理扇出 | §1.3:55（「v1 只做嵌套」）、§6.1/Q17:1016、§15.1:951 | 合约 187/188（08f43fd / 86c4f3f，2026-09-08），后续 44 条评审 findings 修复全闭环（41e7444，2026-09-09） |
| web_search / web_fetch | §6.7.1:351（标 M2） | 合约 156（29dc9a4）/ 157（a1b57be + 修复 27640d7，2026-08-30 闭环） |

注：PRD 文本未随实现回改——§15.1:951 roadmap 行仍列「并行子代理扇出」、§1.3:55 仍写「v1 只做嵌套」。是否原地修订 PRD 属文档治理决定，本盘点只登记不动文。

## 二、仍开放的 roadmap / M2+ 项（12 项）

| # | 项 | PRD 出处 | 现状（代码核实） |
| --- | --- | --- | --- |
| 1 | IDE 集成（app-server JSON-RPC，对齐 codex） | §10.2:760、§15.1:951 | 零实现 |
| 2 | 反向穿透轻量 agent（内网/NAT 穿透，企业场景） | §10.3:766、Q11:1010 | 零实现；v1 覆盖=内建 SSH 远端零安装（030） |
| 3 | 原生移动 App | §10.2:761、Q18:1017 | 零实现；v1 覆盖=手机/平板浏览器直连 Web UI |
| 4 | SSO / RBAC / 集中策略 / 审计 dashboard | §10.4:771、Q12:1011 | 零实现；v1 覆盖=本地 token 认证 + 基础审计（031/165 双入口） |
| 5 | Git 集成 | §1.3:54、§15.1:951 | 零实现 |
| 6 | 插件 marketplace 分发 | §8.6:701、§15.1:951 | 现状=项目级 + 全局两级发现（合约 164/171 已接线）；marketplace 第三级零实现 |
| 7 | L10n（中文 UI） | §6.1:279、REQ 语句:1222 | 现状=英文 UI |
| 8 | macOS / Windows 沙箱强化（seatbelt 等） | §13.2:818 | 现状=沙箱 v1 仅 Linux（合约 032） |
| 9a | OAuth 订阅类 provider（Claude Pro/Max、ChatGPT、GitHub Copilot、xAI、OpenRouter；token 自动刷新 + keyring） | §7.9:624 | 零实现（全仓无 oauth/keyring） |
| 9b | 自定义 provider 扩展（Lua `registerProvider`：代理路由/自托管端点/OAuth-SSO/自定义流式 API） | §7.9:625 | 零实现 |
| 9c | 网络代理（corporate proxy / API gateway，对齐 codex network proxy） | §7.9:627 | 零实现（provider 层无 proxy 配置；代码中 proxy 字样仅超时注释） |
| 10 | SDK Python / TypeScript | §11.4:800 | 社区主导模式，官方不实现；官方提供物=协议规范（`docs/protocol/protocol.md` 已有）+ conformance 套件（Rust 侧已有 `shadow-sdk/src/conformance.rs`） |
| 11 | Hooks 扩展事件两批 | §6.9.1:450-451 | M2+ 批 5 事件已兑现：229 兑现 4 件（notification/task_created/task_completed/file_changed）、230 兑现 `cwd_changed`（随 `/cd` 原语）；roadmap 批 7 事件（worktree_create/worktree_remove/setup/teammate_idle/elicitation/elicitation_result/instructions_loaded）未实现（保持 roadmap） |
| 12 | 全 provider Thinking 对齐 | §6.10:507 | 现状=v1 仅 DeepSeek 按 provider 能力（无显式 thinking 参数则忽略）；其余 provider 未对齐 |

## 三、明确不做（排除项）

| 项 | PRD 出处 | 性质 |
| --- | --- | --- |
| 向量记忆召回（embedding/向量库/语义检索） | §1.3:53、§8.5:688、§15.1:955 | 硬约束，**连 roadmap 也不考虑** |
| SQLite / 嵌入式数据库 | §1.3 | 硬约束（会话存储纯文件 JSONL） |
| 本地模型（Ollama/llama.cpp 等） | §1.3 | 硬约束 |
| OpenAI Responses API（`/v1/responses`） | §1.3 | 当前排除，**可按需重议**（唯一留重议口的排除项） |

## 四、PRD 治理欠账（顺带暴露，非 roadmap 项）

- **Q29**（成功度量 / 路线图视界 / 构建资源）：§17:986 标 **deferred**，原文要求「须在 M1 结束前关闭；成功度量需含数据来源/采集方式」。M1 早已结束（全部四里程碑完成），该条至今未关闭，属 PRD 治理欠账，需用户定夺（补记或正式关闭）。

## 五、既定优先序与下一步建议

用户 roadmap 优先序（2026-08-20 定）：web_search/web_fetch（已完成）→ **IDE 集成** → 反向穿透轻量 agent → 中文 UI → Hooks 扩展事件。

按此序，下一个非 v1 候选为 **IDE 集成**（§10.2，app-server JSON-RPC 对齐 codex）。优先序本身如需调整由用户定夺。
