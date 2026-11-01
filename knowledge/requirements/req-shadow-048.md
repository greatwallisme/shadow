---
kind: requirement
id: REQ-SHADOW-048
title: "Daemon 模式——内网 shadow 经公网服务器中继给外网浏览器"
liveness: auto
status: accepted
tags: [network, security]
---

## Problem

内网/家庭机器上的 shadow 需要被外网设备远程控制。当前做法是 rathole/frp 穿透 + Termius SSH 进 tmux，太不方便。需要一种不依赖第三方穿透服务、不需要公网 IP、支持多实例、relay 不可信的安全方案。

## Requirements

### 架构

[REQ-SHADOW-048-DAEMON] shadow MUST 提供 `shadow daemon` 子命令，包含 `client` 和 `relay` 两个角色。`client` 运行在内网机器上主动连出到 relay，`relay` 运行在公网服务器上接受注册并转发浏览器流量。relay MUST 只暴露两个端口：WebUI 端口（浏览器直接访问）和注册/隧道端口（shadow client 主动连出）。

[REQ-SHADOW-048-E2E] shadow daemon client 和浏览器之间的所有流量 MUST 经过 Noise 协议端到端加密。relay 只见密文，无法解出任何明文 HTTP/WebSocket 内容。

[REQ-SHADOW-048-NO-RETENTION] relay MUST NOT 保留任何信息：无日志、无缓存、注册表只在内存，进程重启即清空。

[REQ-SHADOW-048-MULTI] relay MUST 支持多 shadow daemon client 同时注册，按 ID 路由浏览器请求到正确的 shadow 实例。

### 许可

[REQ-SHADOW-048-ALLOW] relay MUST 提供许可名单（relay.allow），只有名单中的公钥可以注册。非许可 shadow daemon client 的连接 MUST 被拒绝。许可名单 MUST 支持热重载，被删除的公钥下次心跳时被断开。许可名单文件不存在或格式错误时 relay MUST 拒绝启动，绝不以空名单运行。

[REQ-SHADOW-048-ALLOW-FORMAT] 许可名单 MUST 是文本文件，每行一个 ed25519 公钥，允许 `#` 开头的注释行和空行，其他内容报出具体行号和原因并拒绝启动。

### 注册协议

[REQ-SHADOW-048-REGISTER] shadow client MUST 通过 Noise 加密通道向 relay 发送注册消息，消息包含 type/id/public_key/signature 四个字段。ID MUST 是 128-bit 随机值，从持久化密钥派生，重启不变。签名 MUST 覆盖 id 和 public_key，防止篡改。

[REQ-SHADOW-048-REGISTER-CONFLICT] 同一 ID 的重复注册 MUST 被拒绝，不影响原隧道的正常运行。

[REQ-SHADOW-048-REGISTER-TIMEOUT] shadow client 连上 relay 后 30 秒内未发送注册消息，relay MUST 主动断开连接。

### 密钥管理

[REQ-SHADOW-048-KEY] shadow client MUST 首次启动时生成 ed25519 密钥对并持久化到项目级路径 `<项目目录>/.shadow/daemon/key.pem`（0600 权限），终端输出公钥和指纹供运营者加入许可名单。key.pem 已存在时 MUST 复用，不重新生成。密钥是项目级资源——每个项目一个独立的密钥和 ID，删除项目目录即删除密钥。

[REQ-SHADOW-048-KEY-PERMS] key.pem 权限不是 0600 或内容损坏时，shadow client MUST 拒绝启动并报出明确错误，不静默生成新密钥。`.shadow/daemon/` 目录 MUST 被 `.gitignore` 忽略，密钥 MUST NOT 进入 git 版本控制。
### 隧道生命周期

[REQ-SHADOW-048-TUNNEL] shadow client 注册成功后 MUST 保持隧道打开，等待 relay 转发数据。隧道意外断开时 shadow client MUST 自动重连并重新注册，进程不退出。

[REQ-SHADOW-048-HEARTBEAT] shadow client MUST 定期发送心跳（默认 30 秒），relay 在 60 秒未收到心跳后 MUST 从路由表删除该条目，浏览器请求对应 ID 时返回 404。

[REQ-SHADOW-048-RECOVER] shadow client 重连成功后，浏览器刷新页面 MUST 正常加载 WebUI，无需重新输入 URL。

### 本地端口转发

[REQ-SHADOW-048-FORWARD] shadow client MUST 将隧道收到的 HTTP/WebSocket 流量转发到本地 shadow-server 端口（默认 127.0.0.1:8081），响应经原路返回浏览器。shadow-server MUST NOT 需要任何改动——daemon 对 shadow-server 完全透明。

[REQ-SHADOW-048-WS] WebSocket 流量 MUST 完整透传，shadow-server 正常处理 WS 帧，隧道层不理解 WS 协议。

[REQ-SHADOW-048-LOCAL-DOWN] 本地 shadow-server 不可用时，shadow client MUST 返回 502 Bad Gateway，浏览器收到明确错误而不是连接挂起。

### 端口绑定

[REQ-SHADOW-048-BIND] relay MUST 绑定恰好两个端口：注册/隧道端口 + WebUI 端口。--bind 参数指定非两个端口时 MUST 拒绝启动。端口被占用时 MUST 返回明确的绑定错误并拒绝启动。

### 并发上限

[REQ-SHADOW-048-CONCURRENCY] relay MUST 限制最大注册连接数（默认 100）和单 shadow 最大浏览器连接数（默认 10），超限 MUST 拒绝并返回明确错误。

### CLI 面

[REQ-SHADOW-048-CLI] shadow MUST 提供 `shadow daemon client --relay <addr> [--local-port <port>]` 和 `shadow daemon relay --bind <addr1,addr2> --allow <file>` 两个子命令。缺少必需参数时 MUST 返回明确错误。

### 配置

[REQ-SHADOW-048-CONFIG] shadow.toml MUST 支持 `[daemon]` 段，包含 relay_addr 和 local_port 两个键，CLI 参数覆盖配置值。`[daemon]` 段全部键 MUST 是安全键，项目层 shadow.toml 写 [daemon] 会被剥离。

### 错误处理

[REQ-SHADOW-048-ERRORS] relay 地址不可达时 shadow client MUST 指数退避重试，不静默退出。注册被拒绝后 MUST 指数退避重试，同时终端输出提示信息告知运营者需要将公钥加入许可名单。

## 安全约束

- relay 被入侵后不能读取流量内容（端到端加密）
- relay 被入侵后不能伪造 shadow client 注册（许可名单）
- relay 被入侵后拿到的注册表只含 ID 和公钥，不含敏感信息
- 暴力猜测 ID 不可行（128-bit 随机）
- shadow client 密钥泄露后可单独吊销（从 relay.allow 删除对应公钥）
- relay 不产生连接级别的日志（IP、ID、时间戳）
- 注册消息被篡改时签名验证 MUST 失败
- 隧道数据被篡改时 Noise 解密 MUST 失败并终止连接

## Child Requirements

- REQ-SHADOW-048-DAEMON
- REQ-SHADOW-048-E2E
- REQ-SHADOW-048-NO-RETENTION
- REQ-SHADOW-048-MULTI
- REQ-SHADOW-048-ALLOW
- REQ-SHADOW-048-ALLOW-FORMAT
- REQ-SHADOW-048-REGISTER
- REQ-SHADOW-048-REGISTER-CONFLICT
- REQ-SHADOW-048-REGISTER-TIMEOUT
- REQ-SHADOW-048-KEY
- REQ-SHADOW-048-KEY-PERMS
- REQ-SHADOW-048-TUNNEL
- REQ-SHADOW-048-HEARTBEAT
- REQ-SHADOW-048-RECOVER
- REQ-SHADOW-048-FORWARD
- REQ-SHADOW-048-WS
- REQ-SHADOW-048-LOCAL-DOWN
- REQ-SHADOW-048-BIND
- REQ-SHADOW-048-CONCURRENCY
- REQ-SHADOW-048-CLI
- REQ-SHADOW-048-CONFIG
- REQ-SHADOW-048-ERRORS
