# Shadow IDE 集成设计

## 意图

让 shadow CLI 感知 VSCode 编辑器状态：当前打开哪个文件、选中了哪几行。模型在下一次收到用户消息时自动获得这份上下文，不需要用户手动 `@` 提及。

## 现状与问题

shadow 在终端运行，对用户正在编辑器里看什么、选什么完全无感知。用户想让模型基于当前文件或选中代码回答问题时，必须手动复制路径或内容，打断心流。

## 设计目标

1. 打开文件 → 模型下次收到消息时知道当前文件路径
2. 选中几行 → 模型下次收到消息时知道文件路径 + 行范围 + 选中文本
3. `/ide` 命令管理连接生命周期：安装引导 → 连接 → 断开
4.  loopback-only：WebSocket 只绑 `127.0.0.1`，任何外部进程不可达
5.  shadow 对扩展零信任：连接时校验 token，断开即清除缓存选区

## 架构

```
VSCode 窗口                              shadow CLI 进程
┌──────────────────────────┐            ┌──────────────────────────┐
│ shadow-ide 扩展          │            │                          │
│                          │            │  ~/.shadow/ide/*.lock    │
│  onDidChangeActive       │            │       ↓ 扫描             │
│  TextEditor              │            │  锁文件解析（端口+token） │
│       ↓                  │            │       ↓                  │
│  onDidChangeTextEditor   │            │  ws://127.0.0.1:<port>  │
│  Selection               │            │  + auth token header     │
│       ↓                  │            │       ↓                  │
│  WebSocket server        │◀──ws──────▶│  selection_changed 缓存  │
│  127.0.0.1:0             │            │       ↓                  │
│       ↓                  │            │  用户提交 prompt 时      │
│  写锁文件                 │            │  拼入选区上下文          │
│  ~/.shadow/ide/           │            │                          │
└──────────────────────────┘            └──────────────────────────┘
```

两个角色：

| 角色 | 位置 | 语言 |
|------|------|------|
| VSCode 扩展 | 编辑器内，监听事件、起 WebSocket server、写锁文件 | TypeScript |
| shadow IDE 客户端 | shadow CLI 进程内，读锁文件、连 WebSocket、缓存选区 | Rust |

## 锁文件

扩展激活时：

1. 起 WebSocket server，绑 `127.0.0.1:0`（OS 分配随机端口）
2. 生成 128-bit 随机 token（32 字符小写 hex）
3. 写锁文件 `~/.shadow/ide/<port>.lock`：

```json
{
  "pid": 12345,
  "workspaceFolders": ["/path/to/project"],
  "ideName": "VS Code",
  "transport": "ws",
  "authToken": "a3f1c2d4e5f60718293a4b5c6d7e8f90"
}
```

锁文件权限 `0600`，目录 `~/.shadow/ide/` 权限 `0700`。

多个 VSCode 窗口 → 多个锁文件，shadow 全部尝试连接，任何一个活跃即可。

## 通信协议

WebSocket，JSON-RPC 2.0 over ws（loopback，不加密——能读流量的进程也能读锁文件）。

### 认证

shadow CLI 连接时在 HTTP 握手头里带 token：

```
x-shadow-ide-authorization: a3f1c2d4e5f60718293a4b5c6d7e8f90
```

扩展校验不匹配即拒绝握手。

### IDE → shadow：selection_changed

编辑器状态变化时推送（切换文件、改变选区、取消选区）：

```json
{
  "jsonrpc": "2.0",
  "method": "selection_changed",
  "params": {
    "text": "选中的文本内容",
    "filePath": "/absolute/path/to/file.rs",
    "fileUrl": "file:///absolute/path/to/file.rs",
    "selection": {
      "start": { "line": 10, "character": 5 },
      "end":   { "line": 15, "character": 20 },
      "isEmpty": false
    }
  }
}
```

`isEmpty: true` 表示没有选区，只有当前文件（`text` 为空串）。

shadow CLI 收到后覆盖缓存中的最近一次选区。

### shadow → IDE：无

v1 不做从 shadow 到 IDE 的工具调用（openFile、diff 等）。协议预留 `tools/call` 方向，后续扩展。

## /ide 命令

shadow CLI 在**会话启动时自动扫描并连接**（REQ-SHADOW-049-DISCOVER），无需先敲 `/ide`；
`/ide` 用于查看状态与手动控制。连接由一个 supervisor 维护：每 2 秒重扫锁目录，
会话中途新开的 VSCode 窗口会被自动连上；每个窗口一个泵任务、缓存按端口分槽，
任一窗口活跃即视为已连接（关闭一个窗口不会清掉别的窗口的选区）。

| 状态 | 触发条件 | `/ide` 行为 |
|------|----------|-----------|
| 未安装 | `~/.shadow/ide/` 无锁文件 | 提示安装：扩展 marketplace 链接或 VSIX 路径 |
| 已连接但无文件 | WebSocket 活跃，但没有窗口报告过文件 | 提示「去编辑器打开一个文件」（与「未连接」区分） |
| 已连接 | WebSocket 活跃且有选区/文件 | 显示当前缓存的选区信息 |
| — | `/ide disconnect` | 断开全部连接、清空缓存（幂等；无锁文件时也可用） |
| — | `/ide on`（或 `enable` / `connect`） | 显式断开后重新连接 |

TUI 状态栏在已连接时显示 `ide: <文件名>`（有选区时追加行范围）。
缓存变化会唤醒 idle 循环立即重画，不需要按键盘；关闭最后一个编辑器时扩展推送
「空快照」，状态栏标记随即消失。

## prompt 注入

注入发生在**每一个会驱动回合的输入**上（普通提示词、skill 行、自定义命令模板），
choke point 在路由收口；宿主管辖命令（`/clear`、`/ide` 等）不注入。
注入文本只进模型面，`display_text` 始终是操作者原话，`<ide-context>` 块不会漏进可见消息。

用户提交消息时，若缓存的选区非空：

```
<ide-context>
当前文件: /path/to/file.rs
选中: 第 10-15 行
```rust
选中的文本
```
</ide-context>
```

拼在用户消息之前，作为上下文的一部分。若无选区但有当前文件，只注入文件路径一行。

每次 prompt 都重新读取缓存值——选区在两次消息之间变了，新值生效。

## 错误处理

- 无锁文件：/ide 提示安装，不报错
- 连接被拒（token 不匹配）：提示 IDE 扩展可能需要重启
- 连接断开：清除缓存选区，状态栏移除 ide 标记，不中断会话
- 扩展进程消失：锁文件残留，shadow 扫描时跳过 pid 不存在的锁文件

## 不做

- 不做 shadow → IDE 的工具调用（openFile / diff / saveDocument）
- 不做 Zed / JetBrains 支持（Zed 扩展 WASM 沙箱无 socket API）
- 不做 TLS（loopback 流量，TLS 不提供额外保护）
- 不做选区实时推送中间态（只在用户提交 prompt 时读取缓存值）
