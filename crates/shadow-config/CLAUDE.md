# shadow-config — shadow.toml 六层合并 + 安全键白名单（008/019）

## 模块

- `layers.rs` — 合并优先级（低 → 高）：`default → managed → global → project → local → env`；环境层由 `SHADOW_*` 变量喂入。**项目层永远不能覆盖安全敏感键**（键面定义在 `shadow-execpolicy` `security.rs`）；只有受信 gitignored `.shadow.local/` 与 managed/global/env 层可设置
- `reload/` — 热重载（019/228）：`watcher.rs` notify 防抖观察器（**写族事件白名单**：仅 Create/Remove/Modify(Data|Name|Any) 入防抖核——Access/Open/Metadata 类被丢弃，228 冒烟实证 reload 轮自身读扫的 Access(Open) 事件会自喂成 113 轮零变更自持循环）+ `report.rs` 变更范围分类 + skills/agents/config diff 原语（`reload_skills`/`reload_agents`/`config_changes`/`fingerprint_skill`）；`config_change` 生产者=228 reload apply face（core 外派发，`externally_produced_events` 单源），其余三无生产者事件仍拒配；exit 2 veto 已退役（2026-09-23）

## 边界

- 项目未受信（`projectTrust`）前，其 instructions 不暴露、敏感内容不读取
- 序列化输出中安全键值替换 `<redacted>`（清单单源 `shadow-protocol`）
- 配置 schema 受 shadow-034 契约冻结：v1 后只能走版本化变更

## 验证

```bash
cargo test -p shadow-config
cargo clippy -p shadow-config --all-targets
agent-spec lifecycle --code crates/shadow-config specs/shadow-008-config-layer.spec.md
```
