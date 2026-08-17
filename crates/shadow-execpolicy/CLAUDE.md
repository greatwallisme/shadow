# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# shadow-execpolicy — 三层权限模型（合约 007）

每个状态变更工具调用（CLI / SDK / subagent 全入口）都流经这一管道（032 接线不变量）。

## 模块与层次（按序求值）

- `rules.rs` — 第 1 层：显式规则（`.rules` 文件）：命令前缀 `allow` / `deny` + 网络端点规则
- `model.rs` — 第 2 层启发式分类 `safe` / `dangerous` / `unknown` + 第 3 层审批策略
  `ApprovalPolicy`：`never` / `ask`（默认）/ `granular`。危险操作默认 `ask`；
  用户一次批准可修正会话内 allowlist，同前缀不再重复询问
- **重定向敏感目标分类器（074）**：`redirect_targets`（单遍字节扫描提取全部重定向操作符的
  目标 token，与 `split_segments` 共享引号语义）+ `is_sensitive_redirect_target`（单源家族表
  `SENSITIVE_REDIRECT_FAMILIES`，按**类**而非实例前缀判定：系统路径 / 用户认证 / shell 启动配置 /
  工具链配置 / 定时任务族；`~`/`$HOME` 归一化，`..` 不逃逸）。命中判定 `Dangerous`（非 Ask），
  allowlist 已批准前缀也不得放行敏感重定向。**新增敏感目标族 = 只在表中加一条 + 测试行，
  禁止散落正则**（instance-list 三次复发：R6 `$()` / R7 `<()` / R8 重定向前缀清单）。
- `security.rs` — 安全敏感配置键白名单 `SecurityKey` / `SecurityKeyPolicy`（HLD §3.3）：
  只有 global/env/受信 local 层可设置，`shadow-config` 消费

## 边界

- `--no-approve` 类宿主策略必须真正短路 ask 流程（M4 评审发现过该旗标无效的断层）
- 权限决策事件落入会话 JSONL（`shadow-audit` 的数据源）
- 本 crate 不做清洗：sanitizer 永不授予权限，权限层永不清洗内容——两者互补（033）

## 验证

```bash
cargo test -p shadow-execpolicy
cargo clippy -p shadow-execpolicy --all-targets
agent-spec lifecycle --code crates/shadow-execpolicy specs/shadow-007-permission-model.spec.md
```
