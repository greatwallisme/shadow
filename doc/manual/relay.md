# 中继：daemon 模式

让跑在内网 / 家用机器上的 shadow 被外网设备用浏览器安全访问——不需要公网 IP、不需要
SSH 隧道、不需要第三方穿透服务。

## 1. 它解决什么问题

常规做法是 tmux 里跑 shadow，再用 rathole / frp 把 SSH 和 WebUI 端口穿透到公网服务器。
这套有三个毛病：每加一个实例都要加一组端口映射；数据经过第三方进程；知道端口的人都能连。

daemon 模式把这三件事都收进一个二进制里：只暴露两个端口，端到端加密，显式许可名单。

## 2. 三个角色，一个二进制

```
内网机器                          公网服务器                      外网设备
┌──────────────┐            ┌─────────────────────┐         ┌──────────┐
│ daemon client │◀─Noise XX─▶│ daemon relay         │◀─HTTP/WS─│ 浏览器    │
│              │  持久连接    │ :7000 注册+隧道       │  明文    │          │
│ 本地          │            │ :8080 WebUI          │         │          │
│ shadow-server │            │ 内存路由表            │         └──────────┘
│ :8081        │            │ 无日志、无缓存         │
└──────────────┘            └─────────────────────┘
```

| 角色 | 命令 | 跑在哪 |
| --- | --- | --- |
| relay | `shadow daemon relay --bind <tunnel>,<webui> --allow <file>` | 公网服务器 |
| client | `shadow daemon client --relay <host:port> [--local-port 8081]` | 内网机器 |
| server | `shadow serve` | 内网机器（client 转发到它） |

relay 只转发密文——「relay 被入侵」不等于「流量被读」。

## 3. 一次完整搭建

### 3.1 内网机器：起 serve，再起 client

```bash
# 终端 1：本地 server
cd my-project
shadow serve --addr 127.0.0.1:8081

# 终端 2：连出到公网 relay
shadow daemon client --relay relay.example.com:7000 --local-port 8081
```

或者把两个值写进配置（`[daemon]` 整段是安全键，只能写全局层或个人层）：

```toml
# ~/.shadow/shadow.toml
[daemon]
relay_addr = "relay.example.com:7000"
local_port = 8081
```

之后直接 `shadow daemon client`。

### 3.2 拿到本项目的公钥

client 首次运行会在 `<项目>/.shadow/daemon/key.pem`（权限 0600）生成项目级 ed25519
身份，之后复用；权限异常或内容损坏时**拒绝启动，不静默重生成**。公钥是 64 位十六进制，
就是要填进 relay 许可名单的那一行。

`.shadow/daemon/` 必须写进 `.gitignore`——这是密钥，不是配置。

### 3.3 公网服务器：写许可名单，起 relay

```bash
# relay.allow —— 每行一个 ed25519 公钥，# 开头是注释，空行忽略
# 办公室工作站
a1b2c3...（64 位 hex）
# 家里的机器
d4e5f6...
```

```bash
shadow daemon relay --bind 0.0.0.0:7000,0.0.0.0:8080 --allow /etc/shadow/relay.allow
```

**文件缺失或格式错误时 relay 拒绝启动，绝不以空名单运行。** 名单热重载：每 5 秒检查
一次，被删掉的公钥在下一次心跳时断开。

### 3.4 外网设备：浏览器打开

```
http://relay.example.com:8080/<daemon-id>/
```

daemon ID 由公钥派生（128 位、32 字符十六进制），重启不变。把它做成书签即可——
无密码框、无隧道、无客户端安装。

## 4. 硬上界与行为

| 项 | 值 | 超出时 |
| --- | --- | --- |
| 同时隧道数 | 100 | 拒绝注册 |
| 每隧道浏览器连接数 | 10 | 拒绝 |
| 注册握手超时 | 30 s | 断开 |
| 许可名单检查间隔 | 5 s | —— |
| 心跳 | 客户端周期性发送 | relay 在两次静默后注销 |

同一 ID 重复注册会被拒绝，且**不影响原有隧道**。

## 5. 安全性质（按能做什么写）

- **relay 只见密文**：隧道上是 Noise XX 握手与加密帧。数据在浏览器与内网 server 之间
  端到端加密，relay 不持有解密材料。
- **访问控制是显式许可**：不是"知道端口就能连"，而是"公钥在名单里才能注册"。名单文件
  缺失即拒绝启动，空名单不是合法运行态。
- **零保留**：relay 无日志、无缓存，路由表只在内存。连接级日志（IP / ID / 时间戳）
  被明令禁止，只允许启动、关闭与生命周期事件级。
- **隧道层不解析 WebSocket**：帧原样透传，relay 不参与协议解释。
- **daemon 对 server 完全透明**：`shadow-server` 里没有隧道代码。

## 6. 排查

| 现象 | 多半是 |
| --- | --- |
| client 连不上 | relay 地址/端口不对；或 relay 侧 `AllowList` 里没有这个公钥 |
| 浏览器 404 | URL 里的 daemon ID 不对——它由公钥派生，不是随便的字符串 |
| 浏览器连上又掉 | 每隧道 10 个连接的上限；或 client 心跳停了（隧道被 relay 注销） |
| relay 起不来，报许可名单错误 | 文件不存在，或某行不是合法 hex；报错会带行号 |
| 重启后 ID 变了 | 不该发生——`.shadow/daemon/key.pem` 被删或被替换了 |

`[daemon]` 是安全键：写进项目层会被剥离，你的 `relay_addr` 就会"读不到"。
