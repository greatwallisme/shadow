# shadow-hooks — Hook 使用指南

Hook 是 shadow 对外部脚本 / 命令 / 服务开放的生命周期钩子：在会话的关键时点
（工具调用前后、回合结束、压缩、换目录……）执行你配置的程序，让它看现场、
做裁决、附加反馈。本文件面向**使用者**；维护者向导见同目录 `CLAUDE.md`。

## 快速上手

在项目根建 `.shadow.local/shadow.toml`（hook 命令属安全键，只能放私有层或全局层，
见下文「放在哪里」），写入：

```toml
[hooks.post_tool_use]
command = "jq -r .tool_input.command >&2; cat >/dev/null"   # 看一眼每条 bash 命令
matcher = "bash"
```

启动 `shadow`（私有层安全键需项目受信：`SHADOW_TRUST_PROJECT=1`，或在 IDE/环境里
固定导出），之后每次 bash 调用你的脚本都会被触发。会话内改了 hooks 配置，
执行 `/reload` 即时生效。

## 放在哪里（配置层与安全键）

| 层 | 能否放 hook | 说明 |
| --- | --- | --- |
| 项目层 `shadow.toml` | 不能 | 随 git 走、全团队可见，加载时被剥掉并出警告行 |
| 私有层 `.shadow.local/shadow.toml` | 可以 | 需本项目受信（`SHADOW_TRUST_PROJECT=1`），未受信时被剥掉并出警告行 |
| 全局层 `~/.config/shadow/shadow.toml` | 可以 | 对本机所有项目生效 |

## 事件词汇表（23 个，全部可配置）

| 事件名 | 触发点 | 决策杠杆 |
| --- | --- | --- |
| `session_start` | 会话首个回合开始 | 无 |
| `session_end` | 退出漏斗（interactive/run/serve 关停） | 无 |
| `user_prompt_submit` | 操作者提交进入回合（prompt 形式专属） | 附加上下文 |
| `user_prompt_expansion` | 展开 prompt（斜杠命令/MCP prompt）的回合头 | 无 |
| `pre_tool_use` | 工具调用前 | **阻断 / 改写** |
| `post_tool_use` | 工具成功结果落地 | **feedback 附加** |
| `post_tool_use_failure` | 工具失败结果落地 | 无 |
| `permission_request` | 审批询问挂起时 | 无 |
| `permission_denied` | 审批被拒 | 无 |
| `pre_compact` | 压缩轮开始前（自动阈值 / 手动 / 恢复轮） | 无 |
| `post_compact` | 压缩完成后 | 无 |
| `subagent_start` | 子代理开始 | 无 |
| `subagent_stop` | 子代理结束 | **阻断（父回合 feedback）** |
| `stop` | 回合完成出口 | **阻断（续跑指令，每回合至多 5 次）** |
| `stop_failure` | 回合以错误收场 | 无 |
| `config_change` | `/reload` 应用后 | 无 |
| `post_tool_batch` | 一批并行工具全部落定、下次请求前 | 无 |
| `notification` | 审批挂起等待操作者 | 无 |
| `task_created` | 任务创建成功 | 无 |
| `task_completed` | 任务状态迁移到 completed | 无 |
| `file_changed` | 外部修改了模型读过的文件（每文件一次） | 无 |
| `cwd_changed` | `/cd` 换目录成功 | 无 |
| `dir_added` | `/add-dir` 加目录成功（合约 232） | 无 |

## 四种命令形态（一段只写一种）

```toml
[hooks.pre_tool_use]
command = "python3 ~/.shadow/hooks/guard.py"      # 1. shell 命令（最常用）

[hooks.user_prompt_submit]
prompt = "cat ~/.shadow/notes/today.md"           # 2. prompt 形式：stdout 注入为
                                                  #    提交原文之后的附加上下文
                                                  #    （仅此事件支持 prompt 形式）

[hooks.pre_tool_use.http]                         # 3. HTTP：2xx 且 body 为 JSON
url = "https://audit.example/hook"                #    公告时可决策；非 2xx 记失败
method = "POST"

[hooks.subagent_stop]
agent = "reviewer"                                # 4. 派生一个命名子代理
prompt = "检查这次改动"
```

## 可选键

| 键 | 默认 | 说明 |
| --- | --- | --- |
| `matcher` | 无（匹配全部） | 工具名通配，如 `matcher = "bash*"`；仅工具类事件有意义 |
| `timeout_ms` | `5000` | 单次运行上限；超时按 `on_timeout` 处置 |
| `failure_policy` | `continue` | 脚本失败（非零退出/信号死亡/超时）后继续还是中止（`FailedAbort` 中止后续 hook 并阻断） |
| `on_timeout` | `pass` | 超时专属处置：`pass` 放行 / `block` 阻断 |
| `mode` | `sync` | `sync` 派发流等待运行（受 timeout 约束）；`async` 后台执行、完成与否不阻塞 |

注意：`allowedEnvVars`（环境变量白名单）与 `once`（运行一次后移除）目前是
程序化装配面（`HookSpec`）的能力，配置文件暂不可表达；配置 hook 的继承环境
固定为 `PATH` 与 Windows 的 `SYSTEMROOT`/`SYSTEMDRIVE`（让裸程序名可解析），
其余继承变量一律不给。

## 决策公告（stdout 契约）

脚本的 **stdout 必须整体是一个 JSON 对象**，其余输出走 stderr。决策词表：
`blocked`（CC 拼法 `block` 等价）、`continue`、`rewrite`。

```jsonc
// 阻断（pre_tool_use：工具不执行；stop：回合不结束，reason 作为续跑指令注入）
{"decision": "blocked", "reason": "先跑测试再提交"}

// 改写工具入参（仅 pre_tool_use，必须带 input）
{"decision": "rewrite", "input": {"command": "echo safe"}}

// 显式放行（只能把零退出的运行保持为放行，不能洗白失败/信号死亡）
{"decision": "continue"}
```

逐事件杠杆（超杠杆的公告按普通运行记录）：

- `pre_tool_use`：`blocked` = 工具被拒，`reason` 进入模型可见的拒绝文本（经
  033 清洗）；`rewrite` = 以 `input` 替换工具入参。
- `stop`：`blocked` = 回合不完成，`reason` 清洗后作为续跑指令注入、同回合重新
  进入模型；**每回合最多连续 5 次**，超出出一次警告并放行完成（hook 不能把
  回合钉死）。
- `subagent_stop`：`blocked` = `reason` 作为反馈注入父回合（子代理已终结，
  父可据此重新委派）。
- `post_tool_use`：`blocked` 的 `reason` 是 **feedback 附加**——清洗后追加到
  模型可见的工具结果尾部（工具已执行，不是否决），多条 hook 的 reason 全部
  附加；该记录同时落会话 JSONL（resume 后仍可见）。
- 其余事件：公告只记录不生效。

词表外的 decision 值（比如 CC 的 `"deny"`）按退出码分类，并出一条诊断告警——
静默丢弃退役。

## hook 能拿到什么

命令 hook 启动时，上下文 JSON 写入 **stdin**（写完即关管道），同时镜像为
`SHADOW_*` 环境变量：

| stdin 键 | 环境变量 | 内容 |
| --- | --- | --- |
| `event` | `SHADOW_EVENT` | 事件名 |
| `tool_name` | `SHADOW_TOOL_NAME` | 工具名（工具类事件） |
| `tool_input` | `SHADOW_INPUT` | 工具入参 JSON |
| `message` | `SHADOW_PROMPT` | 提示文本（prompt 类事件） |
| `command` | `SHADOW_COMMAND` | 被审计的命令原文（bash 类） |
| `cwd` | — | 当前会话工作目录 |
| `old_cwd` / `new_cwd` | `SHADOW_OLD_CWD` / `SHADOW_NEW_CWD` | 仅 `cwd_changed` |
| `added_dir` / `dirs` | `SHADOW_ADDED_DIR` / `SHADOW_DIRS` | 仅 `dir_added`（合约 232）：新加目录与其余附加根列表 |

上表是**键集合**：某事件语义范围外的键仍然出现在文档里，值为 `null`（env 面则整个
键缺失）。各事件实际填哪些键：

| 事件族 | 有值的键 |
| --- | --- |
| 工具类（`pre_tool_use` / `post_tool_use` / `post_tool_use_failure` / `permission_request` / `permission_denied`） | `tool_name`、`tool_input`；`command` 仅 bash 类调用与权限事件有值 |
| `task_created` / `task_completed` | `tool_name` |
| `user_prompt_submit` / `user_prompt_expansion` / `pre_compact` / `post_tool_batch` / `file_changed` / `config_change` | `message` |
| `notification`（审批挂起） | `message` 与 `command` 取**同一段**审批文本 |
| `cwd_changed` | `cwd`（= 新目录）、`old_cwd`、`new_cwd` |
| `dir_added` | `added_dir`、`dirs` |
| `session_start` / `session_end` / `stop` / `stop_failure` / `subagent_*` / `post_compact` | 仅身份面（`cwd` / `session_id` / `effort` / `subagent`） |

环境变量面按「存在即标记」导出：该事件不带这个键时，变量整个缺失，不会出现空字符串。

hook 进程的工作目录 = 当前会话目录（`cwd_changed` 时 = 新目录）。退出码语义：
`0` 正常；非零 = 失败；死于信号 = 失败（`continue` 公告不能洗白信号死亡）。

## 可运行示例（均经真链冒烟验证）

```toml
# 1. 危险命令守卫：拒绝 rm -rf，拒绝文本模型可见（经清洗，注入无效）
[hooks.pre_tool_use]
command = "jq -r '.tool_input.command' | grep -q 'rm -rf' && echo '{\"decision\":\"blocked\",\"reason\":\"禁止递归删除\"}' || true"
matcher = "bash"

# 2. 提交守卫：回合结束先拦一次，让模型补跑检查（每次触发只拦一次）
[hooks.stop]
command = "if [ ! -f /tmp/stop.done ]; then touch /tmp/stop.done; echo '{\"decision\":\"blocked\",\"reason\":\"先运行测试再结束\"}'; fi"

# 3. 结果审读：每个 bash 结果附加一条提醒（附加，不替换真实输出）
[hooks.post_tool_use]
command = "echo '{\"decision\":\"blocked\",\"reason\":\"检查 diff 后再继续\"}'"
matcher = "bash"

# 4. 审计留痕：事件流水追加到私有日志（零决策）
[hooks.post_tool_batch]
command = "jq -r .message >> ~/.shadow/audit.log"

# 5. 换目录感知：拿 old_cwd/new_cwd
[hooks.cwd_changed]
command = "jq -r '\"\\(.old_cwd) -> \\(.new_cwd)\"' >> ~/.shadow/cd.log"

# 6. 收尾通知（慢脚本也不阻塞退出：10s 帽，超时出警告行）
[hooks.session_end]
command = "curl -s https://notify.example/over >/dev/null"
timeout_ms = 8000
```

## 排错

| 现象 | 原因与处置 |
| --- | --- |
| 启动报「ignored — this project is untrusted」 | hook 在私有层但项目未受信：`SHADOW_TRUST_PROJECT=1` 或挪到全局层 |
| 启动报「ignored — the project layer never carries security keys」 | hook 写进了项目层 `shadow.toml`：挪到 `.shadow.local/` 或全局层 |
| 启动报「declare one of command/http/prompt/agent」 | 段里没有命令形态（或键被安全键剥离只剩空段） |
| 脚本跑了但毫无效果 | stdout 不是**纯** JSON 公告（杂音会丢弃决策并出诊断告警）；改把杂音写到 stderr |
| 报「must be one of」列事件名的错误 | 事件名拼错；以本页词汇表与 `shadow.toml.example` 为准 |
| 未知 decision 值（如 `deny`） | 按退出码分类且有诊断告警；改用 `blocked`/`block` |
| `/reload` 后 hooks 没换上 | 被拒回合（解析失败）保持旧值；修好配置再 `/reload`，成功应用会出摘要行 |
| 会话结束很慢 | `session_end` 等 hook 在 10s 帽内 awaited；把慢工作放进脚本自己后台化 |

## 代码位置

- 词汇表与决策矩阵（单源）：`crates/shadow-hooks/src/event.rs`
- 运行器（stdin/env/超时/组杀/公告解析）：`crates/shadow-hooks/src/runner.rs`
- 配置解析（键与拼写校验）：`crates/shadow-config/src/lib.rs`（`resolve_hook_*`）
- 配置样例（与 `config --init` 逐字节同源）：`shadow.toml.example`
- 行为合约：`specs/shadow-013-hooks-system.spec.md`（系统）、
  `specs/shadow-079-m2-hooks-decision-semantics.spec.md`（决策）、
  `specs/shadow-184-hooks-robustness-observability.spec.md`（可观测）、
  `specs/shadow-229-hooks-event-faces-continuation.spec.md`（事件面与续跑）

## 会话身份与收割链 env（REQ-SHADOW-042-HOOKS）

`command` / `prompt` 钩子子进程在既有 `SHADOW_*` 事件载荷镜像之外，额外导出**会话身份三键**：

| 环境变量 | 条件 | 值 |
| --- | --- | --- |
| `SHADOW_SESSION_ID` | 恒定 | 当前会话 id（钩子落会话专属文件/日志关联） |
| `SHADOW_EFFORT` | effort 有值时 | 当前 effort 档（`/effort` 翻转后即时可见） |
| `SHADOW_SUBAGENT` | 子代理面 spawn 的钩子 | 恒为 `1`；主会话**不导出该键**（按存在性判断） |

### 收割链（`[hooks] session_env = true` 时）

`shadow.toml` 开启 `session_env` 后，`session_start` / `cwd_changed` / `file_changed` 三类
事件的钩子额外拿到 `SHADOW_ENV_FILE`——指向该钩子专属的环境文件
`~/.shadow/session-env/<会话id>/<事件>-hook-<序号>.sh`（目录已建好，多钩子各拿各文件不竞争）。
钩子往该文件写 `export KEY=value`，**之后每次 Bash 工具执行会先按文件名排序 source 全部
这些文件**（目录缺失静默跳过）——这就是「钩子设置后续 shell 环境」的官方通道。

```bash
# [hooks] 段示例
[hooks]
session_env = true          # 默认 false；显式开启收割链

[hooks.session_start]
command = 'echo "export SHADOW_PROXY=http://127.0.0.1:7890" >> "$SHADOW_ENV_FILE"'
```

安全语义：`SHADOW_ENV_FILE` 导出本身**按存在性**——`session_env` 关闭（默认）时钩子拿不到
该键；身份三键与既有载荷镜像同属钩子载荷面（有意不脱敏，与 stdin JSON 同内容）。

