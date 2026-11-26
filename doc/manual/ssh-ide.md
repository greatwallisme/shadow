# SSH 远端与 IDE 集成

## 1. SSH：在远端主机上干活

配置了 `[ssh]` 的 `host` 与 `user` 之后，模型才拿到 `/ssh` 工具；**未配置时工具不存在**
（模型看不到，也就不会尝试）。

```toml
[ssh]
host = "build.example.com"     # 必填
user = "me"                    # 必填
port = 22                      # 1..=65535
key_path = "~/.ssh/id_ed25519" # 支持 ~ 与前导 /，相对路径以主配置目录为锚
agent = false                  # true 时忽略 key_path，改用 SSH agent
keepalive_secs = 30            # 心跳间隔
```

### 1.1 三个动作

| action | 参数 | 说明 |
| --- | --- | --- |
| `exec` | `command` | 在远端执行一条命令，收集 stdout/stdout |
| `read` | `path` | 读远端文件 |
| `write` | `path` + 内容 | 写远端文件 |

**远端零安装**：走 plain `exec` 与 stdin/stdout 通道，目标机不需要装任何东西。

### 1.2 认证

三条路，按需选：

1. **系统密钥**（`~/.ssh/id_*`）。
2. **SSH agent**（含 Windows named-pipe agent）。
3. **口令**：`password` 字段，值**只接受 `vault://` 引用**——明文写在配置里会在装载期
   被双面拒绝（项目层按安全键剥除并记档，受信层的解析面报分类错误）。

口令**永不落盘、永不进会话日志**。

### 1.3 安全性质

- **known_hosts fail-closed TOFU**：键不匹配即拒绝连接，不会"先连上再说"。主机键首次
  见到时按 TOFU 记录，之后不匹配就拒。
- **输出与本地工具结果同一套预算**：远端输出超帽会被截断并带显式标记，不是无限长地灌
  进上下文。CJK 截断在字符边界上，不会 panic。
- **失败类型化**：连接 / 认证 / 超时失败以类型化错误进会话事件流，不会伪装成空输出。
- **命令仍过危险命令判定**：远端执行的命令与本地一样受策略约束。

### 1.4 排查

| 现象 | 多半是 |
| --- | --- |
| 工具根本不出现 | `[ssh]` 缺 `host` 或 `user`；或配置在项目层被安全键剥除 |
| `HostKeyMismatch` | 远端主机换了密钥——别直接删 known_hosts 记录，先确认是不是真换了 |
| 认证失败 | `key_path` 不对；`agent = true` 但 agent 没跑；`password` 写成了明文 |

## 2. IDE 集成（VSCode）

### 2.1 它是怎么工作的

VSCode 扩展在**本机**起一个 WebSocket server，把端口与认证 token 写进
`~/.shadow/ide/<port>.lock`。shadow 扫这个目录，用锁文件里的 token 连上**与会话工作域
有交集**的活服务器，缓存最近一次 `selection_changed` 通知。提交时把选区上下文拼进用户
消息。

```
~/.shadow/ide/<port>.lock     JSON：pid / workspaceFolders / ideName / transport / authToken
```

- 目录 `0700`、文件 `0600`。
- 扫描时跳过 pid 已不存在的锁文件。
- **只连 loopback**，绝不绑 `0.0.0.0`。
- 断开即清缓存并移除状态标记，会话不中断。

### 2.2 装扩展

```bash
cd editors/vscode
npm install
npm run compile
# 或者直接用打包好的 editors/vscode/shadow-ide-0.1.0.vsix
code --install-extension editors/vscode/shadow-ide-0.1.0.vsix
```

扩展验证面是 `tsc --noEmit`。

### 2.3 用起来

```
/ide              # 连接（或显示当前状态）
/ide disconnect   # 断开
```

连上之后：

- 状态栏出现 IDE 片段。
- 提交提示时，如果编辑器里有选区，选区上下文（文件路径 + 行范围 + 围栏的选中文本）
  会附在你的消息里。
- 只有文件、没有选区时，注一行路径。
- 两者都没有时，不注入。

### 2.4 作用域

`~/.shadow/ide/` 是**全机共享**的。所以：

- 连接阶段按 `workspaceFolders` 预筛——与会话工作域没有交集的窗口根本不起连接。
- 读取阶段按**当前**工作域过滤——别的项目的窗口不会污染本会话。
- `/cd` 之后工作域变了，按新工作域重新过滤（缓存里的旧选区不会被当成本会话的上下文）。

### 2.5 边界

- `authToken` 的值**不得**出现在日志、诊断、错误文案里。
- 断开后不保留缓存选区——陈旧选区被注入比不注入更糟。
- 一条通知只保留"最新一条"，不在多条通知之间保留流水账。
- IDE 集成只覆盖 VSCode（扩展在 `editors/vscode`）。其它编辑器需要自己实现同一套锁文件
  + WebSocket 协议。

## 3. 两条通道的关系

SSH 与 IDE 是不同方向的：SSH 是**shadow 去别的机器上干活**（执行面扩张），IDE 是
**编辑器把上下文送进 shadow**（输入面扩张）。两者可以同时用。

都受同一条约束：**不引入第二个真相源**。SSH 的远端文件不进本地检查点（checkpoint 只
跟踪本地路径），IDE 的选区不进会话持久化（每次提交时现取）。
