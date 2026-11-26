# Web UI：`shadow serve`

把一台工作机上的 shadow 会话开到浏览器里。零构建的 Vanilla JS 前端（`include_str!`
进二进制），不需要 npm、不需要单独部署前端。

## 1. 启动

```bash
cd my-project
shadow serve                       # 默认 127.0.0.1:8917
shadow serve --addr 0.0.0.0:8917   # 对外监听
shadow serve --addr 127.0.0.1:0    # 让系统挑一个空闲端口
```

启动后打**一行**可直接粘贴的 URL：

```
shadow: serving on http://127.0.0.1:8917/?token=<token>
```

把这行整个复制进浏览器即可。不要手工拼 URL——token 走查询参数，拼错了会被 401。

## 2. token

- 没有配置时**每次启动随机生成**，只打印这一次。
- 要固定 token（例如放进书签），设 `SHADOW_SERVE_TOKEN`：

```bash
SHADOW_SERVE_TOKEN=my-long-token shadow serve
# 或从 vault 取：
SHADOW_SERVE_TOKEN=vault://project/serve_token shadow serve
```

- 空 token 会被拒绝启动（否则 `?token=` 空串就能通过认证，等于关掉认证）。
- token 只在内存里，比较是常数时间。
- 配置了固定 token 时，`--detach` 的持久化日志里会把它打成 `<redacted>`，真实 URL
  通过 sidecar 交回父进程。

## 3. `--detach`：后台常驻

```bash
shadow serve --addr 0.0.0.0:8917 --detach
```

- 脱离控制终端，输出追加到 `.shadow/serve.log`，打印 URL 与 pid 后立即返回。
- shell / SSH 会话关闭后服务继续。
- 停止：`SIGTERM`，或对打印出的 pid 发信号。

## 4. 你在浏览器里能做什么

| 能力 | 说明 |
| --- | --- |
| 会话列表与切换 | 侧栏列出本项目的会话；点一下切换（写操作，回合进行中会被拒） |
| 新建会话 | 侧栏"新会话"；回合进行中返回 409 而不是清空对话 |
| 实时事件流 | 文本、思维链、工具卡片（含耗时与状态）、审批框、提问框 |
| 细节档位 | 精简 / 标准 / 详细 / 全部，一键切换信息密度 |
| `/` 命令与 `@` 提及 | 补全菜单与 TUI 同源；命令表与提交执行从同一张表生成 |
| 调试面板 | 有调试数据时出现；读 `/ws/debug` 通道 |
| 会话历史 | `/api/sessions` 与 `/api/sessions/{id}/events`，带鉴权 |
| 工作区文件树 | `/api/workspace/tree`，路径在服务端按工作区根解析 |

简体中文界面（`i18n` 表在 `crates/shadow-webui/assets/i18n/`）。

## 5. 端点与鉴权边界

| 端点 | 鉴权 | 内容 |
| --- | --- | --- |
| `GET /` · `/index.html` · 静态资源 | 无 | 前端资产 |
| `GET /healthz` | 无 | 存活探针 |
| `GET /meta` | **无** | 启动档、调试级别、本项目**其它活着的 shadow 进程**（pid / surface / mode / 开始时间）——不含项目根、不含凭据、不含会话内容 |
| `GET /ws` | token | 双向事件流 |
| `GET /ws/debug` | token | 调试行（可能含模型名、工具名、路径，所以同 `/ws` 同门） |
| `GET /metrics` | token | 进程资源快照 |
| `GET /api/sessions` · `/api/sessions/{id}/events` | token | 会话列表与事件窗口（含对话正文，所以同门） |
| `POST /api/sessions` · `/api/sessions/{id}/activate` | token | 新建 / 切换（写操作） |
| `GET /api/workspace/tree` | token | 工作区文件树（读取用户给的路径，服务端按工作区根解析后再打开） |

**没有比 `/ws` 更弱的第二道检查**：历史面就是实时面的内容重放。

## 6. 与 TUI 的差异

浏览器侧目前不完整的几处（不是缺陷，是 wire/core 还没提供对应能力）：

- 审批的"本会话内同工具放行"。
- 排队消息的撤回。
- 回合尾反馈。
- `@` 提及只做匹配与文本展开，**不上传文件内容**（TUI 侧已在提交期展开为附件，两端
  语义不一致，是已知开口）。
- 没有 step-group 分组、会话归档 / 置顶 / 删除。

## 7. 常见问题

- **打开是 401**：URL 里的 token 不对或丢了。重看启动那一行。
- **对端连不上**：确认绑定地址不是 `0.0.0.0` 时复制出来的不可达地址——`--addr` 绑定
  具体地址时会原样用于 URL；`0.0.0.0` 会被换成可路由的那个地址。
- **`/ws` 立刻断开**：多半是另一个 shadow 进程持有本项目的锁，`/meta` 会列出那些进程。
  一个项目同时只有一个驱动方。
- **看不到调试面板**：`[debug]` 档位是 `off`，或者后台没装 sink。见 [debug.md](debug.md)。

内网机器没有公网 IP 时的做法见 [relay.md](relay.md)。
