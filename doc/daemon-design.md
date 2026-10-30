# Shadow Daemon 模式设计

## 意图

让运行在内网/家庭机器上的 shadow 可以被外网设备通过浏览器安全访问，不需要公网 IP、不需要 SSH 隧道、不需要第三方穿透服务。

## 现状与问题

当前远程工作流：tmux/herdr 里跑 shadow，rathole/frp 把 SSH 和 WebUI 端口穿透到公网服务器，外网 Termius 连公网服务器操作。问题：
- 需要手动管理穿透配置（每增加一个 shadow 实例要加一组端口映射）
- rathole/frp 是第三方服务，数据过第三方进程
- 没有访问控制，知道端口的人都能连

## 设计目标

1. 只暴露两个端口：WebUI 端口（浏览器直接访问）+ 注册/隧道端口（shadow client 主动连出）
2. 支持多 shadow 实例共用一台中继服务器
3. 中继服务器不保留任何信息：无日志、无缓存、注册表只在内存
4. 端到端加密：relay 只见密文，看不到任何明文流量
5. 访问控制：不是任何人都能用 relay，需要运营者显式许可
6. 连接方式简单：浏览器打开书签即用，无密码框、无隧道、无客户端安装

## 架构

```
内网机器                                公网服务器                           外网设备
┌─────────────────┐                ┌──────────────────────┐              ┌─────────────┐
│ shadow daemon    │                │ shadow daemon relay   │              │ 浏览器        │
│ client           │◀──Noise 加密──▶│  :7000 (注册+隧道)     │◀──HTTP/WS──│             │
│                  │   持久连接     │  :8080 (WebUI)        │   明文       │             │
│  本地 shadow-    │                │                       │              │             │
│  server :8081    │                │  内存路由表            │              │             │
└─────────────────┘                │  {ID → TcpStream}     │              └─────────────┘
                                    └──────────────────────┘
```

三个角色，一个二进制：

| 角色 | 命令 | 位置 |
|------|------|------|
| shadow daemon client | `shadow daemon client --relay 1.2.3.4:7000` | 内网机器 |
| shadow daemon relay | `shadow daemon relay --bind 0.0.0.0:7000,0.0.0.0:8080 --allow /etc/shadow/relay.allow` | 公网服务器 |

## 通信协议

### 连接 A：shadow daemon client → relay:7000（持久隧道）

1. TCP 连接建立
2. Noise_XX 握手（双方临时密钥对，前向保密）
3. shadow daemon client 发送注册消息：

```json
{
  "type": "register",
  "id": "a3f7d2b8c1e4f6a2",
  "public_key": "ed25519:...",
  "signature": "..."
}
```

`id`：128-bit 随机，从持久化密钥派生，重启不变
`public_key`：shadow daemon client 的长期公钥（ed25519）
`signature`：用对应私钥对 `id` 的签名，防止伪造注册

4. relay 检查 `public_key` 是否在许可名单（relay.allow）中：
   - 在 → 发送确认，注册成功，隧道保持打开
   - 不在 → 发送拒绝，关闭连接

5. 注册成功后，此连接成为数据隧道。relay 收到来自 :8080 的浏览器流量时，根据目标 ID 查找对应隧道，把流量写入该连接。

### 连接 B：浏览器 → relay:8080（按需）

1. 浏览器发送 HTTP 请求 `GET /a3f7d2b8c1e4f6a2/...`
2. relay 从 URL 路径提取 ID，查内存路由表
3. ID 活跃 → 通过对应隧道转发请求，等待 shadow daemon client 的响应，写回浏览器
4. ID 不活跃 → 404，不建立隧道

浏览器和 shadow daemon client 之间的 HTTP/WebSocket 流量在隧道里是明文的，但隧道本身走 Noise 加密，relay 看不到明文。

### 许可名单 relay.allow

relay 启动时加载一个文本文件，每行一个被许可的 shadow daemon client 公钥（ed25519）：

```
# /etc/shadow/relay.allow
# 每行一个 shadow daemon client 公钥
ed25519:3f5a8c...
ed25519:9b2d1e...
```

- 只有名单中的公钥可以注册
- 文件修改后 relay 自动重载（SIGHUP 或定期 stat）
- 从名单删除公钥 → 该 shadow daemon client 下次心跳时被断开

### shadow daemon client 密钥管理

shadow daemon client 首次启动时生成 ed25519 密钥对，持久化到**项目级路径** `<项目目录>/.shadow/daemon/key.pem`（0600 权限）。每个项目有独立的密钥和 ID，删除项目目录即删除密钥。公钥输出到终端，由运营者手动加入 relay.allow。

```
$ shadow daemon client --relay 1.2.3.4:7000

首次运行，生成守护进程密钥对（项目级）。
请将以下公钥加入 relay 许可名单：

  ed25519:3f5a8c9b2d1e4f7a6c5b8d9e2f1a3b4c5d6e7f8a9b0c1d2e3f4a5b6c7d8e9f0a

公钥指纹（用于确认）：a3f7:d2b8:c1e4:f6a2

密钥路径：<项目目录>/.shadow/daemon/key.pem
等待 relay 接受注册...
```

### 本地端口转发

shadow daemon client 注册成功后，在本地启动一个 TCP 监听器（127.0.0.1:随机端口），把收到的字节转发到本地 shadow-server 的端口（默认为 8081）。shadow-server 完全不需要改动——它不知道隧道的存在。

```
浏览器 ──▶ relay:8080 ──隧道──▶ shadow daemon client ──▶ 127.0.0.1:8081 ──▶ shadow-server
```

### 多 shadow 实例

每个 shadow daemon client 占一条独立的 TCP 连接到 relay:7000，relay 按连接区分。内存路由表是 `HashMap<ID, TcpStream>`。N 个 shadow 实例 = N 条隧道连接。

## 安全模型

| 威胁 | 防护 |
|------|------|
| relay 被入侵，读取流量 | 端到端 Noise 加密，relay 只见密文 |
| relay 被入侵，伪造 shadow client 注册 | 许可名单（relay.allow），未许可公钥直接被拒 |
| relay 被入侵，拿到注册表 | 注册表只含 ID 和公钥，不含敏感信息；流量仍加密 |
| 暴力猜测 ID | 128-bit 随机，搜索空间 2^128，实际不可行 |
| DDoS relay | 许可名单限制注册速率；未许可连接直接断开 |
| shadow daemon client 密钥泄露 | 运营者从 relay.allow 删除对应公钥 |

## 不保留任何信息

- relay 内存路由表：进程重启即清空
- relay 无日志：不记录任何连接信息
- shadow daemon client 隧道断开：relay 立即从路由表删除对应条目
- 浏览器连接结束：relay 不保留任何请求/响应内容

## relay 性能优化

relay 是纯字节转发，无协议解析，性能瓶颈在 IO 和系统调用。以下设计确保 relay 在高并发和低资源环境下保持高性能。

### 零拷贝转发

relay 的核心路径是 `浏览器 ↔ 隧道 ↔ shadow client` 的字节转发。使用 `tokio::io::copy_bidirectional`，它在两个 TCP stream 之间直接搬运字节，relay 不做任何解析、缓冲或修改。

```rust
// relay 核心转发循环
tokio::spawn(async move {
    tokio::io::copy_bidirectional(&mut browser_stream, &mut tunnel_stream).await;
});
```

`copy_bidirectional` 内部使用 8KB 缓冲区。对 WebUI 场景（主要是小帧 JSON 和静态资产），8KB 足够。如需调整可用 `copy_bidirectional_with_sizes` 自定义缓冲区大小。

### TCP_NODELAY

浏览器到 relay 的连接启用 `TCP_NODELAY`（禁用 Nagle 算法），减少小帧的延迟。WebUI 的交互模式是大量小消息（JSON 事件帧），Nagle 算法会把多个小帧合并成一个 TCP 段，引入不必要的延迟。

隧道连接（relay 到 shadow client）同样启用 `TCP_NODELAY`，因为 WebSocket 帧在隧道里也是小消息。

参考 rathole 的做法：v0.4.7 起默认启用 `TCP_NODELAY`，"减少延迟并使交互式应用受益"。

### 并发模型

relay 使用 tokio 的 async/await 模型，每个连接一个 task。关键设计：

- **无锁路由表**：路由表用 `Arc<DashMap<ID, TunnelHandle>>` 或 `Arc<RwLock<HashMap>>`，读多写少（注册/注销是写，转发是读）。`DashMap` 提供分片并发读，无全局锁竞争。
- **每连接独立 task**：浏览器连接和隧道连接各自独立，互不阻塞。一个浏览器断开不影响其他浏览器或隧道。
- **无全局事件循环**：没有中央调度器，每个连接自包含。

```rust
// 伪代码
let tunnel_table = Arc::new(DashMap::new());

// 浏览器连接处理
tokio::spawn(async move {
    let id = extract_id_from_url(&request);
    match tunnel_table.get(&id) {
        Some(tunnel) => {
            let tunnel_stream = tunnel.clone_stream();
            copy_bidirectional(browser_stream, tunnel_stream).await;
        }
        None => {
            // 404
        }
    }
});
```

### 内存约束

relay 的内存使用只来自活跃连接的内核缓冲区：

- 每个浏览器连接：~16KB（两个方向的 socket 缓冲区）
- 每条隧道连接：~16KB
- 路由表：每条约 100 字节

100 个 shadow client + 每个 10 个浏览器 = 1000 个并发连接，总内存 ~16MB。没有应用层缓冲，没有连接历史。

### 连接生命周期

```
浏览器连接 ──▶ 查路由表 ──▶ 建立双向转发 ──▶ 浏览器断开 ──▶ 清理
```

relay 不做连接池化——每个浏览器连接独立，结束后立即释放所有资源。没有 keep-alive 或复用机制，因为 WebUI 的 WebSocket 连接本身已经是有状态的持久连接。

### 性能基准目标

参考 rathole 的 benchmark（同类型工具）：

| 指标 | 目标 | rathole 参考 |
|------|------|-------------|
| 单隧道吞吐量 | ≥ 500 Mbps | ~1 Gbps（CPU 受限） |
| 并发浏览器连接延迟 | < 5ms 增加 | 与 frp 相当 |
| 1000 并发连接内存 | < 32MB | ~16MB |
| CPU 空闲占用 | < 1% | 近零 |

## 新增 crate

```
crates/shadow-daemon/
  Cargo.toml
  src/
    lib.rs          # DaemonConfig, DaemonRole, DaemonState
    protocol.rs     # Noise 握手 + 注册消息 + 控制帧
    client.rs       # shadow daemon client 主循环
    relay.rs        # relay：注册处理 + 路由表 + 端口转发
    tunnel.rs       # 隧道生命周期管理
    key.rs          # ed25519 密钥对生成与持久化
    allow.rs        # relay.allow 许可名单加载与热重载
```

依赖新增：`snow`（Noise 协议）、`tokio`（已有）。

## CLI 集成

```
shadow daemon client --relay 1.2.3.4:7000 [--local-port 8081]
shadow daemon relay --bind 0.0.0.0:7000,0.0.0.0:8080 [--allow /etc/shadow/relay.allow]
```

## 配置

`shadow.toml` 新增 `[daemon]` 段（安全键，只能放全局配置或受信本地层）：

```toml
[daemon]
relay_addr = "1.2.3.4:7000"        # relay 服务器地址
local_port = 8081                  # 本地 shadow-server 端口
```

## 实现阶段

| 阶段 | 内容 | 预估 |
|------|------|------|
| 1 | shadow-daemon crate 骨架 + 密钥管理 + 许可名单 | 1 周 |
| 2 | Noise 握手 + 注册协议 | 1 周 |
| 3 | relay 路由表 + 隧道转发 | 1 周 |
| 4 | shadow daemon client 主循环 + 本地端口转发 | 1 周 |
| 5 | CLI 集成 + 配置 + 合约 | 1 周 |
| 6 | 测试 + 文档 | 1 周 |
| **合计** | | **6 周** |

## 开放问题

- shadow daemon client 的心跳间隔：默认 30 秒，relay 60 秒未收到心跳即注销
- relay.allow 的热重载机制：SIGHUP 还是定期 stat
- 浏览器连接 shadow-server 时的 WebSocket 升级：shadow daemon client 直接透传，还是需要特殊处理
