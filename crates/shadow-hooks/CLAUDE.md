# shadow-hooks — 生命周期钩子系统（013）

## 模块

- `event.rs` — 16 个 v1 核心 `HookEvent`
- `registry.rs` — `HookSpec`；钩子只可见 `allowed_env_vars` 白名单环境变量（秘密不泄漏给钩子命令）
- `runner.rs` / `http.rs` — 执行器（HTTP 走 `shadow-protocol` 单源客户端，081）

## 语义

- 4 种 `HookCommand`：`command` / `prompt` / `http` / `agent`
- 决策：`pre_tool_use` 可 `block` 工具或 `rewrite` 其输入（公告缺 `input` 不算改写）；`blocked` 在 `continue_on_block` 时软化为 `continue`。公告前提：决策 JSON 必须占据 stdout 全部内容，其他输出走 stderr——stdout 前置其他输出时决策被丢弃并记警告（`config_change` exit 2 veto 已退役：该事件 v1 无派发面，配置侧拒绝，见 184 F2）
- 失败：`FailedAbort` 停止操作与后续钩子；`FailedContinue` 继续；超时 kill 走进程组（对齐 lua，组 id 转换失败即放弃、fail-closed）
- 执行：`sync`（awaited）或 `async`/`asyncRewake`（后台）；支持 `once` 配额与每钩子 `timeout`；rewake 记录存储有帽（`REWAKE_RECORD_CAP`，丢最旧）；`reap_at_exit` 仅限退出路径调用（不真取消任务）

## 验证

```bash
cargo test -p shadow-hooks --test four_kinds
cargo clippy -p shadow-hooks --all-targets
agent-spec lifecycle --code crates/shadow-hooks specs/shadow-013-hooks-system.spec.md
```
