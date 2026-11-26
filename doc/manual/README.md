# shadow 使用手册

`doc/manual/` 是按主题拆分的使用手册。每篇只讲**怎么用**与**边界在哪**；设计理由与
取舍在仓库根 `README.zh.md` §4，需求与验收口径在 `doc/prd.md`。

> 手册里的每条命令、配置键、默认值都能在代码或 `shadow.toml.example` 里找到对应。
> 若发现手册与行为不一致，以代码为准。

## 从哪里开始

| 你想做的事 | 读哪篇 |
| --- | --- |
| 第一次跑起来，敲键盘干活 | [tui.md](tui.md) |
| 写 AGENTS.md / CLAUDE.md 让模型守你的仓库约定 | [instructions.md](instructions.md) |
| 配 `shadow.toml`，或者给一组仓库统一配置 | [config.md](config.md) |
| 长会话上下文涨满了怎么办 | [compaction.md](compaction.md) |
| 查某个工具怎么用、任务列表怎么管 | [tools.md](tools.md) |
| 手机 / 浏览器远程驱动工作机 | [webui.md](webui.md) |
| 内网机器没有公网 IP，想让外网浏览器连上 | [relay.md](relay.md) |
| 用 Rust 嵌入 shadow，或写自己的客户端 | [sdk-rpc.md](sdk-rpc.md) |
| 让 shadow 记住项目里的约定与教训 | [memory.md](memory.md) |
| 查 CPU / 内存异常、看崩溃取证 | [debug.md](debug.md) |
| 恢复历史会话、回滚文件、导出审计 | [sessions.md](sessions.md) |
| 写 Lua 插件、skill、自定义 agent、接 MCP / LSP | [extensions.md](extensions.md) |
| 弄清权限、审批、沙箱、vault 怎么起作用 | [security.md](security.md) |
| 在远端机器上干活，或接 VSCode | [ssh-ide.md](ssh-ide.md) |
| 查某个子命令或全局 flag | [cli.md](cli.md) |
| **我要改 shadow 的代码或合约** | [contributing.md](contributing.md) |

## 全部文档

- [tui.md](tui.md) — TUI 使用与全部快捷键
- [instructions.md](instructions.md) — 指令文件 `AGENTS.md` / `CLAUDE.md`
- [config.md](config.md) — `shadow.toml` 配置
- [compaction.md](compaction.md) — 压缩与上下文管理
- [tools.md](tools.md) — 内建工具与任务列表
- [webui.md](webui.md) — `shadow serve` 与 Web UI
- [relay.md](relay.md) — daemon 模式与中继
- [sdk-rpc.md](sdk-rpc.md) — SDK 与 `shadow rpc`
- [memory.md](memory.md) — 跨会话记忆
- [debug.md](debug.md) — 调试与自观测
- [sessions.md](sessions.md) — 会话、resume、rewind、审计
- [extensions.md](extensions.md) — 扩展体系
- [security.md](security.md) — 安全面
- [ssh-ide.md](ssh-ide.md) — SSH 与 IDE 集成
- [cli.md](cli.md) — CLI 参考
- [contributing.md](contributing.md) — 贡献者指南：环境、合约七步、门禁与 CI、冻结表面、测试与资源回收

## 三个最常见的坑

1. **项目未受信 → 一半东西静默不生效。** 项目级 `AGENTS.md` / `CLAUDE.md`、项目级
   skills、项目级 agents、项目 `.shadow/lua/` 插件、个人配置层的安全键，全部要求
   项目受信。判据是启动时那一行 `N project skill(s) skipped (untrusted project; set
   SHADOW_TRUST_PROJECT=1)`，或者直接 `SHADOW_TRUST_PROJECT=1 shadow`。
2. **provider 密钥写进了项目层。** `api_key` / `base_url` 等是安全键，写进项目
   `shadow.toml` 会被剥离并告警，然后报 "no API key configured"。它们属于全局层
   （`~/.shadow/shadow.toml`）或个人层（`.shadow.local/shadow.toml`）。
3. **改了 `.shadow/lua/` 或 skills 却没生效。** Lua 插件需要双闸（`[lua] enabled`
   + `[flags] experimental_lua`）；`/reload` 只热重载配置与部分通道，**工具永不重
   注册**，改工具表要开新会话。
