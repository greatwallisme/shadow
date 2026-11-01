# shadow-daemon — 内网 shadow 经公网 relay 中继给外网浏览器（合约 235 / REQ-SHADOW-048）

两个角色，一份二进制。`client` 跑在内网机器，主动连出到 relay；`relay` 跑在公网服务器，
只转发密文。端到端加密（Noise XX）让「relay 被入侵」不等于「流量被读」。

## 模块

- `key.rs` — 项目级 ed25519 身份：`<项目>/.shadow/daemon/key.pem`（0600），首次生成、之后复用；
  权限异常或内容损坏拒绝启动，不静默重生成。ID 由密钥派生，重启不变
- `protocol.rs` — 注册消息（type/id/public_key/signature 四字段，签名覆盖 id 与 public_key）、
  帧层编解码、心跳
- `frame.rs` — 帧层：TCP 上往返、长度前缀与切分
- `allow.rs` — 许可名单（`relay.allow`）：每行一个 ed25519 公钥，`#` 注释与空行合法，
  非法行报行号并拒绝启动；热重载，被删公钥下次心跳断开；**文件缺失即拒绝启动，绝不以空名单运行**
- `tunnel.rs` — 路由表：ID → 隧道，多实例并存，同 ID 重复注册拒绝且不影响原隧道
- `relay.rs` — relay 侧：恰好两个绑定端口、注册/隧道与 WebUI、零保留（无日志无缓存，注册表只在内存）
- `client.rs` — client 侧：退避重连、心跳、把隧道流量转发到本地 `127.0.0.1:<local_port>`

## 边界（合约硬约束）

- 禁打连接级日志（IP / ID / 时间戳都不得进日志）；只允许启动、关闭与生命周期事件级
- 禁让隧道表或每隧道浏览器数无界（100 / 10 是硬上界，超出必须拒绝而非静默排队）
- 禁在 `shadow-server` 里塞 daemon / 隧道代码——daemon 对 server 完全透明
- 禁静默重新生成密钥；禁密钥进版本控制（`.shadow/daemon/` 必须在 `.gitignore` 里）
- 禁许可名单缺失或格式错误时以空名单启动
- 禁在隧道层解析 WebSocket 协议（帧必须原样透传）

## 验证

```bash
cargo test -p shadow-daemon
cargo clippy -p shadow-daemon --all-targets
# 改本 crate 任何行为前：先在 specs/generated/shadow-daemon.spec.md 补场景，再改代码。
# 七步法见仓库根 AGENTS.md（合同先于代码；第 4 步失败只许修码，不许改场景）。
agent-spec lifecycle --code . specs/generated/shadow-daemon.spec.md   # 跨 crate 一律 --code .
```
