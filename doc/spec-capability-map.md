# spec capability 地图（批 5 / M2 产出）

> 产出日期：2026-10-08。对齐 `doc/review/spec.md` §4 P2.1 / P2.3。

> 定夺记录：粒度 = 一 crate 一份；跨 crate 特性落在协议/定义所在 crate 的 capability。

> 机制事实（实测）：本机 agent-spec 1.2.0 与上游 v1.4.0 的 `promote` 均只搬 Rule 标题、不搬场景体

> （`upsert_capability_rule` 逐字 diff 相同），故 capability 场景体为**手工逐字搬运**，非工具产物。

## 单源归属不变量

| 不变量 | 状态 |
| --- | --- |
| 每个 `crates/**` 路径恰好被 1 个 capability 声明（按 crate 目录整段归属） | 已达成：29 crate 目录与 29 份 capability 一一对应，无交叉 |
| capability Rule 均有 ≥1 场景 | `agent-spec audit` unproven=0 |
| capability lint | 全部 100%（零 ERROR/WARNING） |

## crate × capability 归属表

| capability | 承接的 001–034 能力合约 | Rule 数 | 路径归属 |
| --- | --- | --- | --- |
| `shadow-agents` | `shadow-018-agents` | 2 | `crates/shadow-agents/**`（3 条历史声明模式归一） |
| `shadow-cli` | `shadow-001-workspace`, `shadow-009-cli-modes` | 6 | `crates/shadow-cli/**`（108 条历史声明模式归一） |
| `shadow-commands` | `shadow-014-slash-commands` | 2 | `crates/shadow-commands/**`（8 条历史声明模式归一） |
| `shadow-config` | `shadow-008-config-layer`, `shadow-019-config-hot-reload` | 7 | `crates/shadow-config/**`（25 条历史声明模式归一） |
| `shadow-contract` | `shadow-034-contract-stability` | 4 | `crates/shadow-contract/**`（15 条历史声明模式归一） |
| `shadow-core` | `shadow-002-core-loop`, `shadow-005-cache-discipline`, `shadow-006-tool-system`, `shadow-020-cache-diagnostics`, `shadow-026-subagents`, `shadow-027-compaction` | 16 | `crates/shadow-core/**`（155 条历史声明模式归一） |
| `shadow-execpolicy` | `shadow-007-permission-model` | 3 | `crates/shadow-execpolicy/**`（10 条历史声明模式归一） |
| `shadow-flags` | `shadow-024-feature-flags` | 2 | `crates/shadow-flags/**`（4 条历史声明模式归一） |
| `shadow-hooks` | `shadow-013-hooks-system` | 3 | `crates/shadow-hooks/**`（20 条历史声明模式归一） |
| `shadow-instructions` | `shadow-023-project-instruction-files` | 5 | `crates/shadow-instructions/**`（5 条历史声明模式归一） |
| `shadow-lua` | `shadow-015-lua-runtime`, `shadow-016-lua-stdlib` | 5 | `crates/shadow-lua/**`（16 条历史声明模式归一） |
| `shadow-mcp` | `shadow-012-mcp-client` | 2 | `crates/shadow-mcp/**`（37 条历史声明模式归一） |
| `shadow-memory` | `shadow-025-auto-memory` | 4 | `crates/shadow-memory/**`（9 条历史声明模式归一） |
| `shadow-provider` | `shadow-004-provider-deepseek`, `shadow-021-provider-openai`, `shadow-028-provider-anthropic` | 9 | `crates/shadow-provider/**`（74 条历史声明模式归一） |
| `shadow-rollout` | `shadow-003-session-persistence` | 2 | `crates/shadow-rollout/**`（17 条历史声明模式归一） |
| `shadow-sandbox` | `shadow-032-linux-sandbox` | 2 | `crates/shadow-sandbox/**`（12 条历史声明模式归一） |
| `shadow-sanitize` | `shadow-033-prompt-injection-defense` | 3 | `crates/shadow-sanitize/**`（3 条历史声明模式归一） |
| `shadow-sdk` | `shadow-022-sdk` | 6 | `crates/shadow-sdk/**`（13 条历史声明模式归一） |
| `shadow-server` | `shadow-029-remote-server`, `shadow-031-auth-audit` | 6 | `crates/shadow-server/**`（13 条历史声明模式归一） |
| `shadow-skills` | `shadow-017-skills` | 4 | `crates/shadow-skills/**`（5 条历史声明模式归一） |
| `shadow-ssh` | `shadow-030-ssh-remote` | 2 | `crates/shadow-ssh/**`（6 条历史声明模式归一） |
| `shadow-tui` | `shadow-010-tui-framework`, `shadow-011-tui-env-adaptation` | 5 | `crates/shadow-tui/**`（37 条历史声明模式归一） |
| `shadow-protocol` | `shadow-022-sdk` 的 `wire-single-source`（按定义所在 crate 归位） | 1 | `crates/shadow-protocol/**` |
| `shadow-audit` | `shadow-031-auth-audit` 的 `audit`（按定义所在 crate 归位） | 1 | `crates/shadow-audit/**` |
| `shadow-webui` | `shadow-029-remote-server` 的 `webui`（按定义所在 crate 归位） | 1 | `crates/shadow-webui/**` |
| `shadow-frontmatter` | `shadow-017-skills` 的 `frontmatter`（按定义所在 crate 归位） | 1 | `crates/shadow-frontmatter/**` |
| `shadow-lsp` | 202/203/204 场景逐字搬运分 3 Rule（LSP 无 001-034 基线合约） | 3 | `crates/shadow-lsp/**` |
| `shadow-diag` | REQ-SHADOW-047-DIAG 新建（2026-10-21 观测性战役，无 001-034 基线合约） | 6 | `crates/shadow-diag/**` |

## 关键归属定夺（跨 crate 特性）

| 特性 | 承接合约 | 落点 | 依据（用户已定夺口径） |
| --- | --- | --- | --- |
| workspace 骨架/单二进制 | 001 | `shadow-cli` | 可执行产物在 shadow-cli |
| provider 三适配（DeepSeek/OpenAI/Anthropic） | 004/021/028 | `shadow-provider` | 适配器定义所在 crate；`base-url-override` 三同构 Rule 合一为 1 Rule × 3 场景（同一测试证明三面） |
| compaction/subagent/缓存/工具编排 | 002/005/006/020/026/027 | `shadow-core` | 主循环编排面 |
| 配置热重载 | 019 | `shadow-config` | 机制定义所在 crate |
| 注入防御 | 033 | `shadow-sanitize` | 清洗单源 |
| 外部契约冻结 | 034 | `shadow-contract` | 冻结面所在 crate |
| 运行时观测与诊断 | REQ-SHADOW-047 | 核心 `shadow-diag`；schema `shadow-protocol`；面在 config/cli/tui/server | 采样/检测/尸检机制集中一 crate；wire schema 单源仍在 protocol |
| 认证审计 | 031 | `shadow-server` + `shadow-audit` | server 承载 serve 面；audit Rule 按定义 crate 归位 `shadow-audit` |
| SDK wire 单源 | 022 | `shadow-sdk` + `shadow-protocol` | in/out-process/mixed/client/conformance 留 `shadow-sdk`；`wire-single-source` 按定义 crate 归位 `shadow-protocol` |
| Web UI | 029 | `shadow-server` + `shadow-webui` | serve 面留 `shadow-server`；webui Rule 按定义 crate 归位 `shadow-webui` |
| frontmatter 切分单源 | 017 | `shadow-skills` + `shadow-frontmatter` | skills 门控留 `shadow-skills`；frontmatter Rule 按定义 crate 归位 |

## 遗留说明

- 历史声明路径 646 条模式（167 glob + 479 文件级）全部按 crate 目录整段归一为 `crates/<crate>/**`；
  106 条多重声明随 M3 archive 退场后自然清零（capability 本身单源，不会重演）。

- task 合约（035–233）在 M3 逐份 promote 存活 Rule 后 archive；task 的边界段从此退役，
  路径约束由 capability 单源承担。
