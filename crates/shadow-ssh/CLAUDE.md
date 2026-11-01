# shadow-ssh — 内置 SSH 客户端（030）

在远端主机执行命令与传输文件，**远端零安装**（plain `exec` + stdin/stdout 通道）。

## 要点

- 认证：系统密钥（`~/.ssh/id_*`）或 SSH agent（含 Windows named-pipe agent 路径）或口令（`SshEndpoint.password`，russh `authenticate_password`；值仅接受 `vault://` 引用，明文配置装载期双面拒绝——项目层安全键剥除记档、受信层解析面分类错误，文案零材料）；**密码永不落盘 / 永不入会话日志**（030 边界）
- 连接 / 认证 / 超时失败以类型化 `Error` 进入会话事件流；生产接线在 CLI（121）与 SDK 注入点（128），subagent 复制 ssh 会话状态
- 结果走正常 tool-result 预算与审计管道：`RemoteOutcome` 的 `output` 与任何 `tool_result` 同预算；日志过敏感键 redaction（消费面 `shadow_audit::sanitize_text`——批4b SS-5 归真：原注「单源 `shadow-protocol`」跳了一层，ssh 经 shadow-audit 的清洗管线，后者再消费 protocol 的敏感键词表）

## 验证

```bash
cargo test -p shadow-ssh --test ssh
cargo clippy -p shadow-ssh --all-targets
# 改本 crate 任何行为前：先在 specs/generated/shadow-ssh.spec.md 补场景，再改代码。
# 七步法见仓库根 AGENTS.md（合同先于代码；第 4 步失败只许修码，不许改场景）。
agent-spec lifecycle --code . specs/generated/shadow-ssh.spec.md   # 跨 crate 一律 --code .
```
