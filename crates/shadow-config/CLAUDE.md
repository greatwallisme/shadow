# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# shadow-config — 配置层：shadow.toml 合并 + 安全键白名单（合约 008/019）

## 模块

- `layers.rs` — 合并优先级（低 → 高）：`default -> managed -> global -> project -> local -> env`。
  环境层由 `SHADOW_*` 变量喂入，永远在 project 层之上。**项目层永远不能覆盖安全敏感键**
  （`provider.*.api_key*`、`telemetry.*`、`audit.*`、`sandbox.force`、`permissions.autoMode`；
  键面定义在 `shadow-execpolicy` `security.rs` 的 `SecurityKey`/`SecurityKeyPolicy`）；
  只有受信 gitignored `.shadow.local/` 层与 managed/global/env 层可以设置它们
- `reload/` — 热重载（019）：`watcher.rs` notify 防抖观察器（编辑器写爆发合并为单变更）、
  `report.rs` 变更范围分类（skill/agent/…）与报告；钩子 `config_change` exit 2 可否决变更
  （否决语义在 `shadow-hooks` runner）

## 边界

- 项目未受信（`projectTrust`）前，其 instructions 不暴露、敏感内容不读取
- 序列化输出中安全键值替换为 redaction 标记（`<redacted>`），敏感键清单单源在 `shadow-protocol`
- 配置 schema 受 shadow-034 契约冻结：v1 后只能走版本化变更

## 验证

```bash
cargo test -p shadow-config
cargo clippy -p shadow-config --all-targets
agent-spec lifecycle --code crates/shadow-config specs/shadow-008-config-layer.spec.md
```
