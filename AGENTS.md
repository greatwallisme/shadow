# AGENTS.md

本文件是注入每次 agent 会话的仓库级指令。深入文档：`doc/prd.md`（需求与红线）→ `doc/hld.md`（架构定案）→ `doc/dev-plan.md`（合约清单与实现进度，权威进度源）；各 crate 有 `crates/shadow-*/CLAUDE.md`，动某 crate 前先读。注意：同目录并存 AGENTS.md 与 CLAUDE.md 时 shadow 只收集 AGENTS.md（`shadow-instructions` 159/172 语义），crate 级文件统一叫 `CLAUDE.md`，勿在 crate 目录新建 AGENTS.md。

- 2026-10-30 完成 daemon 模式（`shadow-daemon` crate，`shadow --daemon`）
- 2026-10-31 完成 IDE 集成（`shadow-ide` crate + `editors/vscode` TypeScript 扩展，`/ide` 接线；扩展验证面 = `tsc --noEmit`）

## 硬红线（违反即打回，源自 `specs/project.spec.md` Forbidden）

- 禁 SQLite / 任何嵌入式数据库（会话 = append-only JSONL 事件日志，纯文件）
- 禁 OpenAI Responses API（仅 `/chat/completions`）；禁 Ollama / llama.cpp 本地模型
- 禁向量 / embedding / 语义检索（记忆 = 结构化 markdown 文件）
- 禁绕过 provider 缓存能力模型直连厂商差异；**缓存前缀稳定是第一法则**，稳态命中率 ≥ 99%——system prompt 拼装、skills/记忆索引/指令文件注入次序、`FlagState::cache_key`（只指纹旗标名）一旦进入稳定前缀禁止变异
- 禁为让测试通过而放宽 lint 标准
- 硬件资源红线（单一主 agent 无 subagent 工作）：单核 CPU ≤ 4%，内存占用 ≤ 60MB

## 常用命令

```bash
cargo build --workspace
cargo test --workspace
cargo test -p shadow-core test_name          # 单个测试（lib 内联与集成同名都跑）
cargo clippy --workspace --all-targets        # 零警告是硬性标准（pedantic/cargo/restriction 组）
cargo fmt                                     # 提交前必跑
cargo build --release --target x86_64-unknown-linux-musl -p shadow-cli   # 静态分发二进制（前置：musl-tools + cmake）
cargo build --release --target aarch64-unknown-linux-musl -p shadow-cli  # 同上 ARM64（前置：musl.cc 交叉工具链，export PATH=/opt/aarch64-linux-musl-cross/bin:$PATH）
cargo test -p shadow-cli --test cli_contract  # 改 CLI 表面后必跑（冻结表面回归）
agent-spec lint --min-score 0.7 specs/capabilities/*.spec.md   # 活合约；project.spec.md 无场景，排除属正常
agent-spec lifecycle --code . specs/capabilities/<crate>.spec.md
# 归档的 task 合约（.agent-spec/archive/specs/）如需复核，显式给路径即可——它们不在活集内
```

- 信任门陷阱：`SHADOW_TRUST_PROJECT` 会被 spawn 的子进程继承，trust 语义集成测试（默认未受信）必须显式 `env_remove`，否则产生机器相关假失败

### agent-spec 的射程限制（实测，2026-10-25）

- **`lifecycle` 只吃单个 spec**：多给一个路径即 `unexpected argument`，glob 也不展开
  （报 `No such file or directory`）。`lint` 才支持 `*.spec.md` 批量。
- **单份耗时差异极大**：实测 `shadow-core` **8 分 28 秒**、`shadow-cli` 8.1 分、
  `shadow-provider` 3.2 分、`shadow-tui` 2.3 分，其余多在 1 分内；29 份串起来约 **32 分钟**。
- **必须分批跑**：任何批量循环（`for f in specs/capabilities/*.spec.md`）都要拆到
  单次调用 10 分钟以内，否则会被工具超时整组杀掉，表现为**静默中断**——输出文件
  为 0 字节、连循环里的 `echo` 都不回显。判据：循环停在同一位置且该位置前后耗时
  之和跨过 600 秒。
- **`lifecycle` 触发条件二刀**（2026-10-09 定稿）：只在**改动 spec 场景语义**（增删改场景/选择器/Rule）时跑对应 capability 的 lifecycle；纯代码改动（不动 specs/）不跑，门禁 = cargo test + clippy + fmt + spec-gate.sh。lifecycle 报 Fail 先单跑该测试定性，不要为看全量 verdict 干等重跑
- **`--layers lint,boundary` 不省时间**：实测 spawn 次数完全相同（9,677 次），
  只省约 2 秒——耗时在「每个 scenario 都重跑整个 workspace 的全部测试二进制」，
  不在哪一层。想省时间只能减少 spec 份数或按 crate 缩小射程，不能靠 `--layers`。

## 代码纪律（异于 Rust 默认）

- clippy 零警告零错误才算完成；不允许 file 级 `#![allow]/#![expect]`，item 级必须带 reason
- 禁 `unwrap()` / `todo!()` / `unimplemented!()`；禁占位 / mock 代码
- mlua 必须带 `vendored` 特性（内嵌 Lua 源码，跨平台不依赖系统 Lua）
- 一切依赖 / 路径 / 特性考虑 linux / macOS / windows 三平台同源（进程组 killpg、named-pipe SSH agent 属平台特例，须平台门控）
- 破坏性 schema 变更必须 `CURRENT_SESSION_VERSION` bump + `shadow-contract` 迁移步骤配对，禁止静默替换（034 冻结）
- 加新依赖前先查该库最新文档，避免凭旧认知使用

## 架构不变量（读多个文件才能看出的部分）

- 31 crate 单 workspace（含 shadow-daemon / shadow-ide；另有 editors/vscode TypeScript 扩展），依赖自下而上：`shadow-protocol` 是最底层共享真源
- 单源纪律：事件词汇表 / wire schema / 敏感键 redaction / 跨 crate HTTP 在 `shadow-protocol`；frontmatter 切分在 `shadow-frontmatter`；清洗单源 `sanitize_for_model_context`；系统提示单源 `compose_system_prompt`——各面不得旁路自建
- core 库 crate 不注入 UI；TUI 只渲染不决策；server 只是传输层

## 合约工作流（先文档后代码）

- **活合约只有两种落点**，新建合约必须择一，不得在 `specs/` 顶层造 `shadow-NNN-*.spec.md`：
  - `specs/capabilities/<crate>.spec.md` —— **新增场景/Rule 的落点**（M2 起，场景按能力归组）
  - `.agent-spec/archive/specs/shadow-NNN-*.spec.md` —— **task 合约的最终归宿**（M3 起 232 份已归档）
  临时工作的新建 task 合约先写进 `specs/shadow-NNN-*.spec.md` 再随 `done` 标签 `git mv` 归档**是被
  M3 废止的旧形态**（2026-10-08 `246e4c8`）；守卫面（`invariant_guards` / `add_dir` / `subagent/tests`）
  用 `["specs", ".agent-spec/archive/specs"]` 双位兜底，所以历史位置仍可读，但不作新落点。
- **动合约代码前先读其 `边界` 区，「禁止做」是绝对规则**
- 改动 spec 场景语义后必须重跑 `agent-spec lifecycle --code . specs/<对应 spec>` 验证再提交（跨 crate 合约必须 `--code .`，单 crate 射程会漏测）；触发条件见上「lifecycle 触发条件二刀」
- CLI 改 flags/子命令语义 → 同步 `shadow-contract/src/cli.rs` 冻结快照；provider 上游 API 变更 → 同步 `shadow-contract/src/upstream.rs` 基线
- 需求追溯：`knowledge/requirements/req-*.md`（KLL/EARS），`agent-spec trace <req-id>` 可查链路
- 配置样例 `shadow.toml.example` 与本地 `shadow.toml` 保持字节镜像（前者入库，后者 gitignore）
