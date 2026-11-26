# 扩展体系

五条扩展通道，按"要不要写代码"排序：**skill**（纯 markdown）、**agent**（markdown +
frontmatter）、**slash command**（markdown 或 Lua）、**hook**（命令 / prompt / HTTP /
子代理）、**Lua 插件**（注册工具 + hook + 命令）。外加两类外部能力接入：**MCP** 与
**LSP**。

共同的前提：**项目级的一切都在信任门后面**。项目未受信时，项目级 skills、agents、
Lua、指令文件全部不收集，只给一行诊断。

## 1. Skill

```
<项目>/.shadow/skills/<name>/SKILL.md
~/.shadow/skills/<name>/SKILL.md
```

- frontmatter：`name` 与 `description` **必填**（缺失是硬错误），其余可选：
  `when_to_use`、`version`、`license`、`compatibility`、`metadata`、`allowed_tools`、
  `paths`、`user_invocable`（默认 true）、`disable_model_invocation`（默认 false）。
- 目录名不必等于 `name`，但排错时容易对不上号，约定保持一致。
- 复制的是**整个目录**，不是只有 `SKILL.md`——`references/`、`scripts/`、`evals/`
  是正文按需引用的附件。
- **同名解析**：项目层从 cwd 向上（越深越具体优先），然后全局层；**先到者胜**，后者
  整份被丢弃（含它的门控）。所以项目的 `disable_model_invocation: true` 会把这个名字
  对全局同名条目一起锁死。
- **条件激活**（`paths`）：声明了 `paths` 的 skill 只有项目树里有匹配文件才激活。树只
  走一次（含隐藏条目、遵守 gitignore、上限 5 万条），且**先做激活过滤再做同名解析**
  ——未激活的项目影子不会压制全局同名 skill。
  `paths` 是 gitignore 式子集：裸前缀 + `**` 跨分量递归，单 `*` 锁单目录分量；不支持
  `!` 否定与大小写折叠。
- **`allowed_tools` 只是声明，不产生执行期约束**（2026-10-23 撤除强制）。子代理工具面
  的 `tools` / `disallowedTools` 是另一套机制，**仍然强制**。

清单怎么进提示：`<available_skills>` 是**静态系统提示快照层**，每行形如
`- {name}: {description} (when to use: …; version: …; load: {SKILL.md 路径})`，缺席段
省略。启动时发现一次，会话中期的磁盘变更不影响本会话（要重启）。

调用方式两种：`/skill-name [参数]` 显式调用，或模型按 description 自己判断该读。

详见 `skills/README.md`（唯一真源的开发说明）与 [shadow-plugin skill 的说明]。

## 2. 自定义 agent

```
<项目>/.shadow/agents/<name>.md
~/.shadow/agents/<name>.md
```

frontmatter：

| 键 | 必填 | 含义 |
| --- | --- | --- |
| `name` | 是 | 派发名 |
| `description` | 是 | 兼作 whenToUse，出现在 `<available_agents>` 清单里 |
| `tools` | | 允许的工具（空 = 全部内建） |
| `disallowedTools` | | 永不允许的工具 |
| `permissionMode` | | `allow` / `ask` / `never` |
| `maxTurns` | | 回合上限 |
| `initialPrompt` | | 系统提示；与正文同时存在时以它为谁准 |
| `mcpServers` | | 可访问的 MCP 服务器 |

frontmatter 以下的正文**就是**子代理的系统提示。

**已退役的键**（写了会在解析期报错，不是静默忽略）：`model`、`memory`、`isolation`、
`effort`、`skills`、`hooks`。它们曾声明过但从未有消费者，2026-09-22 摘除。**没有
`temperature` 字段**——模型不暴露该参数。

优先级 `built-in > plugin > project > user > flag > managed`（同名后者生效）。
与内建 `general-purpose` 同名会被忽略并告警——内建优先。`tools` 里出现注册表之外的
名字同样告警。

## 3. Slash command

```
<项目>/.shadow/commands/<name>.md
~/.shadow/commands/<name>.md
```

一个 `.md` 一个命令，文件名（去后缀）是命令名，frontmatter 的 `description` 进菜单，
正文是提示模板。

模板变量（只对 **Markdown 命令**生效，Lua 与内建命令不渲染）：

| 变量 | 渲染为 |
| --- | --- |
| `${SHADOW_PROJECT_DIR}` | 项目 cwd |
| `${SHADOW_SESSION_ID}` | 会话 id（无会话时保留原文） |
| `${SHADOW_EFFORT}` | 当前 effort 档（未设置时保留原文） |
| `${SHADOW_SKILL_DIR}` | 无来源，恒保留原文 |

真实值在**派发时**取，不是文件读取时——所以会话中 `/cd` 之后下一次派发立刻用新目录。

提交的参数按位注入到声明的参数位置上；没有参数时形式原样保留。

Lua 也能注册命令（`shadow.register_command`），与 markdown 命令同一张表。插件命令隔离
在 `plugin:<name>:<cmd>` 命名空间里防碰撞。

MCP 服务器暴露的 prompt 也进这张表，命名 `mcp__<server>__<prompt>`。

## 4. Hooks

23 个生命周期事件，每个事件一个 `[hooks.<event>]` 段。四种**可在配置里声明**的执行
形态（同一段写多个时按 `command > prompt > http > agent` 取一个，不报错）：

| 形态 | 必填 | 说明 |
| --- | --- | --- |
| `command` | `command` | 经平台 shell 执行，上下文 JSON 从 stdin 传入，同时镜像成 `SHADOW_*` 环境变量 |
| `prompt` | `prompt` | **仅 `user_prompt_submit`**（写别的段会在配置期报错）；stdout 作为附加上下文，追加在原 prompt 之后 |
| `http` | `url` | 发一个 HTTP 请求 |
| `agent` | `name` + `prompt` | 派生一个具名子代理 |

第五种 `Lua` 形态由 Lua 插件在注册期注入（`shadow.register_hook`），不是配置里能写的
——它是进程内回调，只支持 `sync` 模式（后台派发对 VM 调用没有完成面，非 sync 的 Lua 钩子
会显式失败）。

事件表（23 个）：`session_start` / `session_end` / `user_prompt_submit` /
`user_prompt_expansion` / `pre_tool_use` / `post_tool_use` / `post_tool_use_failure` /
`post_tool_batch` / `permission_request` / `permission_denied` / `pre_compact` /
`post_compact` / `subagent_start` / `subagent_stop` / `stop` / `stop_failure` /
`config_change` / `notification` / `task_created` / `task_completed` / `file_changed` /
`cwd_changed` / `dir_added`。

**哪些事件能拦截**：

| 事件 | 能力 |
| --- | --- |
| `pre_tool_use` | block（否决调用）/ rewrite（改写参数） |
| `post_tool_use` | feedback（把否决理由回灌到模型可见的工具结果） |
| `subagent_stop` | 阻断（父回合 feedback） |
| `stop` | 阻断（续跑指令，每回合至多 5 次） |
| 其余全部 | 只执行并留痕，**不能** block / rewrite |

决策公告必须是 **stdout 的全部内容**（单个 JSON 对象）；其余输出一律走 stderr，stdout
里混入别的东西会被丢弃并记录警告：

```json
{"decision":"blocked","reason":"..."}
{"decision":"rewrite","input":{...}}
```

其它键：`matcher`（仅对带工具名的事件生效）、`timeout_ms`（默认 5000）、
`failure_policy`（`continue` / `block`）、`on_timeout`（`pass` / `block`）、
`mode`（`sync` / `async` / `asyncrewake`）、`name`（操作者可见名字）。

**失败语义必须显式声明**：守卫型钩子要 `failure_policy = "block"`，否则"钩子坏了"
与"钩子放行"不可区分。

`config_change` 由 `/reload` 之后派发，但它的 exit-2 否决权已退役——它只记录公告。

hook 进程的工作目录 = 当前会话目录。它能看到的只有白名单里的环境变量（按"存在即标记"
导出：事件不带某键时变量整个缺失，不会出现空串）。

## 5. Lua 插件

```
<项目>/.shadow/lua/<module>/init.lua     项目级（受信任门）
~/.shadow/lua/<module>/init.lua          全局级（不受项目信任门）
```

**双闸**：`[lua] enabled = true` **且** `[flags] experimental_lua = true`，缺一不可。

布局规则：**一子目录一模块，入口固定 `<目录>/init.lua`**。每个模块一个独立 Lua VM，
模块目录是它的文件与 `require` 主根——兄弟模块目录结构性不可达，删目录即删模块。
顶层散置的 `*.lua` 不再装载（会为每个文件给一条迁移警告）。

模块内 `require("lib.util")` 装载本模块子目录里的文件，点分名映射子目录路径。

三个注册面：

```lua
shadow.register_tool("my_tool", "描述", { param = "string" }, function(args) ... end)
shadow.register_hook("pre_tool_use", function(ctx) ... end, "guard", { failure = "block" })
shadow.register_command("my-cmd", "描述", function(args) ... end)
```

- 与内建工具同名时**拒绝注册并警告**（内建优先）。
- `shadow.terminal.write` 的输出被收集为启动诊断，不写终端或协议流。
- 任一模块报错只警告并跳过该模块，不影响会话。
- 项目与全局注册同名工具时项目生效，并告警指明被覆盖的全局工具。

**沙箱**：装载根只有 `TABLE|STRING|MATH|COROUTINE|UTF8`——io/os/package 从根上不存在，
`print` / `dofile` / `load` / `loadfile` / `debug` 也被摘掉，宿主 stdout 只能经
`shadow.terminal.write` 到达。能力只能经 15 个 `shadow.*` 模块：

- **安全面 12 个**（两级都有）：`fs` / `path` / `json` / `regex` / `glob` / `time` /
  `env` / `terminal` / `hashing` / `strings` / `compression` / `os`
- **特权 3 个**（只有全局级拿到）：`process` / `http` / `vault`

限额：默认 30 s / 128 MiB，`[lua] timeout_secs`（1..=600）与 `memory_mb`（16..=1024）
可调。期限覆盖 fs / http / process 等所有阻塞调用，协程也不例外。

**热重载**：手工 `/reload` 会重扫 `.shadow/lua/`；自动热加载**永不**重扫（脚本是可执行
内容，与 hooks / 权限走同一道显式闸）。

写插件前读 `skills/shadow-plugin/SKILL.md`；本仓 `.shadow/lua/` 下有四个真实插件
（`planning` / `code-quality` / `dangerous-caution` / `skill-forced-eval`）可以当范本。

## 6. MCP

```toml
[mcp.servers.docs]
command = "npx"
args = ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"]
env = ["NODE_ENV=production"]

[mcp.servers.remote]
url = "http://127.0.0.1:8080/mcp"     # 或 sse://  / sse+tls://
trusted = false
connect_timeout_secs = 10
```

- 两种形态：`stdio`（`command`）与 `remote`（`url`；`http(s)://` 走 streamable HTTP，
  `sse://` 走 SSE，`sse+tls://` 走 TLS 上的 SSE）。
- 单台失败只产生一条启动警告，不影响其他服务器与会话。
- 多台并发握手，**上限 4**。
- 交互模式下后台接线，首屏不等就绪。
- **`trusted = false`（默认）时工具输出经过数据边界清洗**；`trusted = true` 直通。
- 用 `npx` 时省略 `@latest`——每次启动都会查 registry，多 2~3 秒。

管理面（不用起会话）：

```bash
shadow mcp add       # 声明服务器、立即握手、持久化工具目录
shadow mcp refresh   # 服务器升级后重新握手
shadow mcp list
shadow mcp remove
```

`shadow mcp add` 会把工具目录持久化，所以下一次启动从**第一个请求**起就带着完整工具表
——这对缓存前缀很重要。

整棵 `mcp.servers.<name>` 是安全键：只能写在全局层或个人层。

## 7. LSP

```toml
[lsp]
max_open_documents = 50

[lsp.servers.rust]
command = "rust-analyzer"
args = []
diagnostics = true
startup_timeout_secs = 30
restart_on_crash = true
max_restarts = 3
shutdown_timeout_secs = 10

[lsp.servers.rust.extension_to_language]
rs = "rust"

[lsp.servers.rust.settings]
"rust-analyzer" = { check = { command = "clippy" } }
```

- **惰性启动**：启动只建路由表，不派生进程；首个命中路由的文件访问才启动对应服务器。
- 多个服务器声明同一扩展名时**先注册者生效**。
- 单台启动失败不影响其他服务器与会话。
- 未配置任何 `[lsp]` 时 `lsp` 工具根本不出现在工具表。
- 二进制由你自己装。常见配置见 `doc/lsp-configuration.md`（含 TS 的 `typescript@5`
  必须带 `@5` 这类实测坑）。
- `diagnostics = true` 时编辑后的诊断进上下文。
- 整棵 `lsp.servers.<name>` 是安全键。

## 8. 热重载的两条触发

- **自动**：配置文件与 skills 目录的 watcher。只作用于配置差异，**不重扫 Lua、不重注册
  工具**。
- **手动**：`/reload`。重扫 Lua、重算配置差异，`config_change` hook 之后派发。

为什么工具永不重注册：改工具表会移动 provider 的 `tools` schema，直接断掉缓存前缀。
`/reload` 改完工具相关的配置后需要开新会话才完全生效。
