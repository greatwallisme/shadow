# AGENTS.md

本文件是注入每次 agent 会话的仓库级指令。深入文档：`doc/prd.md`（需求与红线）→ `doc/hld.md`（架构定案）→ `doc/dev-plan.md`（合约清单与实现进度，权威进度源）；各 crate 有 `crates/shadow-*/CLAUDE.md`，动某 crate 前先读。注意：同目录并存 AGENTS.md 与 CLAUDE.md 时 shadow 只收集 AGENTS.md（`shadow-instructions` 159/172 语义），crate 级文件统一叫 `CLAUDE.md`，勿在 crate 目录新建 AGENTS.md。

- 2026-10-30 完成 daemon 模式（`shadow-daemon` crate，`shadow --daemon`）
- 2026-10-31 完成 IDE 集成（`shadow-ide` crate + `editors/vscode` TypeScript 扩展，`/ide` 接线；扩展验证面 = `tsc --noEmit`）

## 硬红线（违反即打回，源自 `specs/project.spec.md` Forbidden）

- 禁 SQLite / 任何嵌入式数据库（会话 = append-only JSONL 事件日志，纯文件）
- 禁 OpenAI Responses API（仅 `/chat/completions`）；禁 Ollama / llama.cpp 本地模型
- 禁向量 / embedding / 语义检索（记忆 = 结构化 markdown 文件）
- 禁绕过 provider 缓存能力模型直连厂商差异；**缓存前缀稳定是第一法则**，稳态命中率 ≥ 99%——system prompt 拼装、skills/记忆索引/指令文件注入次序、`FlagState` 旁路表（旗标值不进前缀，`test_flag_flip_preserves_request_bytes` 把守）一旦进入稳定前缀禁止变异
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
agent-spec lint --min-score 0.7 specs/generated/*.spec.md   # 活合约；project.spec.md 无场景，排除属正常
agent-spec lifecycle --code . specs/generated/<crate>.spec.md
# 归档的 task 合约（.agent-spec/archive/specs/）如需复核，显式给路径即可——它们不在活集内
```

- 信任门陷阱：`SHADOW_TRUST_PROJECT` 会被 spawn 的子进程继承，trust 语义集成测试（默认未受信）必须显式 `env_remove`，否则产生机器相关假失败

### agent-spec 的射程限制（实测，2026-11-01 重测）

- **`lifecycle` 只吃单个 spec**：多给一个路径即 `unexpected argument`，glob 也不展开
  （报 `No such file or directory`）。`lint` 才支持 `*.spec.md` 批量。
- **成本 = 0.365 s × 场景数，与每场景的 selector 数无关**（探针：1 场景 10 选择器 0.41 s，
  10 场景各 1 选择器 3.63 s）。每场景跑一次完整 verify。所以省时间的唯一杠杆是
  **按行为归场景、让一条场景挂它全部的见证测试**，不是砍选择器。
- **当前场景数（2026-11-12 实测 `^场景: ` 计数，全仓 1261）**：core 283、cli 207、tui 120、
  provider 81、protocol 63、webui 52、rollout 49、server 38、mcp 37、config 35；其余更少。
  按上面的成本式推算 core ≈ 103 s、cli ≈ 76 s。`guard` 全量 32 份 = 1261 场景，理论下限
  ≈ 8 分钟，**实测 22 分钟**（2026-11-12，同期有其他 cargo 在跑）——所以必须 `setsid nohup`
  后台跑再轮询日志，不能用前台 600 s 超时等它。
- **必须分批跑**：任何批量循环都要拆到单次调用 10 分钟以内，否则会被工具超时整组杀掉，
  表现为**静默中断**——输出文件为 0 字节、连循环里的 `echo` 都不回显。判据：循环停在
  同一位置且该位置前后耗时之和跨过 600 秒。
- **`lifecycle` 触发条件二刀**：只在**改动 spec 场景语义**（增删改场景/选择器/Rule）时跑对应合约的 lifecycle；纯代码改动（不动 specs/）不跑，门禁 = cargo test + clippy + fmt + spec-gate.sh。lifecycle 报 Fail 先单跑该测试定性，不要为看全量 verdict 干等重跑
- **`--layers lint,boundary` 不省时间**：耗时在「每个 scenario 都重跑整个测试二进制」，不在哪一层。
- **`guard` 的变更集是目录级的**：同一份 change set 会套给 `--spec-dir` 下全部合约。所以
  capability 合约**不写路径 glob 允许清单**（见下）；`--change-scope staged` 是 pre-commit
  口径，`worktree` 是 CI 口径。历史实测（31 份合约时）：201 个 staged 变更下 31/31 通过。

## 代码纪律（异于 Rust 默认）

- clippy 零警告零错误才算完成；不允许 file 级 `#![allow]/#![expect]`，item 级必须带 reason
- 禁 `unwrap()` / `todo!()` / `unimplemented!()`；禁占位 / mock 代码
- mlua 必须带 `vendored` 特性（内嵌 Lua 源码，跨平台不依赖系统 Lua）
- 一切依赖 / 路径 / 特性考虑 linux / macOS / windows 三平台同源（进程组 killpg、named-pipe SSH agent 属平台特例，须平台门控）
- 破坏性 schema 变更必须 `CURRENT_SESSION_VERSION` bump + `shadow-contract` 迁移步骤配对，禁止静默替换（034 冻结）
- 加新依赖前先查该库最新文档，避免凭旧认知使用

## 架构不变量（读多个文件才能看出的部分）

- 32 crate 单 workspace（含 shadow-daemon / shadow-ide / shadow-testkit；另有 editors/vscode TypeScript 扩展），依赖自下而上：`shadow-protocol` 是最底层共享真源；`shadow-testkit` 只进 `[dev-dependencies]`，不得进入生产依赖图
- 单源纪律：事件词汇表 / wire schema / 敏感键 redaction / 跨 crate HTTP 在 `shadow-protocol`；frontmatter 切分在 `shadow-frontmatter`；清洗单源 `sanitize_for_model_context`；系统提示单源 `compose_system_prompt`——各面不得旁路自建
- core 库 crate 不注入 UI；TUI 只渲染不决策；server 只是传输层

## 合约工作流（先文档后代码）

- **活合约只有两种落点**，新建合约必须择一，不得在 `specs/` 顶层造 `shadow-NNN-*.spec.md`：
  - `specs/generated/<crate>.spec.md` —— **活合约与新增场景/Rule 的唯一落点**（一 crate 一份）
  - `.agent-spec/archive/specs/shadow-NNN-*.spec.md` —— **task 合约的最终归宿**（M3 起 233 份已归档）
- **`specs/capabilities/` 已于 2026-11-01 退役**：它是与 `specs/generated/` 并存的第二份真相，
  触发 `plan` gate 的 `duplicate-spec-id`，且场景大面积错挂 crate。不要再往里写任何东西。
- 临时工作的新建 task 合约先写进 `specs/shadow-NNN-*.spec.md` 再随 `done` 标签 `git mv` 归档**是被
  M3 废止的旧形态**（2026-10-08 `246e4c8`）；守卫面（`invariant_guards` / `add_dir` / `subagent/tests`）
  用 `["specs", ".agent-spec/archive/specs"]` 双位兜底，所以历史位置仍可读，但不作新落点。
- **动合约代码前先读其 `边界` 区，「禁止做」是绝对规则**
- **能力契约的边界不写路径 glob**（`### Allowed Changes` 只写能力范围声明）：`guard` 把同一
  份变更集套给目录内全部合约，per-crate 的 glob 会让任一单 crate 提交把其余全部合约判
  `not covered`。对显式 change set 的机械执法属 **task 层**契约。
- **`### Forbidden` 的每一项必须写成单行**：agent-spec 的解析器只取 `- ` 开头的行，跨行续写
  会被静默丢弃，`agent-spec contract` / `explain` 渲染成半句话。
- **选择器必须只命中本 crate 的测试**：`过滤:` 按名字匹配、分不清同名测试，同名会同时命中
  两处。`scripts/spec-gate.sh` 的 selector-ownership 守卫会拦 dangling / 跨 crate / 同名歧义。
- 改动 spec 场景语义后必须重跑 `agent-spec lifecycle --code . specs/generated/<crate>.spec.md` 验证再提交（必须 `--code .`，单 crate 射程会漏测）；触发条件见上「lifecycle 触发条件二刀」
- 新增/修改需求后必须跑 `bash scripts/spec-gate.sh --staged`：四 gate（lint / lint-knowledge / requirements graph / requirements plan）+ 结构守卫 + selector-ownership 守卫 + 顶层锁，全绿才算完成
- CLI 改 flags/子命令语义 → 同步 `shadow-contract/src/cli.rs` 冻结快照；provider 上游 API 变更 → 同步 `shadow-contract/src/upstream.rs` 基线
- 需求追溯：`knowledge/requirements/req-*.md`（KLL/EARS），`agent-spec trace <req-id>` 可查链路
- 配置样例 `shadow.toml.example` 与 `crates/shadow-cli/src/lib.rs` 的 `SAMPLE_CONFIG` 保持字节镜像
  （前者入库；后者是 `shadow config --init` 写出的正文，由
  `test_shadow_toml_example_is_byte_mirror_of_sample` 把守）；本地 `shadow.toml` 是各人的实际配置，gitignore，不参与镜像

## 合约驱动的执行流程（任何变动的唯一入口）

**旧方法已废止**：先改代码、事后补文档、「反正测试过了就行」。那套做法的产物就是
2026-11-01 删掉的 `specs/capabilities/`——3896 个场景里 99% 一个测试一个场景、30 份没有
边界段、1148 个选择器指向别的 crate 的测试、只有 69.6% 的测试被认领。合约沦为事后抄写，
既不驱动实现也不拦截缺陷。

**新方法**：合同先于代码。任何一条需求、一个 bug 修复、一次行为变更，都必须先落到
`specs/generated/<crate>.spec.md` 的场景里，再由场景驱动代码。判断标准很硬：
**如果这次改动在合约里找不到对应场景，那么它没有被定义过，不允许开始写代码。**

### 七步（前置，不是事后）

| 步 | 所有者 | 命令 | 门禁判据 |
| ---- | ---- | ---- | ---- |
| 1 写合同 | 人 + agent | 在 `specs/generated/<crate>.spec.md` 追加 Rule/场景 | **先于任何代码改动**；异常场景 ≥ 正常场景；每条 `那么` 必须能被一个具名测试判定 |
| 2 质量门 | 机器 | `agent-spec lint <spec> --min-score 0.7` | 必须 0.7 以上且 exit 0，不看工具默认 0.6 |
| 3 读合同 | agent | `agent-spec contract <spec>` | 读决策/边界/完成条件三重约束后**才开始写代码**；Forbidden 是绝对规则 |
| 4 自检循环 | agent | `agent-spec lifecycle <spec> --code . --format json` | fail → 读 evidence → 修**代码** → 重跑；每轮都要重跑到 0 fail 0 skipped |
| 5 守卫 | 机器 | `agent-spec guard --spec-dir specs/generated --code . --min-score 0.7` | 全仓一次验证；非递归，必须直指 `specs/generated`；skipped 计 not passing |
| 6 验收 | 人 | `agent-spec explain <spec> --format markdown` | 读合同级摘要（意图/边界/完成条件），不读 diff |
| 7 盖章归档 | 机器 | `agent-spec stamp <spec> --dry-run`，完成后 `agent-spec archive` | Git trailer 建立合同↔提交溯源 |

### 第 4 步纪律（不可协商）

lifecycle 失败时，**义务是修代码，不是改合同**。改合同让验证变绿是谄媚（sycophancy），
不是修复。确需修改合同（合同本身写错、或场景确实缺失）必须**先与用户沟通裁决**，之后
才可动。历史上每一次「为了让验证通过而放松场景」都在半年后变成一次线上缺陷。

### 按变动类型走的具体路径

**A. 新增需求**（新功能 / 新命令 / 新工具）
1. 先写 `knowledge/requirements/req-shadow-<NNN>.md`（EARS 条款 + Scenario）。父需求若列
   `## Child Requirements`，**每个 child 必须有独立文档**——只列不建会让
   `requirements graph --gate` 报 `dangling-child`（2026-11-01 补了 33 份欠账）。
2. 在 `specs/generated/<crate>.spec.md` 追加 Rule + 场景，`satisfies:` 加上该 REQ id
   （id 必须真实存在，编造 id 会被 lint 的 satisfies 守卫拦住）。
3. 走完七步第 2→7 步。代码在**第 3 步之后**才允许动笔。

**B. 修 bug**
1. 先在合约里找到该行为所属的 Rule/场景。**找不到 = 这个行为从未被定义**，先补场景
   （这是最重要的发现，别跳过）。
2. 场景的 `假设/当/那么` 要能复现这个 bug；把能复现的具名测试写进 `测试:` 块。
3. 写测试使其**先红**（证明它真的测到了这个 bug），再改代码使其变绿。
4. 第 4 步重跑该 crate 的 lifecycle：0 fail 0 skipped。

**C. 重构 / 行为不变的改动**
- 合约场景一行不改，第 4 步重跑必须仍全绿——这是「行为没变」的机械证明。
- 若必须改场景，说明行为其实变了，回到 A 或 B。

**D. 跨 crate 变动**
- 每个受影响的 crate 各自跑自己的 lifecycle，最后跑第 5 步全量守卫。
- 不要用「一个 crate 绿了」代表全仓绿。

### 禁止事项（这些行为本身即违规）

- 先写代码再补合约（事后抄写，合约失去驱动作用）。
- 场景指向不存在的测试、或指向测试夹具/辅助函数而非 `#[test]`（假见证）。判据：
  `cargo test --list` 里能查到的名字才算。
- 场景指向别的 crate 的测试（`过滤:` 按名字匹配，同名会同时命中两处，必须改名消除）。
- 「这个 crate 很小，跳过合约」——一 crate 一份合约，没有例外。
- 把 lifecycle 的 fail 归因于「反正不是我改的」——先修，归属只在会改变动作时一句话带过。

### 一次改动的验收清单（缺一不可）

```bash
agent-spec lint <spec> --min-score 0.7                                   # 第 2 步
agent-spec contract <spec>                                               # 第 3 步
agent-spec lifecycle <spec> --code . --format json                       # 第 4 步（单 crate）
cargo test -p <crate> && cargo fmt --check && cargo clippy -p <crate> --all-targets
agent-spec guard --spec-dir specs/generated --code . --min-score 0.7     # 第 5 步（全仓）
bash scripts/spec-gate.sh --staged                                       # 四 gate + 三结构守卫
agent-spec explain <spec> --format markdown                              # 第 6 步
agent-spec stamp <spec> --dry-run                                        # 第 7 步
```

零警告零错误才算完成；不允许「测试过了就提交」这种只跑一半的门。