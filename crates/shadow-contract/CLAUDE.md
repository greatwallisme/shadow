# shadow-contract — 外部契约稳定性（034）

v1 后以下表面**冻结**，只能通过版本化迁移变更（禁止静默破坏）：CLI flags 与子命令语义、SDK 类型表面、session JSONL 格式、配置 schema、权限流语义、MCP 配置格式。

## 模块

- `cli.rs` — 冻结 CLI 表面快照 + `contract_regression` 比对（活表面漂移即失败）；`shadow-cli` 改 flags/子命令必须同步这里
- `versioning.rs` — 破坏性变更登记：每个变更带版本号与迁移路径
- `migration.rs` — session JSONL 加载时迁移（事件保全；未知未来版本拒绝）；`shadow-rollout` resume 接线调用
- `upstream.rs` — provider 上游兼容基线：钉住的 API 版本 → owner 模块映射，漂移即回归失败；`shadow-provider` 适配器改动必须同步

## 验证

```bash
cargo test -p shadow-contract --test contract
cargo clippy -p shadow-contract --all-targets
agent-spec lifecycle --code crates/shadow-contract specs/shadow-034-contract-stability.spec.md
```
