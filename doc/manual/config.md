# 配置：`shadow.toml`

## 1. 六层配置，后读覆盖先读

| 层 | 位置 | 谁维护 |
| --- | --- | --- |
| 1 出厂默认 | 编译进二进制 | —— |
| 2 管理策略 | 环境变量 `SHADOW_POLICY_FILE` 指向的文件 | 集中管控方 |
| 3 全局 | `~/.shadow/shadow.toml`（Windows `%USERPROFILE%\.shadow\shadow.toml`） | 你，对所有项目生效 |
| 4 项目 | `<项目>/shadow.toml` | 团队，随 git 提交 |
| 5 个人 | `<项目>/.shadow.local/shadow.toml` | 你，不共享（**shadow 不会自动加 gitignore**） |
| 6 环境变量 | `SHADOW_<SECTION>__<KEY>` | 进程环境，优先级最高 |

注意全局层的目录是 `~/.shadow/`，**不是** `~/.config/shadow/`。

## 2. 看清楚当前生效的是什么

```bash
shadow config          # 打印合并后的生效配置，密钥打码
shadow doctor          # 环境与配置健康检查（含 default provider）
```

`shadow config` 是排查配置问题的第一手段，别靠读文件猜合并结果。

## 3. 安全键：写错层会被静默剥离

能改变安全行为的键**不能**写在项目层（第 4 层）。写进去会被剥离并给出一条告警，然后
那个功能就像没配一样。

归类的单源是 `shadow-execpolicy` 的 `SecurityKeyPolicy::classify`。受影响的家族：

| 家族 | 覆盖的键（举例） |
| --- | --- |
| 凭据 | `provider.*.api_key` / `api_key_env` / `auth_file` / `base_url`、`web.search.*.api_key*` |
| 审批 | `permissions.mode`、`permissions.autoMode`、`tools.bash.command_prefix` |
| 沙箱 | `sandbox.enabled`、`sandbox.mode`、`sandbox.image` 之外的策略键 |
| 执行面 | `hooks.<event>.command` / `.prompt`、`mcp.servers.*`、`lsp.servers.*` |
| 文件与目录 | `workspace.additional_directories`、`lua.fs_roots`、`debug.dir`、`features.checkpointing` |
| 网络与上报 | `proxy.url`、整段 `[telemetry]`、`[daemon]`、`audit.*` |

**放哪里**：全局层（第 3）。个人层（第 5）也可以，但个人层里的安全键还额外要求项目
受信（否则同样不生效）。

`base_url` 与密钥同级，因为地址决定密钥被发往哪个端点。

## 4. 新建一个项目：从零开始

```bash
cd my-project
shadow config --init        # 写一份带注释的 shadow.toml（已存在则不覆盖）
shadow doctor               # 确认配置被读到了
```

生成的文件每一段都带注释说明取值与副作用，改的时候直接看文件里的注释。

最小可用配置只需要三件事：**provider 与密钥、默认模型**。

```toml
[provider]
default = "deepseek"

[provider.deepseek]
model = "deepseek-v4-flash"
```

密钥走环境变量 `DEEPSEEK_API_KEY`（OpenAI 用 `OPENAI_API_KEY`，Anthropic 用
`ANTHROPIC_API_KEY`），或写进个人层：

```toml
# .shadow.local/shadow.toml —— 这是完整配置，需要保留段头
[provider.deepseek]
api_key = "sk-xxx"
```

项目层只放**可共享、非安全**的键：

```toml
[provider.deepseek]
model = "deepseek-v4-flash"

[effort]
default = "medium"

[agents]
subagent_concurrency = 4
max_depth = 1

[compaction]
collapse_stage_tokens = 70000
```

`.shadow.local/` 不会被自动 ignore，记得自己加进 `.gitignore`。

## 5. 新建"一系列"项目：用 `include.files` 拆分

一组仓库要共享同一套配置时，不要复制粘贴同一份 `shadow.toml`。用引入：

```toml
# 每个仓库的 shadow.toml
[include]
files = ["../shared/shadow-team.toml"]
```

规则（来自样例与 `shadow-config` 的实现）：

- 路径**相对本文件所在目录**；绝对路径、以 `..` 跳出项目目录、嵌套超过四层都会被拒绝。
- 数组中靠后的文件覆盖靠前的，本文件覆盖全部被引入文件。
- 被引入文件的格式与本文件相同。

安全键的规则不变：即使被引入文件声明了 `api_key`，它出现在项目层的引入链里一样会被
剥离。所以这套拆分适合放**团队统一的模型、effort、子代理并发、压缩阈值、hooks**，
不适合放密钥。

如果一组仓库需要的是同一套密钥与端点，正确做法是把它们写进**全局层**
（`~/.shadow/shadow.toml`），不是项目层。

## 6. 配置段速查

完整取值与副作用以 `shadow.toml.example` 为准（它也是 `shadow config --init` 写出的
正文，两者被一条测试钉成逐字节镜像）。这里只列各段管什么。

### 基础

| 段 / 键 | 作用 |
| --- | --- |
| `[project] name` | 项目名，仅展示 |
| `[include] files` | 引入其它 TOML |
| `[prompt] baseline_file` / `baseline` | 替换系统基线 prompt（二选一，同时写报错）。受信任门约束。保留 `{{TOOLS}}` 占位符 |
| `--system-prompt` / `--system-prompt-file` | 命令行版，优先于 `[prompt]`；与 `--minimal` 互斥 |

### 模型与推理

| 段 / 键 | 作用 |
| --- | --- |
| `[provider] default` | `deepseek` / `openai` / `anthropic` |
| `[provider] user_agent` / `session_header` | 客户端身份（部分网关要求）；只在顶层 `[provider]` 生效 |
| `[provider.<name>] model` | 模型名 |
| `[provider.<name>] context_window` | 上下文窗口，决定自动压缩预算；不设用内建默认 |
| `[provider.<name>] max_output_tokens` | 单次输出上限；Anthropic 必填 |
| `[provider.<name>] max_retries` | 派发层重试次数（默认 3） |
| `[provider.<name>] stream_max_retries` | 流中段重连预算（默认 3），子代理与记忆子代理同享 |
| `[effort] default` | `low` / `medium` / `high` / `max`。同一档位在各厂商的传法不同：DeepSeek 与 OpenAI 兼容端点映射为 `reasoning_effort` 参数（DeepSeek 四档都原样送达，OpenAI 官方不支持 `max`，该档降级为 `high`）；Anthropic 没有 `reasoning_effort` 参数，按档位设置 `thinking.budget_tokens` |
| `[agent] turn_timeout_secs` | 单轮回答上限（0 = 不限） |
| `[agent] subagent_turn_timeout_secs` | 子代理回合上限 |
| `[agents] subagent_concurrency` | 同时运行的 task 子代理上限（默认 4） |
| `[agents] max_depth` | 嵌套深度上限（默认 1 = 子代理不能再派生） |
| `[compaction] collapse_model` | 摘要模型（不设则沿用会话模型） |
| `[compaction] collapse_stage_tokens` | 分阶段压缩启动阈值 |
| `[todo] reminder_enabled` | 任务列表长期未更新时提醒 |

> `turn_timeout_secs` 等键注释掉时**必须连同段头 `[agent]` 一起取消**，否则键会落进
> 上一个段并静默不生效。

### 网络与执行

| 段 / 键 | 作用 |
| --- | --- |
| `[proxy] url` / `no_proxy` | 只作用于 shadow 自身；bash / MCP / LSP / hooks 子进程不继承 |
| `[permissions] mode` | `allow` / `ask`（默认）/ `never` |
| `[permissions] rules_files` | 追加权限规则文件；当前目录的 `shadow.rules` 无需配置即读取 |
| `[sandbox]` | 仅 Linux；`local_direct` / `bubblewrap` / `container` |
| `[workspace] additional_directories` | 附加工作目录（与 `--add-dir` 同效） |
| `[web.search]` | `tavily`（海外）/ `bocha`（国内）；配了才出现 `web_search` 工具 |

代理协议的取值顺序：本段 `url` > 环境变量 > 直连。回环地址始终直连。凭据可写
`${VAR}` 或 `vault://`。

### 观测

| 段 / 键 | 作用 |
| --- | --- |
| `[telemetry] enabled` / `crash_reports` | 默认全关，未配置时不上报任何数据 |
| `[debug]` | 产物根默认 `.shadow/debug/`；档位 `off` / `silent` / `trace` / `verbose` |

调试面的完整说明见 [debug.md](debug.md)。

### 记忆

`[memory]` 段默认全开：`enabled` / `auto_extract` / `extract_every_n_turns` /
`extract_max_turns` / `dream_min_hours` 等。说明见 [memory.md](memory.md)。

### 扩展

| 段 | 作用 |
| --- | --- |
| `[mcp.servers.<name>]` | stdio 或 remote 两种形态，见 [extensions.md](extensions.md) |
| `[lsp.servers.<name>]` | 惰性启动的语言服务器，见 [extensions.md](extensions.md) |
| `[hooks.<event>]` | 23 个生命周期事件，四种执行形态（command / prompt / http / agent） |
| `[flags] experimental_lua` | 实验开关，键名必须在旗标目录内，写错启动报错 |
| `[features] checkpointing` | 关掉后无文件快照、`/rewind` 不可用 |
| `[lua] enabled` / `timeout_secs` / `memory_mb` / `fs_roots` | 用户 Lua 插件，需与 `[flags] experimental_lua` 双闸 |

### 远程与服务

| 段 / 键 | 作用 |
| --- | --- |
| `[serve] audit_enabled` | 回合结束后追加脱敏审计投影（默认开） |
| `[ssh] host` / `user` / ... | 配了 host 与 user 才出现 `/ssh` 工具 |
| `[daemon] relay_addr` / `local_port` | daemon 客户端连出目标与本地 server 端口 |

## 7. 环境变量

**只有固定的一组段接受环境变量覆盖**（`ENV_SCOPE`）：`permissions` / `provider` /
`sandbox` / `telemetry` / `effort` / `model` / `proxy`。写一个不在表里的段
（例如 `SHADOW_MEMORY__ENABLED`）会被进程接受但**什么也不改变，且不报错**。

其它进程级环境变量：

| 变量 | 作用 |
| --- | --- |
| `SHADOW_TRUST_PROJECT=1` | 项目受信（解锁项目级指令文件 / skills / agents / Lua / 个人层安全键） |
| `SHADOW_POLICY_FILE` | 管理策略文件路径 |
| `SHADOW_MINIMAL=1` | 等同 `--minimal` |
| `SHADOW_EFFORT` | 覆盖 effort 档 |
| `SHADOW_LOG` | 日志级别 |
| `SHADOW_SERVE_TOKEN` | serve 的固定 token（可写 `vault://`） |
| `SHADOW_VAULT_PASSPHRASE` | 非交互面的 vault 口令 |
| `SHADOW_PROJECT_DIR` / `SHADOW_ARGUMENTS` | 提供给 hooks / 命令扩展的上下文 |

## 8. 热重载

`/reload` 在会话内重载配置：计算差异并应用五类面。有两条硬约束：

- **工具永不重注册**——改工具表会移动 provider `tools` schema 并断缓存前缀。
- **Lua 重扫只在手工 `/reload` 时发生**，自动面永不重扫（脚本是可执行内容）。

`config_change` hook 在重载实际换入后触发（由 CLI 装配面派发，不在回合循环里）。
注意它的 exit-2 否决权已于 2026-09-23 退役——这个事件只记录公告，不能拦下重载。
