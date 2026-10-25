2026-10-25

# shadow 全模块结构优化总索引

本索引是 `doc/review/opt-*.md` 这一批文档的入口。每个模块一份文件，互不覆盖，
每份都是**只做优化、不做简化**的施工方案：能力和行为一条不减，只重排结构。

## 一、测量口径（先读这一节，否则所有数字都不可信）

初版统计出现过两次取样错误，最终数据按下面的口径重算：

| 项 | 值 | 说明 |
| --- | --- | --- |
| 工作区 `.rs` 总行 | 307,639 | 含测试 |
| 真实生产 LOC | **139,224** | 排除 `crates/*/tests/`、`src/tests.rs`、`*_e2e.rs`、`invariant_guards.rs`，以及每个文件内 `#[cfg(test)] mod` 起的整段 |
| 被排除的测试行 | 168,415 | 占 55% |

采样脚本必须按 `#[cfg(test)]` 的**花括号块**整段屏蔽，而不是取「首次出现处的行号」
截断——早期版本按行号截断，把 `agent/mod.rs` 的 20,001 行当成生产代码（实际 11,584），
把 3,462 行之后的测试算进 `store.rs`，整体虚高 2.2 倍。

## 二、模块清单

| 文档 | 范围 | 生产 LOC | 结论 |
| --- | --- | --- | --- |
| [opt-provider.md](opt-provider.md) | `shadow-provider` | 5,319 | **最高优先级**：可靠性外壳三份副本，且已漂移 |
| [opt-core-agent.md](opt-core-agent.md) | `shadow-core` 的 `agent/` 面（含压缩簇统一 pipeline，第五节） | 约 21,400 | `AgentLoop` 70 字段，impl 分裂 5 文件、可越界写；压缩 7 个分支各自写回同一簇状态 |
| [opt-core-tooling.md](opt-core-tooling.md) | `shadow-core` 的 `tooling/` + `tools/` 面 | 约 15,600 | `ToolContext` 32 字段，端口与数据混挂一处 |
| [opt-cli.md](opt-cli.md) | `shadow-cli` | 24,632 | 中央协调器；3 个函数占 45% 行数 |
| [opt-lock-policy.md](opt-lock-policy.md) | 全仓跨 crate | — | 锁中毒三种策略并存（72 / 13 / 25） |
| [opt-hooks.md](opt-hooks.md) | `shadow-hooks` | 2,566 | `AsyncTask` 20 字段，12 组双向 clone |
| [opt-flags.md](opt-flags.md) | `shadow-flags` | 484 | `/experimental` 路径上 4 个锁 panic 面 |
| [opt-tui.md](opt-tui.md) | `shadow-tui` | 11,745 | 架构合规；仅缓存簇归并 |
| [opt-config.md](opt-config.md) | `shadow-config` | 4,732 | 无结构问题，是其它 crate 的参照标准 |
| [opt-rollout.md](opt-rollout.md) | `shadow-rollout` | 3,958 | clone 密度最高但全部合法；两个方案实测否决 |

各文档的最终判断分三类：

| 判断 | 文档 |
| --- | --- |
| **需要结构改造** | opt-provider / opt-core-agent / opt-core-tooling / opt-cli / opt-lock-policy / opt-hooks / opt-flags |
| **仅局部优化** | opt-tui（缓存簇） |
| **保持现状**（文档记录为什么不用动） | opt-config / opt-rollout |

## 三、六类教科书反模式的审计结论

按 `rust-design-patterns` 技能逐条对照，结论是**基本干净**——真正的病不在这些条目上。

| 反模式 | 结论 | 证据 |
| --- | --- | --- |
| Clone 为绕借用检查器 | 不成立 | 生产段 clone 0–19.2/k；抽样全是合法所有权需求（写 `path`/`session_id` 字段、状态快照）。全仓 0 处 `mem::take`/`mem::replace`，说明没有靠 clone 硬扛枚举变换 |
| `Deref` 模拟继承 | 合规 | 全仓仅 1 处：`crates/shadow-diag/src/lib.rs:322` `DiagHandle -> DiagShare`，是智能指针语义（handle 指向共享状态），属允许情形 |
| `#![deny(warnings)]` | 合规 | 0 处；58 处 `#[expect]` 全部带 `reason`（唯一例外是注释文字，非真实属性） |
| `&String`/`&Vec`/`&PathBuf` 签名 | 合规 | 2 处，噪声级 |
| 不必要的 `Box<T>` | 合规 | 未发现 |
| `panic!` 代替 `Result` | 大部分合规 | 早期报的 70/k 是测试段污染；真实最高 `webui` 34/k、`contract` 24.7/k，逐条看过都是不可失败点（内嵌资源、出厂 changelog 注册）。**例外见 opt-flags.md** |

## 四、真正的四个结构性病灶

1. **provider 可靠性外壳三份副本**（opt-provider.md）——同一个不变量维护三遍，
   且已经出现行为漂移。2026-10-22 的 review fix 和 `8f32982` 的 breaker 修复都
   必须同步改三处，这就是复发条件的来源。
2. **两个上帝对象 + 压缩分支各自写回**（opt-core-agent.md / opt-core-tooling.md）——
   `AgentLoop` 70 字段、`ToolContext` 32 字段，每个新契约往里加一个字段；
   压缩的 7 个分支（`compact_for_turn` / `compact_session` / `manual_compaction_round` /
   `compact_partial_session` / `auto_round_racing_cancel` / `run_recovery_compaction` /
   `apply_compaction_outcome`）各自改同一簇状态。
3. **CLI 中央协调器**（opt-cli.md）——`interactive.rs` 生产段 11,021 行，
   直接引用 26 个 crate 的 2,000+ 处符号。
4. **锁中毒策略三分**（opt-lock-policy.md）——同一个问题三套答案，clippy 抓不到。

## 五、不在本批范围的模块

以下 crate 经测量无结构问题，不单独立项（测量数据见各节说明）：

`shadow-protocol`（依赖 0，单源真源）、`shadow-lua` / `shadow-diag` / `shadow-sandbox`
（cfg 全在平台门控模块内，符合三平台同源纪律）、`shadow-lsp`、`shadow-mcp`、
`shadow-instructions`、`shadow-ssh`、`shadow-vault`、`shadow-audit`、`shadow-skills`、
`shadow-memory`、`shadow-commands`、`shadow-execpolicy`、`shadow-sanitize`、
`shadow-frontmatter`、`shadow-webui`、`shadow-sdk`、`shadow-contract`、`shadow-agents`、
`shadow-server`。

## 六、施工顺序

按「收益 / 风险」排序，每项都是能力全集保留的结构重排：

1. opt-core-agent.md 第五节（压缩簇统一 pipeline）—— 是 agent 面其余步骤的前置
2. opt-provider.md —— 收益最高，掐掉复发条件
3. opt-lock-policy.md —— 成本最低，全仓统一答案
4. opt-hooks.md —— 有界、可一次做完
5. opt-flags.md —— 单文件，panic 面
6. opt-core-tooling.md —— `ToolContext` 端口分组
7. opt-core-agent.md —— `AgentLoop` 状态机切分（第一至四节）
8. opt-cli.md —— 装配层抽出
9. opt-tui.md —— 缓存簇归并（唯一实际改动）
10. opt-config.md / opt-rollout.md —— 结论是保持现状，文档记录实测依据

## 七、验证纪律

任何一项动工，必须走完：

```bash
cargo clippy --workspace --all-targets     # 零警告是硬性标准
cargo fmt
cargo test --workspace --no-fail-fast
agent-spec lifecycle --code . specs/capabilities/<所属 crate>.spec.md
```

provider 类改动还要额外跑 `agent-spec lint --min-score 0.7 specs/capabilities/*.spec.md`，
因为 `specs/capabilities/shadow-provider.spec.md` 里有 20+ 条场景的 `过滤:` 选择器
绑在具体测试名上，重构时测试名一旦变化，这些场景会静默失去覆盖。
