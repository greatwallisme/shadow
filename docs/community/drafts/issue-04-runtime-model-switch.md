# 运行时 /model 切换：仿 /effort 的 SubmitRoute 模式，含缓存冷启动显式确认

## 动机与场景

长会话需要中途换模型：轻任务用小模型省钱、难题换强模型、某供应商持续 429 时切备用。当前只能退出 → 改 `shadow.toml` → `--resume`，流程割裂。

## 现状（功能缺口的证据）

- 模型在会话装配时一次固化：`build_provider_for_profile`（`crates/shadow-cli/src/run.rs:105-130`）→ `provider.model().to_owned()`（`crates/shadow-cli/src/assembly/mod.rs:154-160`）；Provider trait 只读 `fn model(&self) -> &str`（`shadow-provider/src/provider.rs:342`）。
- 无切换入口：`SubmitRoute` 枚举有 `/effort`（`interactive/submit.rs:256-259`）但无 Model 变体（`submit.rs:217-330`）；`/reload` 把 provider 列为 Restart-scope 只报告不应用（`crates/shadow-cli/src/reload.rs:8-11`）。

## 提案

交互形态：`/model`（无参列出候选并显示当前）、`/model <provider或model名>` 切换（下一轮生效）、`/model -` 回到上一个。候选来自配置中已声明的 `[provider.<name>]` 条目，不现场改凭据。

实现路径（复用现成模式）：

1. 新 `SubmitRoute::Model` 变体 + `interactive/routes.rs:136-158` 分发（对照 `/effort`，contract 182）。
2. `Provider::set_model`，照 `set_effort` 模板（`openai/mod.rs:422-424`），三 adapter 各自同步。
3. 会话侧记录走既有 fork 模式 `store.fork(sid, agent.model(), ..)`（`interactive/commands.rs:302-304,536`）。
4. 切换确认：换模型 = 请求形状变化 → 缓存前缀 fork、整段前缀冷启动（`subagent/mod.rs:2464-2473` 注释明示）。切换前必须向用户明示冷启动成本并要求确认，取消则不变——不静默切换，守住缓存命中率 ≥99% 的第一法则。

## 落点判断

- 影响 crate：shadow-cli、shadow-provider、shadow-commands（命令注册）、shadow-rollout（若会话头需记录模型变更）。
- 冻结表面：Cli（新子命令语义 → 同步 `shadow-contract/src/cli.rs` 快照 + cli_contract 回归）；Session（会话头新增记录是否需要 `CURRENT_SESSION_VERSION` 迁移，走 fork 路径则复用现有记录）。
- 缓存前缀：触碰（上述第 4 点内建确认）。
- 三平台：无平台特例。

## 验收设想

1. `/model` 列出候选与当前模型；切换后下一轮请求 model 字段变更（具名测试断言请求体）。
2. 切换时出现冷启动确认，取消则请求不变（具名测试）。
3. resume 后模型变更历史可查（会话事件可判定）。
4. `test_flag_flip_preserves_request_bytes` 语义保持。
