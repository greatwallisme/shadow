# CLAUDE.md

> 注意（2026-11-01）：同目录存在 `AGENTS.md` 时 shadow **只收集 AGENTS.md**、本文件被静默忽略
> （shadow-instructions 159/172 语义）。本文件保留给真人/Claude Code 阅读；对 shadow 会话生效的
> 权威指令在同目录 `AGENTS.md`。两文件刻意有重叠，修改时任选一处为准并同步另一处。

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# 背景

Shadow 是一个轻量、极速、模块化、多平台的 agent harness，定位为 Claude Code / Codex / pi 的同级替代品。
CLI / SDK / Remote Control 三支柱共享同一 core 与协议层，Rust 单静态二进制分发。

# 原则

- 轻量
- 模块化
- 极速
- 多平台（linux、mac、windows）

# 功能

- cli
- sdk
- remote control

# 当前阶段：合约库 capability 时代（批 5 M0-M6 收口），第三方复审修复战役批 6 待启动

- 实现史：M1（001-011）→ M4（029-034）四里程碑 + 111 修复合约（035-145）+ 146-233 修复批全部实现闭环（git log 与 `doc/dev-plan.md` §实现进度为台账）。
- **合约库形态（2026-10-09 批 5 收口，e197854→79f179f）**：232 份 task 合约 + 34 份能力基线已全部 archive
  （`.agent-spec/archive/specs/`），活跃集 = `project.spec.md` + `specs/capabilities/` 29 份 capability
  （777 Rule / 3586 场景 100% 归组，2026-10-21 audit 实测）；KLL 需求库 117 份 REQ 记录（父分组+子单挂分层）全部 accepted。
- 门禁四线全绿且已自动化（M5）：capabilities lint / lint-knowledge --gate / requirements graph --gate /
  plan --gate + 三结构守卫（satisfies 悬空 / 顶层锁 / Rule 上限告警）——`.githooks/pre-commit` 提交即跑。
- 29 crate workspace（`crates/shadow-*`；2026-11-01 实为 31 member，含 shadow-daemon / shadow-ide），每个 crate 有自己的 `crates/shadow-*/CLAUDE.md`。
- 改动某 capability 对应代码后，重跑 `agent-spec lifecycle --code . specs/capabilities/shadow-XXX.spec.md`
  验证再提交（跨 crate 一律 `--code .`）；提交前全量门禁（cargo test/clippy/lifecycle）由提交者
  自行先行跑过，pre-commit 只做秒级静态网（2026-10-09 缩面测试退役，见 spec-gate.sh 头注）。

# 常用命令

```bash
cargo build --workspace                          # 全量构建（Rust 1.96 / edition 2024）
cargo test --workspace                           # 全量测试（当前 4084 passed / 85 targets，2026-10-09 实测零失败；含 M1.4 别名拆分批次）
cargo test -p shadow-core                        # 单 crate 全部测试
cargo test -p shadow-core test_full_loop_read_edit_verify   # 单个测试（lib 内联 + 集成同名皆跑）
cargo test -p shadow-cli --test cli_contract  # 单个集成测试文件
cargo clippy --workspace --all-targets           # 零警告为硬性标准（workspace lints 含 pedantic/cargo/restriction 组）
cargo fmt                                        # 提交前统一格式
cargo build -p shadow-cli                        # 主二进制 `shadow`（crates/shadow-cli）
cargo build --release --target x86_64-unknown-linux-musl -p shadow-cli   # 静态分发二进制：musl 静态链接，任意 Linux 发行版可跑（前置：musl-tools + cmake）
cargo build --release --target aarch64-unknown-linux-musl -p shadow-cli  # 同上 ARM64（前置：musl.cc 交叉工具链，export PATH=/opt/aarch64-linux-musl-cross/bin:$PATH）
```

musl 静态分发接线（`.cargo/config.toml`）：两 target 的 linker 与 `CC_/AR_` 环境变量已按 triple 配置，gnu/开发/测试构建不受影响；`[profile.release]` 含 thin LTO + codegen-units=1 + strip=symbols，panic 保持 unwind（TUI 终态恢复依赖 Drop，050 契约）。

agent-spec 质量门禁（specs/knowledge 侧，路径配置在 `.agent-spec/config.yaml`；M5 起已自动化：`.githooks/pre-commit` 提交即跑 `scripts/spec-gate.sh --staged`（四 gate+结构守卫的秒级静态网；变更驱动缩面测试已于 2026-10-09 退役），CI 见 `.github/workflows/spec.yml`）：
```bash
agent-spec lint --min-score 0.7 specs/capabilities/*.spec.md   # 29 份 capability（活跃集=project.spec.md+29 capability，232 task 合约已 archive）
agent-spec lifecycle --code . specs/capabilities/shadow-XXX.spec.md   # 改动 capability 对应代码后必跑（跨 crate 一律 --code .）
scripts/spec-gate.sh --full                                   # 本地全量门禁（四 gate+audit+结构守卫）
```

**lifecycle 耗时纪律（2026-10-09 实测定案，勿再踩）**：lifecycle 对 spec 的每个场景**单独 spawn 一次
cargo test**（shadow-cli 607 场景 = 3.3 万次 cargo 进程调用，全量 18-20 分钟）——它与 `cargo test
--workspace`（85 次进程聚合跑全部测试）不重复但代价悬殊。口径：
- 只在**改动 spec 场景语义**（增删改场景/选择器/Rule）时跑对应 capability 的 lifecycle；
- 纯代码改动（不动 specs/）不跑 lifecycle，门禁 = cargo test + clippy + fmt + spec-gate.sh；
- lifecycle 报 Fail 时先单跑该测试定性（满载 flake 在 M4 已有先例），**不要为看全量 verdict 干等重跑**。

**M6 常态化流程（capability 时代，2026-10-09 定稿）**：
- 小修 = 对应 capability 原地修订场景（块式选择器+层级注入），lifecycle --code . 验证后提交。
- 新特性面 = 先按 EARS 落 REQ（跨 crate 特性走「父分组+子单挂」分层，见 knowledge/requirements/req-shadow-002.md 先例）→ capability 增 Rule（场景块式）→ lint/plan/graph 三 gate 对账 → lifecycle --code . → 提交（pre-commit 自动复验）。
- task 合约层已退役：不再走建约/promote/archive 轮转；specs/ 顶层由结构守卫锁死=1。

# Workspace 架构（31 crate，2026-11-01 实测 Cargo.toml members；依赖方向自下而上）

```
基础层（无内部依赖或最少依赖）
  shadow-protocol   事件契约与会话 JSONL wire schema 的唯一真源（HLD §2）；敏感键 redaction 单源
  shadow-provider   Provider trait + 能力模型 + DeepSeek/OpenAI 兼容/Anthropic 适配器（004/021/028）
  shadow-frontmatter  markdown frontmatter 切分单源（agents/skills/instructions/memory 共用）
  shadow-flags      特性开关：build-time cfg + runtime FlagState（024）
  shadow-hooks      23 HookEvent × 4 HookCommand 生命周期钩子（013；229/230/232 扩表）
  shadow-vault      口令保护加密凭据库：Argon2id + AES-256-GCM 整文件单一密文域 + scope AAD 绑定（040）
  shadow-diag       运行时观测：进程采样+每线程归因 / 自旋·内存增长·loop lag 检测 / incident bundle / metrics JSONL / panic hook（REQ-SHADOW-047）

领域层
  shadow-core       agent 主循环 + 上下文/缓存纪律 + 工具四层编排（002/005/006）；
                    含 subagent（026）、compaction（027）、diagnostics 缓存诊断 CI 守卫（020）
  shadow-execpolicy 三层权限模型：显式规则 → 启发式分类 → 审批策略（007）
  shadow-sanitize   注入防御：Unicode 清洗 + 数据边界隔离 + 可观测（033）
  shadow-rollout    会话持久化：append-only JSONL + 会话树 + resume（003）
  shadow-contract   外部契约冻结：CLI/SDK/会话/配置快照 + 版本化迁移（034）
  shadow-audit      会话 JSONL 投影为脱敏审计记录（031）
  shadow-config     shadow.toml 6 层合并 + 安全键白名单 + 信任门控（008/019）
  shadow-skills / shadow-agents / shadow-instructions / shadow-memory   SKILL.md / 自定义 agent / AGENTS.md·CLAUDE.md / 跨会话记忆（017/018/023/025）
  shadow-commands   斜杠命令系统（014）
  shadow-lua        Lua 5.4 沙箱运行时 + stdlib 15 模块（crate 根 stdlib/，mlua vendored，015/016；040 修订增 vault 为第 15）
  shadow-mcp        MCP 客户端：stdio / streamable HTTP / SSE 三传输 + 信任分级（012）
  shadow-lsp        内置 LSP 客户端：rust-analyzer 等语言服务器 stdio 接线 + 诊断流（202-204）
  shadow-sandbox    Linux 沙箱：LocalDirect / bwrap / Container，sandbox-as-boundary（032，v1 仅 Linux）
  shadow-tui        ratatui 块流渲染 + 终端环境适配（010/011），只订阅 Event 不做决策

表现层
  shadow-cli        `shadow` 二进制：interactive TUI / run 一次性 / rpc / serve 模式（009），全系统接线终点
  shadow-sdk        双轨 SDK：进程内 AgentHarness + JSON-RPC 2.0 over stdio（022），协议文档 docs/protocol/protocol.md
  shadow-server     serve + WebSocket + token 认证（029/031）；shadow-webui 零构建 Vanilla JS 资源内嵌（029）
  shadow-ssh        内置 SSH 客户端：零远端安装 exec + 文件传输（030）
```

关键不变量：
- **依赖方向**：`shadow-protocol` 是最底层共享真源；core 库 crate 不注入 UI；TUI 只渲染不决策；server 只是传输。
- **单源纪律**：事件词汇表、wire schema、敏感键 redaction 均以 `shadow-protocol` 为准，各面（audit/config/rollout/ssh）不得自建清单。
- **红线**（见「技术栈与硬约束」）：禁 SQLite/嵌入式库、禁 Responses API、禁本地模型、禁向量/语义检索；缓存前缀稳定为第一法则。
- 另有三个 demo/测试 bin：`shadow-flag-demo`（flags）、`shadow-mcp-mock`（mcp）、`shadow-sdk-rpc-demo`（sdk）。

# 文档体系（先文档后代码）

| 文件 | 内容 |
| --- | --- |
| `doc/prd.md` | 产品需求：26 REQ + 17 REL；**§1.3 非目标为硬约束**（禁 SQLite/禁 Responses API/禁本地模型/禁向量检索） |
| `doc/hld.md` | HLD 决策定案：crate 划分（共享 crate+子模块）、会话 JSONL schema、shadow.toml、Lua stdlib 14 模块、零构建 Vanilla JS Web UI、基准 M3、provider 可靠性常数 |
| `doc/dev-plan.md` | 里程碑 × 评审修复轮次 × 实现进度台账（实现推进的依据；批 5 起 capability 时代口径） |
| `doc/contract-audit.md` | 全量合约审计（P0/P1/P2/P3 缺口与修复过程） |
| `specs/capabilities/*.spec.md` | 29 份能力基线（长寿命行为真相库，Rule+块式场景+测试选择器）；232 份 task 合约已 archive 至 `.agent-spec/archive/specs/`；`doc/spec-capability-map.md` 为归属地图 |
| `knowledge/requirements/req-*.md` | KLL 需求记录（EARS/29148，117 份：跨 crate 特性=父分组+子单挂），capability 用 `satisfies:` 反向追溯 |

# agent-spec 工作流（核心工具链）

工具：`agent-spec`（CLI，`~/.cargo/bin/agent-spec`，实测 1.4.0）。路径配置在 `.agent-spec/config.yaml`（specs / knowledge）。

质量门禁（**零警告零错误为硬性标准**，不因测试通过而放宽 lint）：
```bash
agent-spec lint --min-score 0.7 specs/capabilities/*.spec.md   # 29 份活合约（task 合约已全部归档）
agent-spec lint --min-score 0.7 .agent-spec/archive/specs/shadow-*.spec.md   # 233 份归档 task 合约，需显式给路径
agent-spec lint-knowledge --gate                          # knowledge 语料
agent-spec requirements graph --gate                      # KLL 依赖图
agent-spec requirements plan --gate                       # KLL 计划 DAG
```

其他常用：
```bash
agent-spec audit                                          # 库健康度总览（specs/rules/scenarios/open questions）
agent-spec graph --spec-dir specs                         # 合约依赖 DOT（归档库历史口径，capability 无 depends 链）
agent-spec lifecycle --code . <单个 spec>                 # 实现某合约后跑：lint → verify → report（一律 --code .；只吃单个路径，不展开 glob）
agent-spec trace <req-id>                                 # 需求 → 满足规格 → 场景 → 裁决 追踪
```

**`lifecycle` 耗时实测（2026-10-25）**：单份 `shadow-core` 8 分 28 秒、`shadow-cli` 8.1 分、
`shadow-provider` 3.2 分、`shadow-tui` 2.3 分，29 份串跑约 32 分钟。批量循环必须拆到
单次 10 分钟以内，否则被工具超时整组杀掉并表现为静默中断（输出文件 0 字节、循环里的
`echo` 也不回显）。`--layers lint,boundary` 不省时间（spawn 次数不变，只省约 2 秒）——
耗时在「每个 scenario 重跑整个 workspace 的全部测试二进制」。

# 技术栈与硬约束（来自 `specs/project.spec.md` + `doc/hld.md`）

- Rust（1.96 / edition 2024）单静态二进制，linux/macOS/windows 同源；workspace 内共享领域 crate + 子模块划分
- 依赖方向：core 库 crate 不注入 UI；协议与策略独立成 crate 保证可测性
- TUI：ratatui + crossterm；HTTP/WS：tokio + axum；JSON：serde/serde_json
- Lua 5.4 + mlua，**必须用 `vendored` 特性编译**（内嵌 Lua 源码，不依赖系统 Lua 开发库，跨平台）
- 会话存储：JSONL 事件日志，纯文件化（零数据库依赖）；**禁止 SQLite / 嵌入式数据库**
- 配置：`shadow.toml` 单文件 + 可选 include，6 层合并（default→managed→global→project→local→env）+ 安全键白名单
- Provider 顺序：DeepSeek → OpenAI/兼容（仅 `/chat/completions`，**禁止 Responses API**）→ Anthropic
- 缓存：前缀稳定纪律为第一法则，稳态 token 命中率 ≥ 99% 为硬指标
- 记忆：结构化 markdown 文件（**禁止向量 / embedding / 语义检索**）
- 遥测：默认零遥测，opt-in；许可：Apache-2.0
- 沙箱：v1 仅 Linux；远程：v1 含 serve/WS/Web UI 托管/SSH/认证审计
- 硬件资源消耗(单一主agent无subagent工作)：单核cpu <= 4%, 内存占用 <= 60MB

# 参考项目

1. pi
- [local path](/root/project/reference/pi)（TS/Bun 实现，非 Rust）
- [deepwiki site](https://deepwiki.com/earendil-works/pi)
- [github repo](https://github.com/earendil-works/pi.git)
- [third party analysis](/root/project/reference/pi-book)

2. claude code 泄漏源代码
- [local path](/root/project/reference/claude-code/)
- [deepwiki site](https://deepwiki.com/claude-code-best/claude-code)
- [third party analysis](/root/project/reference/harness-engineering-from-cc-to-ai-coding)

3. codex
- [local path](/root/project/reference/codex)（Rust 实现）
- [deepwiki site](https://deepwiki.com/openai/codex)
- [github repo](https://github.com/openai/codex.git)

# 实现纪律

- 复杂/相互依赖任务直接执行；简单/机械任务委托子代理（并行读、串行写）。
- 改动前先读对应合约的 `边界`（允许修改/禁止做）；**禁止做即绝对规则**。
- 报告完成前必须跑真实验证命令（cargo build / test / agent-spec lint），零警告零错误才算完成。
- 不写占位/mock 代码，不用 emoji；注释只写复杂代码并集中化。
- 多平台约束贯穿实现：任何依赖/路径/特性都必须考虑 linux/macOS/windows 三平台同源。
