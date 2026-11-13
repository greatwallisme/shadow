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

# 当前阶段：合约驱动时代（2026-11-01 起）；capabilities/ 已退役，合约唯一真相 = specs/generated/

- 实现史：M1（001-011）→ M4（029-034）四里程碑 + 111 修复合约（035-145）+ 146-233 修复批全部实现闭环（git log 与 `doc/dev-plan.md` §实现进度为台账）。
- **合约库形态**：233 份 task 合约已 archive（`.agent-spec/archive/specs/`），活跃集 = `project.spec.md` +
  `specs/generated/` 32 份合约（一 crate 一份）。`specs/capabilities/` 已于 2026-11-01 退役并删除
  （31 份能力基线，`6f4c2da`；它是与 generated 并存的第二份真相，触发 plan gate 的 duplicate-spec-id）；
  KLL 需求库 187 份文件（模板 1 + 实需求 186：28 份父需求 / 130 份子单 / 29 份独立，
  `REQ-SHADOW-049-PILL` 兼为子单与父单），全部 accepted。
- 门禁四线全绿且已自动化（M5，2026-11-01 重新点绿）：合约 lint / lint-knowledge --gate /
  requirements graph --gate / plan --gate + 三结构守卫（satisfies 悬空与 child 悬空 / 顶层锁 /
  selector-ownership：选择器必须只命中本 crate 的测试）——`.githooks/pre-commit` 提交即跑。
- 32 crate workspace（`crates/shadow-*`），每个 crate 有自己的 `crates/shadow-*/CLAUDE.md`。
- 改动某 crate 对应代码后，重跑 `agent-spec lifecycle --code . specs/generated/shadow-XXX.spec.md`
  验证再提交（跨 crate 一律 `--code .`）；提交前全量门禁（cargo test/clippy/lifecycle）由提交者
  自行先行跑过，pre-commit 只做秒级静态网（2026-10-09 缩面测试退役，见 spec-gate.sh 头注）。

# 常用命令

```bash
cargo build --workspace                          # 全量构建（Rust 1.96 / edition 2024）
cargo test --workspace                           # 全量测试（零失败是硬标准）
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
agent-spec lint --min-score 0.7 specs/generated/*.spec.md   # 32 份合约（活跃集=project.spec.md+32 合约，233 task 合约已 archive）
agent-spec lifecycle --code . specs/generated/shadow-XXX.spec.md   # 改动 capability 对应代码后必跑（跨 crate 一律 --code .）
scripts/spec-gate.sh --full                                   # 本地全量门禁（四 gate+audit+结构守卫）
```

**lifecycle 耗时纪律（定案，勿再踩）**：lifecycle 对 spec 的每个场景**单独 spawn 一次
cargo test** —— 它与 `cargo test --workspace`（一次进程聚合跑全部测试）不重复但代价悬殊。口径：
- 只在**改动 spec 场景语义**（增删改场景/选择器/Rule）时跑对应 capability 的 lifecycle；
- 纯代码改动（不动 specs/）不跑 lifecycle，门禁 = cargo test + clippy + fmt + spec-gate.sh；
- lifecycle 报 Fail 时先单跑该测试定性（满载 flake 在 M4 已有先例），**不要为看全量 verdict 干等重跑**。

**M6 常态化流程（capability 时代，2026-10-09 定稿）**：
- 小修 = 对应 capability 原地修订场景（块式选择器+层级注入），lifecycle --code . 验证后提交。
- 新特性面 = 先按 EARS 落 REQ（跨 crate 特性走「父分组+子单挂」分层，见 knowledge/requirements/req-shadow-002.md 先例）→ capability 增 Rule（场景块式）→ lint/plan/graph 三 gate 对账 → lifecycle --code . → 提交（pre-commit 自动复验）。
- task 合约层已退役：不再走建约/promote/archive 轮转；specs/ 顶层由结构守卫锁死=1。

# Workspace 架构（32 crate，2026-11-12 实测 Cargo.toml members；依赖方向自下而上）

```
基础层（无内部依赖或最少依赖）
  shadow-protocol   事件契约与会话 JSONL wire schema 的唯一真源（HLD §2）；敏感键 redaction 单源
  shadow-provider   Provider trait + 能力模型 + DeepSeek/OpenAI 兼容/Anthropic 适配器（004/021/028）
  shadow-frontmatter  markdown frontmatter 切分单源（agents/skills/instructions/memory 共用）
  shadow-flags      特性开关：build-time cfg + runtime FlagState（024）
  shadow-hooks      23 HookEvent × 4 HookCommand 生命周期钩子（013；229/230/232 扩表）
  shadow-vault      口令保护加密凭据库：Argon2id + AES-256-GCM 整文件单一密文域 + scope AAD 绑定（040）
  shadow-debug      调试发射面 + 运行时自观测：进程采样+每线程归因 / 自旋·内存增长·loop lag 检测 / incident bundle / metrics JSONL / panic hook（REQ-SHADOW-DEBUG；原名 shadow-diag）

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
  shadow-testkit    测试夹具资源回收单源：TempDir 守卫 / 按属主 pid 的残骸回收 / 父死信号（REQ-SHADOW-057）；只进 dev-dependencies，不进生产依赖图

表现层
  shadow-cli        `shadow` 二进制：interactive TUI / run 一次性 / rpc / serve 模式（009），全系统接线终点
  shadow-sdk        双轨 SDK：进程内 AgentHarness + JSON-RPC 2.0 over stdio（022），协议文档 docs/protocol/protocol.md
  shadow-server     serve + WebSocket + token 认证（029/031）
  shadow-webui      内嵌 Web UI 资产：零构建 Vanilla JS，编译期 include 进 `shadow` 二进制（029）
  shadow-ide        CLI 感知 VSCode 当前文件与选区：扫 `~/.shadow/ide/*.lock` 连本机 WS（REQ-SHADOW-049；扩展在 editors/vscode）
  shadow-ssh        内置 SSH 客户端：零远端安装 exec + 文件传输（030）
  shadow-daemon     内网 shadow 经公网 relay 中继给外网浏览器：Noise XX 端到端加密，relay 只见密文（235 / REQ-SHADOW-048）
```

关键不变量：
- **依赖方向**：`shadow-protocol` 是最底层共享真源；core 库 crate 不注入 UI；TUI 只渲染不决策；server 只是传输。
- **单源纪律**：事件词汇表、wire schema、敏感键 redaction 均以 `shadow-protocol` 为准，各面（audit/config/rollout/ssh）不得自建清单。
- **红线**（见「技术栈与硬约束」）：禁 SQLite/嵌入式库、禁 Responses API、禁本地模型、禁向量/语义检索；缓存前缀稳定为第一法则。
- 另有四个 demo/测试 bin：`shadow-flag-demo`（flags）、`shadow-mcp-mock`（mcp）、`shadow-lsp-mock`（lsp）、`shadow-sdk-rpc-demo`（sdk）。

# 文档体系（先文档后代码）

| 文件 | 内容 |
| --- | --- |
| `doc/prd.md` | 产品需求：26 REQ + 17 REL；**§1.3 非目标为硬约束**（禁 SQLite/禁 Responses API/禁本地模型/禁向量检索） |
| `doc/hld.md` | HLD 决策定案：crate 划分（共享 crate+子模块）、会话 JSONL schema、shadow.toml、Lua stdlib 15 模块（§4 定案 14 + REQ-SHADOW-040 增 vault）、零构建 Vanilla JS Web UI、基准 M3、provider 可靠性常数 |
| `doc/dev-plan.md` | 里程碑 × 评审修复轮次 × 实现进度台账（实现推进的依据；批 5 起 capability 时代口径） |
| `doc/contract-audit.md` | 全量合约审计（P0/P1/P2/P3 缺口与修复过程） |
| `specs/generated/*.spec.md` | 32 份活合约（一 crate 一份：意图 / 边界 / 完成条件）；233 份 task 合约已 archive 至 `.agent-spec/archive/specs/`。`specs/capabilities/` 已于 2026-11-01 退役 |
| `knowledge/requirements/req-*.md` | KLL 需求记录（EARS/29148，187 份文件 = 模板 1 + 实需求 186：28 父需求 / 130 子单 / 29 独立，`REQ-SHADOW-049-PILL` 兼为子单与父单），capability 用 `satisfies:` 反向追溯 |

# 合约驱动：七步前置（任何变动的唯一入口）

**旧方法已废止**：先改代码、事后补文档。那套做法的产物就是 2026-11-01 删掉的
`specs/capabilities/`——3896 个场景里 99% 一个测试一个场景、30 份没有边界段、1148 个选择器
指向别的 crate 的测试、只有 69.6% 的测试被认领。合约沦为事后抄写，既不驱动实现也不拦缺陷。

**新方法**：合同先于代码。任何需求 / bug 修复 / 行为变更，都必须先在
`specs/generated/<crate>.spec.md` 里落到场景，再由场景驱动代码。判据很硬：
**改动在合约里找不到对应场景 = 它没被定义过 = 不允许开始写代码。**

| 步 | 所有者 | 命令 | 判据 |
| ---- | ---- | ---- | ---- |
| 1 写合同 | 人 + agent | 在 `specs/generated/<crate>.spec.md` 追加 Rule/场景 | **先于代码**；异常场景 ≥ 正常场景 |
| 2 质量门 | 机器 | `agent-spec lint <spec> --min-score 0.7` | ≥0.7 且 exit 0（不用默认 0.6） |
| 3 读合同 | agent | `agent-spec contract <spec>` | 读完决策/边界/完成条件**才开始写代码** |
| 4 自检循环 | agent | `agent-spec lifecycle <spec> --code . --format json` | fail → 读证据 → 修**代码** → 重跑到 0 fail 0 skipped |
| 5 守卫 | 机器 | `agent-spec guard --spec-dir specs/generated --code . --min-score 0.7` | 全仓一次；非递归须直指 generated；skipped 计 not passing |
| 6 验收 | 人 | `agent-spec explain <spec> --format markdown` | 读合同摘要，不读 diff |
| 7 盖章 | 机器 | `agent-spec stamp <spec> --dry-run` / `archive` | Git trailer 建立合同↔提交溯源 |

**第 4 步纪律**：lifecycle 失败时义务是修代码，不是改合同。改合同让验证变绿是谄媚
（sycophancy）。确需改合同必须先与用户沟通裁决。

**四类变动的路径**：
- **新增需求**：先写 `knowledge/requirements/req-shadow-<NNN>.md`（父需求列了
  `## Child Requirements` 就必须逐个建文档，只列不建会让 graph gate 报 `dangling-child`），
  再在合约追加 Rule/场景并让 `satisfies:` 指向真实 REQ id，然后走第 2→7 步。
- **修 bug**：先在合约找到该行为所属 Rule/场景；**找不到说明该行为从未被定义**，先补场景。
  把能复现的具名测试写进 `测试:`，先让它红，再改码让它绿，最后重跑第 4 步。
- **重构（行为不变）**：合约一行不改，第 4 步仍须全绿——这是「行为没变」的机械证明。
- **跨 crate**：每个受影响 crate 各跑自己的 lifecycle，最后跑第 5 步全量守卫；一个绿不代表全仓绿。

**禁止**：先写代码后补合约；场景指向不存在的测试或测试夹具（`cargo test --list` 查得到才算）；
场景指向别 crate 的测试（`过滤:` 按名匹配会串）；「这个 crate 小，跳合约」。

# agent-spec 工作流（工具链细节）

工具：`agent-spec`（CLI，`~/.cargo/bin/agent-spec`，实测 1.4.0）。路径配置在 `.agent-spec/config.yaml`（specs / knowledge）。

质量门禁（**零警告零错误为硬性标准**，不因测试通过而放宽 lint）：
```bash
agent-spec lint --min-score 0.7 specs/generated/*.spec.md   # 32 份活合约（task 合约已全部归档）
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

**`lifecycle` 成本模型（2026-11-01 实测）**：**≈0.365 s × 场景数，与每场景的选择器数无关**
（探针：1 场景 10 选择器 0.41 s，10 场景各 1 选择器 3.63 s）。每场景跑一次完整 verify，
所以省时间的唯一杠杆是**按行为归场景、一条场景挂它全部见证测试**，不是砍选择器。

当前（2026-11-12 实测 `^场景: ` 计数，全仓 1261）：core 283、cli 207、tui 120、provider 81、
protocol 63、webui 52、rollout 49、server 38、mcp 37、config 35，其余更少；`guard` 全量 32 份
= 1261 场景，理论下限 ≈ 8 分钟、**实测 22 分钟**（同期有其他 cargo 在跑），必须后台跑再轮询日志。
批量循环必须拆到单次 10 分钟以内，否则被
工具超时整组杀掉并表现为静默中断（输出文件 0 字节、循环里的 `echo` 也不回显）。
`--layers lint,boundary` 不省时间（spawn 次数不变，只省约 2 秒）。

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

> 本地 checkout 是各人机器上的路径，不入库；这里只留持久的在线入口。

1. pi（TS/Bun 实现，非 Rust）
- [deepwiki site](https://deepwiki.com/earendil-works/pi)
- [github repo](https://github.com/earendil-works/pi.git)

2. claude code 泄漏源代码
- [deepwiki site](https://deepwiki.com/claude-code-best/claude-code)

3. codex（Rust 实现）
- [deepwiki site](https://deepwiki.com/openai/codex)
- [github repo](https://github.com/openai/codex.git)

# 实现纪律

- **合约先行**：任何需求 / bug 修复 / 行为变更，先落到 `specs/generated/<crate>.spec.md` 的场景，
  再写代码（七步见上）。代码先于合约的提交无效。
- **第 4 步失败只许修代码**：lifecycle 红了就去读 evidence 修实现，不许改场景让它变绿；
  确需改合约先找用户裁决。
- 复杂/相互依赖任务直接执行；简单/机械任务委托子代理（并行读、串行写）。
- 改动前先读对应合约的 `边界`（允许修改/禁止做）；**禁止做即绝对规则**。
- 能力契约的 `### Allowed Changes` 不写路径 glob（guard 把同一变更集套全目录，per-crate
  glob 会让任一单 crate 提交把其余全部合约判 not covered）；`### Forbidden` 每条必须单行
  （跨行续写会被解析器静默丢弃，渲染成半句话）。
- 报告完成前必须跑真实验证命令（cargo build / test / agent-spec lint），零警告零错误才算完成。
- 不写占位/mock 代码，不用 emoji；注释只写复杂代码并集中化。
- 多平台约束贯穿实现：任何依赖/路径/特性都必须考虑 linux/macOS/windows 三平台同源。
