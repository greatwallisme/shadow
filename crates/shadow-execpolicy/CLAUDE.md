# shadow-execpolicy — 三层权限模型（007）

每个状态变更工具调用（CLI / SDK / subagent 全入口）都流经这一管道（032 接线不变量）。

## 模块与层次（按序求值）

- `rules.rs` — 第 1 层：显式规则（`.rules` 文件）：前缀 `allow` / `deny` + 网络端点规则
- `model.rs` — 第 2 层启发式 `safe` / `dangerous` / `unknown` + 第 3 层 `ApprovalPolicy`：`never` / `ask`（默认）/ `granular`；用户一次批准可修正会话内 allowlist
- 重定向敏感目标（074）：`redirect_targets` + `is_sensitive_redirect_target` 单源家族表 `SENSITIVE_REDIRECT_FAMILIES`，按**类**判定（系统/认证/shell 启动/工具链/定时任务），命中即 `Dangerous`，已批准前缀也不放行。**新增敏感族 = 表加一条 + 测试行，禁止散落正则**（instance-list 三次复发：R6 `$()` / R7 `<()` / R8 重定向前缀）
- `security.rs` — 安全敏感配置键白名单 `SecurityKey` / `SecurityKeyPolicy`（HLD §3.3），`shadow-config` 消费

## 边界

- `--no-approve` 类宿主策略必须真正短路 ask 流程（M4 评审发现过该旗标无效的断层）
- 权限决策事件落入会话 JSONL（`shadow-audit` 数据源）；本 crate 不做清洗——sanitizer 永不授予权限，权限层永不清洗内容（033）

## 验证

```bash
cargo test -p shadow-execpolicy
cargo clippy -p shadow-execpolicy --all-targets
# 改本 crate 任何行为前：先在 specs/generated/shadow-execpolicy.spec.md 补场景，再改代码。
# 七步法见仓库根 AGENTS.md（合同先于代码；第 4 步失败只许修码，不许改场景）。
agent-spec lifecycle --code . specs/generated/shadow-execpolicy.spec.md   # 跨 crate 一律 --code .
```
