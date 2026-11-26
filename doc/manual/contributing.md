# 贡献者指南

面向要改 shadow 代码或合约的人。使用者请从 [README.md](README.md) 开始。

**这里的一切都以 `AGENTS.md`（仓库根）及各 crate 的 `CLAUDE.md` 为准**；本文只是把它们
与 `specs/`、`scripts/` 的事实串成一条可执行的路径。

## 1. 环境

| 项 | 值 |
| --- | --- |
| Rust | **1.96.0**（`rust-toolchain.toml` 钉死；MSRV 同为 1.96） |
| 组件 | `clippy`、`rustfmt` |
| agent-spec | `cargo install agent-spec --locked`（本仓实测 1.4.0） |
| 静态分发二进制 | 前置 `musl-tools` + `cmake` |
| macOS / Windows | 同源构建；进程组 kill 与 named-pipe SSH agent 是平台特例，须平台门控 |

CI 把工具链版本与本地钉在同一处，**不要**在 CI 里装 `@stable`——那会让新 clippy lint
落到没改过的代码上。

## 2. 硬性纪律（违反即打回）

- **零警告零错误**才算完成。`cargo clippy --workspace --all-targets` 在 pedantic /
  cargo / restriction 组下必须干净。
- **禁 file 级 `#![allow]` / `#![expect]`**；item 级必须带 reason。
- **禁 `unwrap()` / `todo!()` / `unimplemented!()`**；禁占位 / mock 代码。
- **不用 emoji**；运行时文案的判据是「用户能否据此判断或行动」。
- **mlua 必须带 `vendored`**（内嵌 Lua 源码，不依赖系统 Lua）。
- **平台同源**：任何依赖 / 路径 / 特性都要考虑 linux / macOS / windows 三平台。
- **破坏性 schema 变更必须** `CURRENT_SESSION_VERSION` bump + `shadow-contract` 迁移步骤
  配对，禁止静默替换。
- **加新依赖前先查该库最新文档**，别凭旧认知用。

## 3. 合约驱动：先合约后代码

**判断标准很硬**：如果这次改动在合约里找不到对应场景，那么它没有被定义过，不允许开始
写代码。

落点只有两种，不得在 `specs/` 顶层新建 task 合约（`specs/project.spec.md` 是唯一例外，
由顶层锁守着）：

- `specs/generated/<crate>.spec.md` —— 活合约与新增场景/Rule 的**唯一落点**（一 crate 一份）
- `.agent-spec/archive/specs/shadow-NNN-*.spec.md` —— task 合约的最终归宿

### 3.1 按变动类型走

| 类型 | 步骤 |
| --- | --- |
| **A 新增需求** | ① 先写 `knowledge/requirements/req-shadow-<NNN>.md`（EARS + Scenario）；父需求列了 `## Child Requirements` 的，**每个 child 必须有独立文档**，否则 `requirements graph --gate` 报 `dangling-child` ② 在对应 crate 的活合约追加 Rule + 场景，`satisfies:` 填该 REQ id（必须真实存在）③ 走完下面七步 |
| **B 修 bug** | ① 先在合约找到该行为所属的 Rule/场景；**找不到 = 从未被定义**，先补场景 ② 场景的 `假设/当/那么` 要能复现这个 bug ③ 写测试使它**先红**，再改代码变绿 ④ 重跑该 crate 的 lifecycle |
| **C 重构** | 合约一行不改，重跑 lifecycle 必须仍全绿——这就是「行为没变」的机械证明。若必须改场景，说明行为其实变了，回到 A 或 B |
| **D 跨 crate** | 每个受影响的 crate 各自跑 lifecycle，最后跑全量 `guard` |

### 3.2 七步

| 步 | 命令 | 判据 |
| --- | --- | --- |
| 1 写合同 | 编辑 `specs/generated/<crate>.spec.md` | 先于任何代码改动；**异常场景 ≥ 正常场景**；每条 `那么` 能被一个具名测试判定 |
| 2 质量门 | `agent-spec lint <spec> --min-score 0.7` | ≥ 0.7 且 exit 0（**不看工具默认的 0.6**） |
| 3 读合同 | `agent-spec contract <spec>` | 先读决策 / 边界 / 完成条件；**Forbidden 是绝对规则** |
| 4 自检循环 | `agent-spec lifecycle <spec> --code . --format json` | 0 fail 0 skipped；fail → 读 evidence → **修代码** → 重跑 |
| 5 守卫 | `agent-spec guard --spec-dir specs/generated --code . --min-score 0.7` | 全仓一次；非递归；skipped 计 not passing |
| 6 验收 | `agent-spec explain <spec> --format markdown` | 人读合同级摘要，不读 diff |
| 7 盖章 | `agent-spec stamp <spec> --dry-run`，完成后 `agent-spec archive` | Git trailer 建立合同↔提交溯源 |

**第 4 步纪律不可协商**：lifecycle 失败时义务是**修代码，不是改合同**。为了让验证变绿而
放松场景叫谄媚，不是修复。确需改合同，先与 operator 裁决。

### 3.3 写合约的格式硬要求

- **`### Forbidden` 的每一项必须写成单行**：agent-spec 的解析器只取 `- ` 开头的行，跨行
  续写会被静默丢弃，`contract` / `explain` 渲染成半句话。
- **选择器必须只命中本 crate 的测试**：`过滤:` 按名字匹配、分不清同名测试。同名会同时
  命中两处，被 selector-ownership 守卫拦下。
- **能力合约的边界不写路径 glob**：`guard` 把同一份变更集套给目录内全部合约，per-crate
  glob 会让任一单 crate 提交把其余全部判 `not covered`。对显式 change set 的机械执法属
  task 层契约。
- **场景指向的测试必须是 `#[test]`**，不能是夹具 / 辅助函数；判据是
  `cargo test --list` 里查得到名字。

## 4. 门禁与 CI

### 4.1 `scripts/spec-gate.sh`

```bash
bash scripts/spec-gate.sh --staged   # pre-commit：四 gate + 结构守卫（秒级、无 cargo）
bash scripts/spec-gate.sh --full     # CI：加上 agent-spec audit
```

四 gate：`lint` → `lint-knowledge --gate` → `requirements graph --gate` → `requirements plan --gate`。

三个结构守卫（都是 python 内联）：

| 守卫 | 抓什么 |
| --- | --- |
| satisfies 归属 | 活合约的 `satisfies` 指向 `knowledge/` 里不存在的 REQ id（含 `## Child Requirements` 列出的 child） |
| selector ownership | 选择器 dangling / 只定义在别的 crate / 同名歧义（`过滤:` 按名字匹配的已知缺陷） |
| 顶层锁 | `specs/` 顶层活合约数必须恰为 1（`project.spec.md`） |

`--staged` 与 `--full` 之外的任何参数都会**大声失败**（拼错 `--stage` 不会被当成 `--staged`）。

### 4.2 pre-commit 与 CI

- `.githooks/pre-commit` 只跑 `--staged`：它是「spec 文档假绿」的**静态网**，不做全量验证。
- CI（`.github/workflows/spec.yml`）分三个 job：
  - `spec-gates`：`spec-gate.sh --full`（四 gate + audit + 三结构守卫，秒级）。
  - `test`：`fmt --check` + `clippy -D warnings` + `cargo nextest run --workspace --profile ci`
    + `cargo test --workspace --doc`（nextest 不跑 doctest，所以单独一步）。
  - `webui-browser`：仅 `schedule`（每日）与 `workflow_dispatch` 触发，跑真浏览器套件。
- **CI 的 `test` job 排除两组测试**（`.config/nextest.toml` 的 `ci` profile），
  理由都是「在默认 runner 上必然红而非信号」，且排除发生在 **CI 调用层**——不给源
  码加 `#[ignore]`：
  1. **四个浏览器二进制**：要真 Chromium，且截图基线依赖宿主字体栈。两个截图测试是
     `specs/generated/shadow-server.spec.md` 的合约见证，`#[ignore]` 会让本地
     lifecycle 把它们算成 skipped（=not passing）。
  2. **`shadow-cli::pty_e2e`（68 个）**：每个都在 util-linux `script` 造的 pty 里
     启动真 `shadow` 二进制，而 runner 上那个 pty 给不出终端——子进程打印
     `interactive mode requires a terminal` 后退出（CI 日志实证：除一个不 spawn 的
     测试与一个纯 mock gateway 测试外，67 个全红；不是慢——本地 `taskset -c 0,1`
     2.1 秒过，把首屏等待从 10 s 放宽到 30 s 也毫无变化）。
- **本地标准不因此降低**：排除只写在 `ci` profile。AGENTS.md 让贡献者跑的
  `cargo test --workspace`、以及 `cargo nextest run --profile default`，都仍然执行
  全部 68 个 pty 测试与全部浏览器测试（实测 `nextest list -p shadow-cli`：
  `default` 68 个 pty_e2e、`ci` 0 个）。
- **全量验证（`cargo test` / `clippy` / `lifecycle`）由提交者在提交流程里先行跑过**，
  hook 不重复。别指望 hook 替你跑测试。

### 4.3 一次改动的验收清单

```bash
agent-spec lint <spec> --min-score 0.7                                   # 第 2 步
agent-spec contract <spec>                                               # 第 3 步
agent-spec lifecycle <spec> --code . --format json                       # 第 4 步（单 crate）
cargo test -p <crate> && cargo fmt --check && cargo clippy -p <crate> --all-targets
agent-spec guard --spec-dir specs/generated --code . --min-score 0.7     # 第 5 步（全仓）
bash scripts/spec-gate.sh --staged                                       # 四 gate + 三守卫
agent-spec explain <spec> --format markdown                              # 第 6 步
agent-spec stamp <spec> --dry-run                                        # 第 7 步
```

零警告零错误才算完成；只跑一半不算。

## 5. 冻结表面：`shadow-contract`

v1 之后以下六个表面**冻结**，只能通过版本化迁移变更：

| `Surface` | 守卫在哪 |
| --- | --- |
| `Cli` | `shadow-cli` 活表面门（`test_cli_contract_stable`，活 vs 冻结快照按名字集合比对） |
| `Sdk` | `shadow-sdk` 的 `tests/sdk_surface.rs`（Rust 类型面）+ conformance 套件（wire 面） |
| `Session` | `shadow-contract` 的迁移链 + 钉住的版本断言 |
| `Config` | features 目录的未知键硬报错 + 本 crate 登记 |
| `Permission` | `shadow-execpolicy` 测试里的冻结流快照 |
| `Mcp` | `shadow-config` 测试里的配置词表快照 |

改动对应的面时：

- **改 CLI flags / 子命令语义** → 同步 `shadow-contract/src/cli.rs` 冻结快照。
- **provider 上游 API 变更** → 同步 `shadow-contract/src/upstream.rs` 基线。
- **破坏性会话 schema 变更** → `CURRENT_SESSION_VERSION` bump + 迁移步骤 + `versioning.rs`
  登记（每个变更带版本号与迁移路径）。

### 5.1 会话迁移的两条约束

- **加载时先迁移再使用**：`migrate_session` 是单变换，头行与事件行全过。
- **越界版本号不截断直接拒绝**；非整数 version 报 `BadHeader`。
- **双台账 `(version, kind)` 集合相等**由守卫测试强制——首个 `EventRewrite` 步必须同步
  扩登记面。

## 6. 测试

### 6.1 组织

- 单元测试内联 `#[cfg(test)] mod tests;` 在同 crate 的 `tests.rs`。
- 集成测试在该 crate 的 `tests/` 下。
- 场景 `那么` 必须被具名测试判定，且测试必须真的证明该场景。

### 6.2 资源回收（用 `shadow-testkit`）

夹具会在 `/tmp` 建目录，可能起真实子进程（Chromium、`shadow serve`）。它们必须在**三条
退出路径**上都回收：

| 路径 | 承担者 |
| --- | --- |
| 正常返回 / 断言 panic（unwind） | `TempDir` 的 `Drop`（本仓 panic 保持 unwind） |
| 测试二进制被 SIGKILL | **下一次运行创建同族资源时**的 `reap_stale`（创建是唯一必经点） |
| 子进程比父进程活得久 | `die_with_parent`（Linux `prctl(PR_SET_PDEATHSIG)`；其他平台是无操作） |

两条关键不变量：

- **归属判据是目录名编码的属主 pid，不是年龄**。`-p12abc` 不得读作 pid 12；年龄分不清
  「被 kill 的死运行」与「正在慢跑但仍存活的运行」。
- **属主存活即不动**；`EPERM` 一律判存活（探测存在性，不是可信号性）。

`shadow-testkit` **只进 `[dev-dependencies]`**，不得进入生产依赖图。进程组 kill 的单源在
`shadow-protocol` 的 `kill_process_group_tree`，别在本 crate 建第二份。

### 6.3 跑测试

```bash
cargo test --workspace
cargo test -p shadow-core test_name     # lib 内联与集成同名都跑
cargo test -p shadow-cli --test cli_contract  # 改 CLI 表面后必跑（冻结表面回归）
```

**信任门陷阱**：`SHADOW_TRUST_PROJECT` 会被 spawn 的子进程继承，trust 语义集成测试（默认
未受信）必须显式 `env_remove`，否则产生机器相关假失败。

## 7. agent-spec 的射程限制（实测，别重踩）

- **`lifecycle` 只吃单个 spec**：多给路径即 `unexpected argument`，glob 也不展开。`lint`
  才支持 `*.spec.md` 批量。
- **成本 ≈ 0.365 s × 场景数，与每场景选择器数无关**。省时间的唯一杠杆是**按行为归场景、
  让一条场景挂它全部的见证测试**，不是砍选择器。
- **`lifecycle` 触发条件二刀**：只在**改动 spec 场景语义**（增删改场景/选择器/Rule）时跑。
  纯代码改动不跑，门禁 = `cargo test` + `clippy` + `fmt` + `spec-gate.sh`。
- **`guard` 全量实测约 22 分钟**（32 份合约、1261+ 场景）：必须 `setsid nohup` 后台跑再
  轮询日志，别用前台超时等它。
- **批量循环要拆到单次 10 分钟以内**，否则会被工具超时整组杀掉，表现为**静默中断**（输出
  文件 0 字节，连循环里的 `echo` 都不回显）。

## 8. 新增功能时的自问清单

1. 这条需求有没有 REQ 文档？父需求下的 child 是否各自有独立文档？
2. 活合约里有对应场景吗？异常场景是否 ≥ 正常场景？
3. 场景挂的测试是否 `#[test]`、是否只命中本 crate、是否真的证明了它？
4. 改动碰到冻结表面了吗？碰了就要同步 `shadow-contract`。
5. 改动碰到缓存前缀了吗？（system prompt 拼装 / 工具表 / 指令注入次序 / `FlagState`）
   碰了要确认 `test_flag_flip_preserves_request_bytes` 仍绿。
6. `cargo fmt --check` / `clippy --all-targets` / `cargo test` 是否零警告零错误？
7. 临时文件是否落在 `/tmp` 且用 `shadow-testkit` 回收？

## 9. 参考

- `AGENTS.md`（仓库根）— 完整纪律条文
- `crates/<crate>/CLAUDE.md` — 动某个 crate 前先读
- `doc/dev-plan.md` — 权威进度源
- `specs/generated/` — 活合约
- `knowledge/requirements/` — EARS 需求
- `scripts/spec-gate.sh` — 门禁脚本头注
