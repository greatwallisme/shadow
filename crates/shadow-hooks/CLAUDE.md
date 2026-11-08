# shadow-hooks — 生命周期钩子系统（013）

> 使用者文档见同目录 [README.md](./README.md)（配置、事件词汇表、决策公告、示例与排错）。

## 模块

- `event.rs` — 23 个 v1 核心 `HookEvent`（合约 229 词汇表扩容：+post_tool_batch/notification/task_created/task_completed/file_changed；合约 230：+cwd_changed（/cd 原语生产）；合约 232：+dir_added（/add-dir 应用面生产）；三分区 21 可达+2 宿主外生产+0 不可达）
- `registry.rs` — `HookSpec`；钩子只可见 `allowed_env_vars` 白名单环境变量（秘密不泄漏给钩子命令）
- `runner.rs` / `http.rs` — 执行器（HTTP 走 `shadow-protocol` 单源客户端，081）；`VaultResolver` trait + `with_vault`：hook env 与 HttpHook header 值的 `vault://` 引用在派发前解析（非引用值逐字节不变；解析失败走 `failure_policy`，上浮文案只带引用名）

## 语义

- 4 种 `HookCommand`：`command` / `prompt` / `http` / `agent`
- 决策（079 矩阵单源 `allowed_decisions`，229 修订）：`pre_tool_use` 可 `block`/`rewrite`；`stop`/`subagent_stop` 可 `block`（continuation 语义，消费方带连续帽）；`post_tool_use` 可 `feedback`（block+reason 公告解析为 `HookDecision::Feedback`）；其余事件公告按 `Ran` 记录。公告前提：决策 JSON 必须占据 stdout 全部内容，其他输出走 stderr；`config_change` veto 已退役
- 失败：`FailedAbort` 停止操作与后续钩子；`FailedContinue` 继续；超时 kill 走进程组（对齐 lua，组 id 转换失败即放弃、fail-closed）
- 执行：`sync`（awaited）或 `async`/`asyncrewake`（后台）；支持 `once` 配额与每钩子 `timeout`；rewake 记录存储有帽（`REWAKE_RECORD_CAP`，丢最旧）；`reap_at_exit` 仅限退出路径调用（不真取消任务）

## 验证

```bash
cargo test -p shadow-hooks                    # 全量 101 个（lib 内联 + 集成）
cargo test -p shadow-hooks --test four_kinds  # 只跑四类 HookCommand，快循环
cargo clippy -p shadow-hooks --all-targets
# 改本 crate 任何行为前：先在 specs/generated/shadow-hooks.spec.md 补场景，再改代码。
agent-spec lifecycle --code . specs/generated/shadow-hooks.spec.md   # 跨 crate 一律 --code .
```
