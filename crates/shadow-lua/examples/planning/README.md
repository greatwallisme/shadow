# planning-with-files — shadow Lua 移植

持久化 markdown 计划的 shadow 插件。上游是 CC/Codex 等宿主共用的
`planning-with-files`（SKILL.md 规程 + 生命周期 hook + shell 注入器 + 完成门）。

本模块移植其**机制**，不移植其 shell 分派层——shadow 的 Lua 沙箱直接拿到 context
文档，七个平台的 `.ps1`/`.sh` 适配副本在这里没有对应面。

## 注册面

| 面 | 名称 | 谁触发 | 作用 |
|---|---|---|---|
| hook | `user_prompt_submit` / `inject-plan` | 宿主，每回合 | 注入计划视图；计划文件缺失时改注入 SETUP 块 |
| hook | `post_tool_use` / `sync-reminder` | 宿主，写计划文件后 | 提醒同步阶段状态；报告进度倒退；校验「complete 但仍有未勾选项」 |
| hook | `stop` / `completion-gate` | 宿主，回合结束 | gated 模式下阻断未完成的计划 |
| command | `/plan` | 操作员 | 显式查看当前计划（带参数时参数在前） |
| command | `/session-catchup` | 操作员 | 读同项目旧会话（默认不读，需显式 `metadata`/`replay`） |
| tool | `plan_init` | 模型 | **建三份计划文件**（带骨架与契约，不覆盖已有） |
| tool | `plan_update` | 模型 | 按阶段标题改状态 / 替换 Next Step，原地保留其余字节；置 `complete` 时同步把该阶段的 `- [ ]` 翻成 `- [x]` |

## 三份计划文件的契约

| 文件 | 用途 | 更新时机 |
|---|---|---|
| `task_plan.md` | 阶段、进度、决策 | 每个阶段结束后 |
| `findings.md` | 研究、发现、证据 | 任何发现之后 |
| `progress.md` | 会话流水、测试结果、错误 | 贯穿始终 |

**两个字面标记是解析契约，改一个字节整条流水线就静默失效**（阶段计数恒 0/0，
`plan_update` 永远回 `phase not found`）：

- 阶段标题 `### Phase <N>: <Title>`
- 状态行 `- **Status:** pending | in_progress | complete`

即使计划正文是中文，这两个标记也保持英文拼写——同一份文件还会被别的宿主用
`grep -F` 读取。

**第三个字面标记是勾选框 `- [ ]` / `- [x]`**。它不是装饰：阶段标 `complete` 却
留着未勾选项，就是状态与正文自相矛盾。规则单源在 `lib/templates.lua` 的
`CHECKBOX_RULE`，由四个面共同投递——SETUP 建库规程、稳态注入尾句、`plan_update`
的工具说明、写后校验的提醒文案。`plan_update` 置 `complete` 时机械翻勾选；
`write`/`edit` 直改文件绕得开工具，写后钩子再核对一次并点名违约阶段。

## 建库怎么走

```
plan_init(slug="2026-10-28-my-task")
```

它会：`shadow.fs.mkdir` 建目录 → 写出三份骨架（已存在的文件**不覆盖**，除非
`overwrite=true`）→ 把 slug 写进 `.planning/.active_plan`。

没有计划文件的项目启动时，`user_prompt_submit` 会主动下发 SETUP 块（建库规程 +
解析契约 + 三份骨架），同一个会话只发一次。**这一条是本插件从"只会提醒"变成
"会教怎么建"的分界**：2026-10-28 之前移植只搬了 hook 机制，模型只能靠猜。

## 状态放哪（设计约束，别改回去）

状态 = 视图抑制指纹 + 连续阻断计数 + 并行写守卫基线。落点
`.shadow/pwf-state/<session_id>.json`，一会话一文件。

四个被否掉的落点，各有明确理由（详见 `lib/state.lua` 头部）：

| 落点 | 为什么不行 |
|---|---|
| 模块目录（2026-10-28 前的实现） | 插件装到 `~/.shadow/lua` 后被多项目共写。实测一个文件挤了 109 键 / 54 个 session_id / 2 个计划目录 |
| 项目 `.planning/` | 那是每项目共享，而状态语义是每会话；并发会话互相覆盖，且给 CC 侧留不认识的垃圾文件 |
| Lua 内存表 | 进程一死全丢。`session_id` 是持久的（uuid v7 + `store.resume`），重启后状态必须还在 |
| `.shadow/sessions/<id>/` | 语义最贴切，但该路径已进沙箱写面的取证面 denylist（改写它等于伪造历史） |

## 缓存纪律

注入挂在本回合的 prompt 之后，所以每次注入体不同都会从那一点切断 provider 前缀
缓存。因此：

- 所有注入按**指纹去重**：内容没变就不注入。
- 状态按会话分片，于是两个并发会话不会互相吞掉对方的注入。
- SETUP 块只在文件缺失时出现，补齐后自然消失——它是状态信号，不是每回合噪音。

## 移植对照（CC → shadow）

| CC | shadow | 差异 |
|---|---|---|
| `UserPromptSubmit` hook | `user_prompt_submit` | 一致；shadow 额外要求"返回字符串才算注入" |
| `PreToolUse` 每次工具调用注入 | **不移植** | 注入在工具结果后变化会切断前缀缓存；只在本插件自己的写后提醒上出反馈 |
| `Stop` 门 | `stop` hook | shadow 的 core 帽是每回合 5 次（CC 20），本插件自带更紧的 3 次帽 |
| `SessionStart` 补课 | `/session-catchup`（手动） | shadow 无自动 SessionStart 注入；默认不读会话库 |
| `scripts/init-session.sh` | `plan_init` tool | 不用 shell；目录经 `shadow.fs.mkdir` 创建 |
| `scripts/resolve-plan-dir.sh` | `lib/resolve.lua` | `.active_plan` → 最新 mtime → 项目根旧式布局 |
| `scripts/check-complete.sh` | `lib/plan.lua` 的计数 | 纯 Lua 解析，不 fork |
| `session-catchup.py` | `lib/catchup.lua` | 纯 Lua 读 JSONL，nonce 定界，默认零访问 |
| `templates/*.md` | `lib/templates.lua` | 三份骨架内嵌，供 `plan_init` 与 SETUP 块使用 |
| SKILL.md 的规程 | `lib/templates.lua` 的 `RULES` + 本 README | 规程必须**在模型可读的面**上，不能只活在人读的文档里 |

## 模块布局

```
init.lua          装配 + 七个注册面（无业务逻辑以外的分支）
lib/resolve.lua   计划目录解析、模式 token、路径拼装
lib/plan.lua      task_plan.md 解析（阶段/状态/勾选/决策行）
lib/frame.lua     注入体定界、时间戳归一、UTF-8 安全截断、指纹
lib/state.lua     会话私有状态（落点与四个被否方案的论证）
lib/templates.lua 三份骨架 + 建库规程 + 文件契约
lib/catchup.lua   会话库读取（metadata 计数 / replay 有界摘录）
```

`require("lib.x")` → `<模块目录>/lib/x.lua`；`lib/` 是模块内部代码区，不会被当成
独立模块加载。
