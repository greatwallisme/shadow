# shadow

**[English](README.md)** | 简体中文

轻量、极速、模块化、多平台的 agent harness。TUI / CLI / SDK / 远程控制共享同一套
core 与协议层，发布形态是**一个 Rust 静态二进制**（32 个 crate 的单个 workspace，
cargo 构建，无运行时依赖）。

目标不是"再造一个 Claude Code"，而是在三件事上做到同级替代品做不到的程度：
**缓存命中率是硬工程指标**（长期实测 >99.5%）、**单二进制零数据库**、**缓存前缀
字节稳定被合约与回归测试钉死**。

---

## 1. 架构与特点

### 1.1 分层：依赖自下而上

```
        shadow-cli（二进制入口：交互 TUI / run / rpc / serve / daemon / 管理子命令）
              │
   ┌──────────┼───────────┬────────────┬──────────────┐
   │          │           │            │              │
shadow-tui  shadow-server shadow-sdk  shadow-daemon  shadow-webui
   │          │           │            │              │
   └──────────┴───────────┴────────────┴──────────────┘
              │
        shadow-core（主循环 / 工具编排 / 压缩 / 子代理 / 文件检查点）
              │
   ┌──────────┼─────────┬──────────────┬───────────┬─────────────┐
shadow-provider shadow-lua shadow-hooks shadow-mcp shadow-memory shadow-lsp ...
              │
        shadow-protocol（事件词汇表 / wire schema / 脱敏 / 跨 crate HTTP 单源）
```

- **`shadow-protocol` 是最底层共享真源**：事件种类、wire 版本、敏感键 redaction、
  跨 crate HTTP、git 探测都在这里。上层不准自建第二份。
- **core 是库 crate，不注入 UI**；TUI 只渲染不决策；`shadow-server` 只是传输层。
- **单源纪律**贯穿全仓：frontmatter 切分在 `shadow-frontmatter`、提示注入清洗在
  `sanitize_for_model_context`、系统提示拼装在 `compose_system_prompt`——各接入面
  不得旁路自建。
- **`shadow-testkit` 只进 `[dev-dependencies]`**，生产依赖图里不存在。

### 1.2 四种运行模式，同一套 core


| 模式   | 命令                             | 用途                                  |
| -------- | ---------------------------------- | --------------------------------------- |
| 交互   | `shadow`                         | 默认 TUI                              |
| 一次性 | `shadow run "<prompt>" [--json]` | CI / 脚本                             |
| 程序化 | `shadow rpc`                     | JSON-RPC 2.0 over stdio，SDK 的传输面 |
| 远程   | `shadow serve`                   | WebSocket + 内嵌 Web UI               |

外加 `shadow daemon`（内网实例经公网中继给外网浏览器）、`shadow vault`（本地加密
凭据库）、`shadow mcp` / `shadow stats` / `shadow doctor` / `shadow gc` 等管理面。
四模式共享同一 agent 循环与事件模型——`shadow-sdk` 的进程内 API 与 `shadow rpc` 的
进程外协议是同一份语义的两面。

### 1.3 硬指标


| 指标                 | 验收线     | 由什么把守                                                                                  |
| ---------------------- | ------------ | --------------------------------------------------------------------------------------------- |
| 冷启动               | < 300 ms   | PRD 验收线；由手动 soak profile 测量，不是单元测试能证明的量                                |
| 稳态内存             | ≤ 60 MB   | `test_idle_rss_under_60mb` + 分配器策略钉定                                                 |
| 单核 CPU（流式稳态） | ≤ 4%      | `test_long_session_streaming_cpu_bounded` + soak 门 `test_gate_cpu_fails_over_four_percent` |
| **稳态缓存命中率**   | **≥ 99%** | 前缀字节守卫 + 破缓存告警 + 录制回放                                                        |

> 命中率这一行要展开说：**长期使用下来，跑长时间任务时 `deepseek-v4.1-flash` 与
> `glm-5.3-flash` 的实测命中率都可以稳定在 99.5% 以上**。PRD 的验收线写的是 ≥ 99%，
> 留出的余量是给「首次请求」「压缩后首请求」这类结构性必然 miss 的。

### 1.4 缓存前缀稳定是第一法则

这不是宣传语，是全仓最硬的一条工程约束，违反它的改动会被打回：

- **system prompt 拼装一次**，只在工具集变化时重建；skills 清单、记忆索引、指令
  文件注入次序全部固定，进稳定前缀后禁止变异。
- **工具表字节稳定**：固定插入序跨轮不变；JSON key 顺序稳定，防序列化抖动。
- **旗标值不进前缀**：`FlagState` 用旁路表，由 `test_flag_flip_preserves_request_bytes`
  把守——翻转实验开关不得改变请求字节。
- **一次性内部请求不污染主缓存**：压缩摘要请求带 `skip_cache_write`，且复用父会话
  相同前缀（摘要调用本身就是缓存命中）。
- **破缓存即告警**：逐轮计算 miss token、计成本，命中跌 >5% 且绝对跌 ≥ 2000 tok
  即归因（系统提示变 / 工具变 / 模型变 / 门闩翻转 / TTL 过期 / idle 间隙）。
- **压缩后重置缓存基线**：合法降幅不被误报为破缓存。
- 微压缩（见 §4.6）刻意只在**空闲 30 分钟**后动工，因为那时缓存大概率已过期，
  「破前缀」的代价已经付过。

三者（DeepSeek 全自动缓存 / OpenAI 兼容 / Anthropic 显式断点）的能力差异收敛在
`shadow-provider` 的**能力模型**里，上层不直连厂商差异。

### 1.5 纯文件，零数据库

会话 = append-only JSONL 事件日志（`<project>/.shadow/sessions/<id>.jsonl`），文件
即状态；会话树与 fork/resume 靠事件流重建。**没有 SQLite，没有嵌入式数据库，没有
任何向量检索**。审计是同一批事件经脱敏投影写出的第二份文件，记忆是纯 markdown。

### 1.6 体量与资源

单静态二进制（musl 静态分发，linux/macOS/windows 三平台同源），稳态 RSS 门 ≤ 60 MB。
PRD 对体积**不设硬门槛**，只对内存与启动设——具体体积随构建配置浮动，别拿它当指标。

---

## 2. 开发方式

### 2.1 合约驱动（contract-first）

**任何一条需求、一个 bug 修复、一次行为变更，都必须先落到
`specs/generated/<crate>.spec.md` 的场景里，再由场景驱动代码。** 判断标准很硬：

> 如果这次改动在合约里找不到对应场景，那么它没有被定义过，不允许开始写代码。

现状：32 份活合约（一 crate 一份），1271 个场景，每个场景的 `那么` 必须能被一个
**具名测试**判定——场景指向不存在的测试或测试夹具即"假见证"，会被守卫拦下。

七步流程（前置，不是事后）：


| 步 | 做什么                                                 | 门禁判据                                   |
| ---- | -------------------------------------------------------- | -------------------------------------------- |
| 1  | 在 `specs/generated/<crate>.spec.md` 追加 Rule/场景    | 先于任何代码改动；异常场景 ≥ 正常场景     |
| 2  | `agent-spec lint <spec> --min-score 0.7`               | 0.7 以上且 exit 0                          |
| 3  | `agent-spec contract <spec>`                           | 读决策/边界/完成条件；Forbidden 是绝对规则 |
| 4  | `agent-spec lifecycle <spec> --code . --format json`   | 0 fail 0 skipped                           |
| 5  | `agent-spec guard --spec-dir specs/generated --code .` | 全仓一次，非递归                           |
| 6  | `agent-spec explain <spec> --format markdown`          | 人读合同级摘要，不读 diff                  |
| 7  | `agent-spec stamp` / `archive`                         | Git trailer 建立合同↔提交溯源             |

**第 4 步纪律不可协商**：lifecycle 失败时义务是修代码，不是改合同。为了让验证变绿
而放松场景叫谄媚（sycophancy），不是修复。

配套还有需求文档（`knowledge/requirements/`，EARS 条款）与 `scripts/spec-gate.sh`
（四 gate + 结构守卫 + selector-ownership 守卫 + 顶层锁，`.githooks/pre-commit`
与 CI 都跑它）。

### 2.2 工具：张汉东老师的 `agent-spec`

上面这套合约体系的工具是 **[agent-spec](https://github.com/ZhangHanDong/agent-spec)**，
作者张汉东（本仓实测版本 1.4.0）。它把「合同」从一个 markdown 文档变成可执行的门禁：

- `lint` 打分（场景结构、边界段、可判定性）；
- `contract` / `explain` 渲染决策、边界、完成条件；
- `lifecycle` 真的去跑场景挂的测试，出 fail / skip 账；
- `guard` 对一次变更集做全仓合约执法；
- `stamp` / `archive` 把合约与提交绑成可追溯链。

本仓的用法有两条**实测得出**的射程限制（写在这里，免得下一个人重踩）：

- `lifecycle` 只吃单个 spec，多给路径即报错；`lint` 才支持 `*.spec.md` 批量。
- 成本 ≈ 0.365 s × 场景数，与每场景的选择器数无关。所以省时间的唯一杠杆是**按行为
  归场景、让一条场景挂它全部的见证测试**，不是砍选择器。

### 2.3 shadow 自己是怎么被开发出来的

**前期**用 Claude Code + `deepseek-v4.1-flash` / `glm-5.3-flash` 开发。

**TUI 功能实现之后，开发工作流切成 shadow 自己迭代自己**——同一个模型（
`deepseek-v4.1-flash` / `glm-5.3-flash`），跑在 shadow 里，改 shadow 的代码。
这不是 demo：本仓的 `.shadow/` 下就常驻着这套自举用的技能、插件与规划文件。

自举能成立的前提正是 §1.4 与 §2.1：缓存命中率够高，长任务才烧得起 token；合约门禁
够硬，模型自己改自己才不至于一路把仓库改烂。

---

## 3. 自带的 skill

`skills/` 是 skill 的**唯一真源**（13 个 skill 目录 + 一份开发说明 `README.md`）。
运行态副本在 `.shadow/skills/`（本仓已是指向 `../skills` 的整目录软链）。

> 注：`skills/README.md` 自称"共 11 个"，与目录实际条目（13 个）不一致，那份文档尚未更新。

**本目录不会被 shadow 加载**——要启用，把整个 skill 目录复制到
`<user>/.shadow/skills/<name>/`（用户级）或 `<project>/.shadow/skills/<name>/`
（项目级，**项目须受信**，未受信时一个都不收集且只给一行诊断）。

### 3.1 作用于 shadow 自身（5 个）


| skill            | 干什么                                                                                                                        |
| ------------------ | ------------------------------------------------------------------------------------------------------------------------------- |
| `shadow-plugin`  | 写/修 shadow 的 Lua 插件——注册 tool、hook、slash command，读注入的 context 文档，选 hook 事件与返回值，用 `shadow.*` stdlib |
| `cc-plugin-port` | 把 Claude Code 插件移植到 shadow——逐组件映射，并先讲清哪些 CC 特性在 shadow 没有对应面                                      |
| `skill-creator`  | 新建/修改 shadow skill，并用 eval 集实测 description 的触发准召                                                               |
| `code-review`    | 多 agent 代码评审：定范围→找候选→逐条验证→出带类型的 findings 报告，可选 `--fix`                                           |
| `init`           | 建/审/优化 `AGENTS.md`：六维质量评分 → 报告 → 定向 diff。含 shadow 与 CC 的指令文件语义差异                                 |

### 3.2 作用于 Rust 代码与通用动作（8 个）


| skill                  | 干什么                                                        |
| ------------------------ | --------------------------------------------------------------- |
| `rust-guidelines`      | 写任何 `.rs` 之前必须先读的微软风格规范，零警告零错误         |
| `rust-design-patterns` | GoF 模式与 Rust 惯用法、反模式；trait object vs 泛型 vs 枚举  |
| `rust-concurrency`     | 线程/原子/async/无锁数据结构/内存序/执行器/work-stealing      |
| `rust-hex-arch`        | 六边形架构（ports & adapters）的分层落地与迁移                |
| `rust-mlua`            | mlua 嵌入 Lua 的全部 API 面（含 `vendored`、UserData、async） |
| `python-engineer`      | Python 后端：API / async / ORM / 队列 / 测试 / 性能           |
| `commit`               | 收集 git status/diff/branch 后产出一次提交                    |
| `grilling`             | 用 AskUserQuestion 一轮轮逼问，把计划/决策压成设计树          |

大部分 skill 是「`SKILL.md` + 若干按需加载的附件」：附件不进上下文，只有正文指名
要读时才读。`rust-concurrency`（41 篇）、`rust-hex-arch`（15 篇）、
`rust-guidelines`（12 篇编号准则）本质是手册而不是提示词。

用哪个、怎么启用、怎么验证（结构检查 + 触发 eval）见 `skills/README.md`。

---

## 4. 功能取舍

每一条都先说**为什么这么选**，再说**代价是什么**。没有零代价的设计决定。

### 4.1 为什么不内嵌 git

**取舍**：不做 `git2`/`gix` 这类内嵌库，git 操作一律走 `bash` 工具。运行时与 git
相关的代码只有两处 `git` 子进程（页脚分支标签、LSP 诊断的 `.gitignore` 过滤），外加
一处**不调子进程**的 HEAD 戳（直接读 `<gitdir>/HEAD` 的内容做稳定性判据）。

**理由**：agent 本来就能跑 `git`，内嵌库不增加能力，只增加依赖、体积与三平台构建
风险。更关键的是——**git 操作走 `bash` 才会过权限门与危险命令启发式**。`dangerous-caution`
插件正是在这个面上拦 `git checkout <path>`（它还原的是暂存区而不是 HEAD）那类会静默
回退改动的命令；内嵌库反而会绕掉审批面，让危险操作变成不可拦的进程内直调。

**代价**：没有内建 diff 审阅面板与结构化 commit 对象，输出是非结构化文本，模型得自己
读 diff。

### 4.2 为什么目前没有 team 模式

**取舍**：v1 不实现多 agent 协作/团队模式。现行协作模型是「父子单线、兄弟隔离、
只经父中转」——子代理之间不能直接对话，父只收 1000-token 结果；归因靠单条 JSONL
上的 `origin.subagent_id` 字段。子代理间的直接通信与 inter-agent 邮件是被**明确排除**
的设计项，不是待办。

**理由**：当前形态下多 agent 互聊并不好用，**纯浪费 token**。每个 peer 都是完整上下文、
都自己发 provider 请求，token 成本线性叠加；而它想换来的收益（并行探索）已经被
4 路 fanout + 保序回填覆盖了。更要命的是它破坏聚合账目——单写者事件日志要求「一个
seq 权威、一条时间线」，P2P 协作会造出无单一 seq 权威的事件，缓存前缀与归因都会失守。

**代价**：做不了「多个长期 agent 互相对话」的编排范式。目前靠 planning 插件 + `task`
工具组合替代，够用但不优雅。团队/企业的**共享与协作**需求不在此列——那部分由
`shadow serve`（多人连同一实例）+ 审计导出 + 配置策略层覆盖。

### 4.3 为什么限制 subagent 并发数目

**取舍**：两层独立闸。工具层 `PARALLEL_LIMIT = 8`（一次批内并发工具执行数），
子代理层 `Semaphore = 4`（同时在跑的 child loop 数，`[agents] subagent_concurrency`
可配）。第 5 路**排队**而不是失败，排队有独立限时且不占用运行预算。

**理由**：每个 child 是完整会话、自己发 provider 请求，无界扇出会直接撞 429/TPM 并把
重试预算烧光。而结果按原始顺序回填、每 child 结果帽 1000 token，所以 20 路扇出不会让
父的临界路径更快，只会一次性往父上下文里塞 20k token——宁可排队，也不要「看起来并行
其实全在抢限流」。再叠上单核 4% / 60 MB 的硬件红线。

**代价**：宽幅只读调研（比如一次扫十几个模块）要排队。这是默认值不是硬上限，可配。

### 4.4 为什么主 agent 和子 agent 共用一个模型

**取舍**：子循环直接复用父的 provider 句柄——同一 model、凭据、能力模型
（context_window / max_output_tokens / 缓存模式 / usage 字段映射）与重试预算。
agent frontmatter 里的 `model` 键曾在格式中声明但从未接线，2026-09-22 作为六个
「零消费者」键之一**摘除并改为解析期报错**。唯一的分模型面是 `[compaction] collapse_model`（摘要请求用更便宜的模型）。

**理由**：一个 provider 句柄同时承载模型与一整组缓存/能力参数，换模型 = 换一整套
能力与缓存命名空间。共用句柄让子会话的前缀、缓存与计量天然一致，也让「子代理结果计入
父回合聚合预算」这条账目成立。

**代价（这是当前的真实缺口）**：机械型子任务（grep、读文件、格式化）用强模型是浪费。
补法已经存在——`collapse_model` 证明了「按用途分模型」的通路可行，把它推广到
`[agents]` 的 per-spec model 覆盖是可做的下一步，代价是要为每个新模型把能力
（context_window、缓存模式、usage 字段）显式声明，否则缓存与预算算术会静默失真。

### 4.5 为什么用内嵌 Lua，而不是内嵌 QuickJS 或直接调第三方 TS/Python

**取舍**：Lua 5.4 + mlua（`vendored`——Lua 源码编进二进制，不依赖系统 Lua、三平台
同源）。装载根白名单 `TABLE|STRING|MATH|COROUTINE|UTF8`，io/os/package 从根上不存在；
per-instruction deadline hook（逐线程，含协程）、`set_memory_limit`（默认 128 MiB /
30 s）、15 个 `shadow.*` 白名单模块。脚本布局是一模块一目录一 VM，删目录即删模块。

**理由**：单静态二进制 + 零外部运行时。Node/TS 与 Python 要么要求用户装解释器
（破坏单二进制、多版本漂移、Windows 上尤其糟），要么把解释器也编进去（体积与构建
复杂度暴涨）。而"跑一个 python/ts 脚本"本来就能做——`bash` 与 `shadow.process`
已经覆盖了子进程形态。

Lua 相对子进程的**独有**收益在于它不只是"能跑代码"：

- 能注册工具进工具表（模型可见，schema 参与工具表字节稳定性）；
- hook 能 veto / rewrite 工具调用并结构化返回，子进程只能靠退出码与 stdout；
- 每次调用零进程启动开销；
- 能力按 `shadow.*` 白名单授予，而不是整个 OS——这与「危险命令必须可拦」是同一套哲学。

**代价**：Lua 生态比 JS/Python 小，写插件要学 `shadow.*` 而不是随手 `import requests`。

### 4.6 为什么有微压缩

**取舍**：`TIME_BASED_IDLE = 30min` 的空闲微压缩——把最近 `MICRO_KEEP_TOOL_ROUNDS = 5`
个完整工具轮之外的 `role:"tool"` 消息体替换为占位符，**一条消息都不删**，纯本地执行、
零 provider 请求。

**理由**：实测构成里 tool_result 是绝对大头（某长会话 user_prompt 1207 B vs
tool_result 833 KB）。触发点选"空闲 30 分钟"，是因为 PRD 口径认定此时缓存大概率已过期
——「破前缀」的代价已经付过，把旧工具体清成占位是白捡的 token；热缓存期间不动它才守得
住 >99.5%。

**为什么不删消息**：删消息会断角色交替、留下孤儿 `tool_result`（直接 400），还会连带
删掉夹在中间的操作者指令——旧形态正是这么坏的，2026-11-13 才改成占位语义。

**为什么保最近 5 轮**：模型正在用的就是这几轮，全清会逼它重跑工具。这个数字取自
claude-code 的同一窗口，理由相同。

**代价**：空闲回来后的第一轮必然破一次缓存（但缓存本来已过期）；旧工具输出被占位后，
模型若要用得重新读文件。

### 4.7 明确不做的红线

以下几条是**产品级硬约束**，不是"暂未实现"：


| 不做                                    | 原因                                                                 |
| ----------------------------------------- | ---------------------------------------------------------------------- |
| SQLite / 任何嵌入式数据库               | 会话是 append-only JSONL，纯文件即状态；引入库即引入并发写与迁移风险 |
| 向量 / embedding / 语义检索             | 记忆是结构化 markdown + grep。连 roadmap 也不考虑                    |
| Ollama / llama.cpp 本地模型             | 全部走云端 API provider，不自研推理引擎                              |
| OpenAI Responses API（`/v1/responses`） | 只走 `/chat/completions`。这是唯一留了重议口的排除项                 |

---

## 5. 使用指导目录

完整手册在 **[`doc/manual/`](doc/manual/README.md)**。按主题：


| 文档                                                     | 内容                                                                                                              |
| ---------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------- |
| [doc/manual/tui.md](doc/manual/tui.md)                   | TUI 使用与**全部快捷键**：滚动/输入栏编辑/提示历史/面板/子代理视图/中断退出/命令/审批框/提问框                    |
| [doc/manual/instructions.md](doc/manual/instructions.md) | 指令文件 `AGENTS.md` / `CLAUDE.md`：eager 前缀链与 lazy 尾部通道、`paths` 限定、`@import`、信任门                 |
| [doc/manual/config.md](doc/manual/config.md)             | `shadow.toml` 怎么配：六层配置、`config --init`、`include.files` 拆分、安全键落点、新建项目或一组文档时的推荐布局 |
| [doc/manual/compaction.md](doc/manual/compaction.md)     | 压缩与上下文管理：空闲微压缩、分阶段摘要、`/compact [focus]` / `select`、阈值推导                                 |
| [doc/manual/tools.md](doc/manual/tools.md)               | 全部内建工具的固定插入序、条件工具的可见性、任务列表与提醒、结果三面投影                                          |
| [doc/manual/webui.md](doc/manual/webui.md)               | `shadow serve` 与浏览器 Web UI：启动、token、`--detach`、能力面与已知边界                                         |
| [doc/manual/relay.md](doc/manual/relay.md)               | 中继（daemon 模式）：内网实例经公网 relay 给外网浏览器，Noise XX 端到端加密、许可名单、key                        |
| [doc/manual/sdk-rpc.md](doc/manual/sdk-rpc.md)           | SDK（进程内库）与 `shadow rpc`（进程外 JSON-RPC）：协议、方法、一致性套件                                         |
| [doc/manual/memory.md](doc/manual/memory.md)             | 跨会话记忆：`MEMORY.md` 索引、主题文件、自动抽取、`/dream`、`/remember`、召回机制                                 |
| [doc/manual/debug.md](doc/manual/debug.md)               | debug 面：档位、`/debug` 面板、`shadow stats` / `doctor`、incident bundle、栈符号化、`--debug`                    |
| [doc/manual/sessions.md](doc/manual/sessions.md)         | 会话：JSONL 布局、resume / fork / `/resume` / `/rewind`、`shadow gc`、审计导出                                    |
| [doc/manual/extensions.md](doc/manual/extensions.md)     | 扩展：Lua 插件、skills、agents、hooks、slash commands、MCP、LSP、配置热重载                                       |
| [doc/manual/security.md](doc/manual/security.md)         | 安全面：三层权限、危险命令启发式、审批、沙箱、vault、信任门控、提示注入清洗                                       |
| [doc/manual/ssh-ide.md](doc/manual/ssh-ide.md)           | SSH 远端执行与 IDE 集成（VSCode 扩展、`/ide`、选区上下文）                                                        |
| [doc/manual/cli.md](doc/manual/cli.md)                   | CLI 参考：全部子命令与全局 flag、退出码、环境变量                                                                 |
| [doc/manual/contributing.md](doc/manual/contributing.md) | **贡献者指南**：工具链、合约七步、`spec-gate.sh` 四 gate 与三守卫、`shadow-contract` 冻结表面、测试资源回收 |

只想马上开始：

```bash
cargo build --release            # 或装静态版 target=x86_64-unknown-linux-musl
cd your-project && shadow        # 交互 TUI，按 ? 看快捷键
shadow config --init             # 生成带注释的 shadow.toml
```

---

## 6. 后续计划

### 6.1 worktree

把「一次任务一个 git worktree」做成内建能力：agent 在独立 worktree 里改代码，主工作树
保持干净，多任务并行时不互相打架，完成后由人决定是否合回。所需的事件面
（`worktree_create` / `worktree_remove`）已在 hooks 事件表里预留为 roadmap。

### 6.2 workflow（声明式多步编排）

把一串 agent 步骤写成声明式配置后自动执行——阶段、依赖、每步的 agent/工具面、失败与
人工介入点都在配置里表达，而不是靠模型即兴串联 `task` 调用。目标是让「可重复的多步
流程」与「一次性的探索」分开：后者继续用对话，前者应该可评审、可版本化、可重放。

这两项之外，尚未实现的 PRD roadmap 项（IDE 之外的移动 App、SSO/RBAC、插件 marketplace、
L10n、macOS/Windows 沙箱强化等）在 `doc/prd-non-v1-inventory.md` 里逐条记账。

---

## 7. 参考项目

shadow 的设计是在读透几个同类实现之后做的取舍，**不是照抄**。主要来源：


| 项目                                                     | 借鉴了什么                                                                                                                   | 明确没借鉴                                                                     |
| ---------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------ | -------------------------------------------------------------------------------- |
| pi                                                       | 前缀纪律（系统提示冻结、工具表稳定、每请求至多一个消息级 marker）、三断点模式、会话树 JSONL、极简核心能力外置                | jiti 热加载 TS 扩展（改 Lua）、Bun 运行时                                      |
| Claude Code                                              | 缓存分块与门闩（latch）、fork 共享前缀的压缩、破缓存检测、skills/agents 格式、auto-memory 与 dream、hooks 事件表             | 闭源扩展机制；`skill_listing` 增量注入（改为静态 `<available_skills>` 快照层） |
| [codex](https://github.com/openai/codex)                 | 重度 crate 模块化、分层执行策略（execpolicy + 危险命令启发式）、压缩作为一等公民轮次、工具编排四层、子代理结果 1000-token 帽 | Responses API 传输层、SQLite 状态库（改纯文件）                                |
| [agent-spec](https://github.com/ZhangHanDong/agent-spec) | 整个合约驱动开发流程的工具底座（lint / lifecycle / guard / stamp）                                                           | ——                                                                           |

第三方分析读物（同样影响过设计决策）：

- 张汉东《pi 的设计艺术：构建生产级 Coding Agent》——极简核心/能力外置、组合而非内建；
- 张汉东《驾驭工程：从 Claude Code 到 AI 编码》——提示注入、微压缩、CLAUDE.md 指令
  文件、Feature Flags、Effort。

逐条对照的取证记录在 `doc/reference/`（压缩机制、记忆机制、提示机制、检查点、
LSP 等各有一份三家对照表，全部 file:line 引用）。

---

## 8. 仓库导览


| 路径                      | 内容                                                                  |
| --------------------------- | ----------------------------------------------------------------------- |
| `crates/`                 | 32 个 crate，每个有 `CLAUDE.md`（动它之前先读）                       |
| `specs/generated/`        | 32 份活合约，一 crate 一份，1271 个场景                               |
| `knowledge/requirements/` | EARS 需求文档                                                         |
| `skills/`                 | skill 唯一真源（13 个 skill）                                         |
| `doc/`                    | `prd.md`（需求）→ `hld.md`（架构定案）→ `dev-plan.md`（权威进度源） |
| `doc/manual/`             | 使用手册（见 §5）                                                    |
| `doc/reference/`          | 与同类项目的逐条对照取证                                              |
| `docs/protocol/`          | 进程外协议规范（语言无关）                                            |
| `scripts/spec-gate.sh`    | 四 gate + 三结构守卫                                                  |

常用命令：

```bash
cargo build --workspace          # 需要先有可用的 target 目录
cargo test --workspace           # 本地：全部测试，含浏览器套件（需要 chromium）
cargo clippy --workspace --all-targets    # 零警告是硬性标准
cargo fmt --check
agent-spec lint --min-score 0.7 specs/generated/*.spec.md
bash scripts/spec-gate.sh --staged        # 四 gate + 三结构守卫（秒级、无 cargo）
bash scripts/spec-gate.sh --full          # 加上 audit
```

> `spec-gate.sh` 只做**静态网**（秒级、不跑 cargo）。全量验证走
> `agent-spec lifecycle` 与 `cargo test --workspace`，不在这个脚本里。
>
> **CI 分层。** 两组测试不在每次 push 时跑，理由相同：在默认 runner 上只会是必然红
> 而非信号。
>
> 1. 四个浏览器二进制（`shadow-server::webui_e2e`、`shadow-cli::webui_smoke`、
>    `shadow-cli::webui_real_model_smoke`、`shadow-webui::markdown_e2e`）——要真
>    Chromium，且截图基线依赖宿主字体栈。
> 2. `shadow-cli::pty_e2e`（68 个）——每个都在 util-linux `script` 造的 pty 里启动
>    真 `shadow` 二进制；runner 上那个 pty 给不出终端，子进程打印
>    `interactive mode requires a terminal` 后退出。
>
> 两者都写在 `.config/nextest.toml` 的 `ci` profile 里；`browser` profile 跑那四个
> 浏览器二进制，由每日定时工作流执行。**本地 `cargo test --workspace` 照常全跑。**

---

## 许可

Apache-2.0（单一许可，不做双许可）
