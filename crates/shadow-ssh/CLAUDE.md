# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# shadow-ssh — 内置 SSH 客户端（合约 030）

在远端主机执行命令与传输文件，**远端零安装**（plain `exec` + stdin/stdout 通道）。

## 要点

- 认证：系统密钥（`~/.ssh/id_*`）或 SSH agent（含 Windows named-pipe agent 路径）；
  **密码永不落盘 / 永不入会话日志**（030 边界）；证书路径已按评审修复收敛（去锁化）
- russh `Signer` 路径承载密钥操作；连接 / 认证 / 超时失败以类型化 `Error` 进入会话事件流
- 结果走正常 tool-result 预算与审计管道：`RemoteOutcome` 的 `output` 与任何 `tool_result`
  同预算；日志过敏感键 redaction（单源 `shadow-protocol`）

## 验证

```bash
cargo test -p shadow-ssh --test ssh
cargo clippy -p shadow-ssh --all-targets
agent-spec lifecycle --code crates/shadow-ssh specs/shadow-030-ssh-remote.spec.md
```
