# shadow-contract — 外部契约稳定性（034）

v1 后以下表面**冻结**，只能通过版本化迁移变更（禁止静默破坏）：CLI flags 与子命令语义、SDK 类型表面、session JSONL 格式、配置 schema、权限流语义、MCP 配置格式。每面有具名守卫：CLI=shadow-cli 活表面门、SDK wire 面=022 conformance 套件 + SDK Rust 类型面=shadow-sdk `tests/sdk_surface.rs` 结构守卫（`Surface::Sdk` v1 基线与 v2 签名变更已入台账）、session=本 crate 迁移链钉、config=features 目录未知键硬报错、permission=shadow-execpolicy 冻结流快照、MCP=shadow-config 配置词表快照。

## 模块

- `cli.rs` — 冻结 CLI 表面快照 + `contract_regression` 比对（活表面漂移即失败，按名字集合比对）；`shadow-cli` 改 flags/子命令必须同步这里
- `versioning.rs` — 破坏性变更登记：每个变更带版本号与迁移路径；版本号=该面目标 schema 版本（v1=冻结基线，各面一致）；会话双台账 `(version, kind)` 集合相等由守卫测试强制（首个 `EventRewrite` 步须同步扩登记面）
- `migration.rs` — session JSONL 加载时迁移（`migrate_session` 单变换，头行+事件行全过；事件行借入零拷贝；事件级步由 `StepKind::EventRewrite` 标记，变换随步携带——`event_step` 唯一构造口，`migrate_session` 按适用版本区间折叠应用，无事件级步时保持逐字零拷贝快路径；越界版本号不截断直接拒绝、存在的非整数 version 报 `BadHeader` 不折叠 v0）；`shadow-rollout` `read_session` 与列表事实扫描 `read_list_facts` 双面已接线
- `upstream.rs` — provider 上游兼容基线：钉住的 API 版本 → owner 模块映射，`excluded` 排除区变更报有意忽略，漂移即回归失败；`shadow-provider` 适配器改动必须同步

## 验证

```bash
cargo test -p shadow-contract                 # 全量 38 个（lib 内联 + 集成）
cargo test -p shadow-contract --test contract # 只跑冻结表面/迁移面，快循环
cargo clippy -p shadow-contract --all-targets
# 改本 crate 任何行为前：先在 specs/generated/shadow-contract.spec.md 补场景，再改代码。
agent-spec lifecycle --code . specs/generated/shadow-contract.spec.md   # 跨 crate 一律 --code .
```
