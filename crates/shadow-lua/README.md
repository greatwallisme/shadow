# shadow-lua — Lua 脚本工具使用指南

Shadow 的 Lua 脚本面：在项目或全局目录放 `*.lua` 脚本，脚本调用 `shadow.register_tool`
注册自定义工具，agent 启动时装载进工具表，模型即可像内建工具一样调用。
运行时是 Lua 5.4（mlua，vendored 特性内嵌源码，三平台同源、零系统依赖）。

## 1. 快速开始

### 目录与信任级别

| 目录 | 级别 | 说明 |
| --- | --- | --- |
| `~/.shadow/lua/*.lua` | Global | 操作员自己的脚本，全项目可用，不需要项目信任 |
| `<项目>/.shadow/lua/*.lua` | Project | 随项目走的脚本，**只在项目受信时装载** |

项目信任开关：启动前 `export SHADOW_TRUST_PROJECT=1`。不受信时项目脚本整体跳过，
启动时会在 stderr 提示 `project lua tool scripts skipped`。

### 两个开关都要打开（少开一个，脚本静默不装载）

lua 脚本通道由两道独立的开关共同控制，项目 `shadow.toml` 里两个都写成 `true`：

```toml
[lua]
enabled = true          # 配置开关：要不要启用 lua 脚本通道

[flags]
experimental_lua = true # 实验特性开关：这是实验能力，单独再锁一道
```

**只要有一个没开，整个 lua 通道就是关闭的，且启动时没有任何提示**——
`.shadow/lua/` 目录存在也不会有警告，脚本就是不装载。脚本「莫名没出现」先查这里。
注意 `[flags]` 与 `[lua]` 都不是安全键，可以放项目层；凭证类配置仍须放
`.shadow.local/shadow.toml` 或全局层。

### 装载规则（REQ-SHADOW-037-LAYOUT：一模块一目录一 VM）

- 只扫描 lua 根（项目 `.shadow/lua/` 或全局 `~/.shadow/lua/`）的**直接子目录**：
  一个子目录即一个模块，入口固定为 `<子目录>/init.lua`，按目录名排序逐个装载。
- **每个模块一个独立 VM**：模块间注册互不冲突，且模块目录是各自的文件与
  require 主根——兄弟模块目录不在任何根序列内，跨模块依赖结构性不可能。
  **删除子目录即完整移除该模块**（增删改以目录为单位，无需排查脚本间依赖）；
  不含 `init.lua` 的子目录出具名跳过诊断，顶层散置的 `*.lua` 不再装载、
  逐个出迁移警告。
- 模块内部用 `require("lib.util")` 拆分代码：点分名映射到**本模块目录**的子目录
  （`lib/util.lua`，或 `lib/util/init.lua`），模块与入口在**同一 VM** 执行、
  同受沙箱钳制，结果按 VM 缓存；失败装载不驻留缓存（可重试）。
  入口 `init.lua` 本身结构性不可被 require。
- 模块在装载期执行一遍顶层代码——注册调用必须发生在装载期。
- 某个模块报错（语法错/运行错/没注册任何工具）只跳过该模块，stderr 出具名诊断，
  其余模块照常装载。
- 重名仲裁由注册表决定：内建工具名永远拒收；Global 装载在先、Project 在后，
  Project 模块可覆盖同名 Global 工具，覆盖行为会出诊断（双方 init.lua 路径具名）。

## 2. 注册工具

```lua
shadow.register_tool(名字, 描述, 参数schema, function(args) ... end)
```

- `名字`：`[A-Za-z0-9_-]{1,64}`，形状不合格直接拒收并出诊断。
- `描述`：给模型看的一句话说明。
- `schema`：JSON Schema 形态的 Lua table，至少 `type = "object"`；
  `properties`/`required` 写法照搬 JSON Schema。
- 处理函数收一个 `args` table（模型给的参数已按 schema 转好）。

完整最小示例（放在 `<项目>/.shadow/lua/notes.lua`）：

```lua
shadow.register_tool(
  "notes_append",
  "Append a line to notes.txt and return the file status as JSON",
  {
    type = "object",
    properties = {
      line = { type = "string", description = "the exact line to append" }
    },
    required = { "line" }
  },
  function(args)
    local current = ""
    local ok, existing = pcall(shadow.fs.read_file, "notes.txt")
    if ok and type(existing) == "string" then current = existing end
    shadow.fs.write_file("notes.txt", current .. args.line .. "\n")
    shadow.terminal.write("appended: " .. args.line)
    return shadow.json.encode({ ok = true })
  end
)
```

返回值形态：字符串原样给模型；table / number / boolean 自动 JSON 序列化
（模型收到的是文本，不是 Lua 对象）。

`shadow.register_command` 注册斜杠命令（REQ-SHADOW-043：命令通道消费，批 6 起 live）。
`shadow.register_hook(event, fn[, name[, options]])` 注册生命周期钩子：`event` 是 hooks 事件词表的
snake_case 名（如 `post_tool_use`）。第三个参数可选，给这条 hook 在模块内命名
（`shadow.register_hook("post_tool_use", lint, "lint")`）——操作者界面上的归属显示为
`<模块名>#<name>`；不给就只显示模块名。一个模块在同一事件上挂多条 hook 时，
命名是唯一能把它们区分开的手段。处理函数收一参
`{ context = <context JSON 字符串> }`（与命令 hook 的 stdin 文档同形，字段见
`crates/shadow-hooks` 的 context document）；返回 nil 或字符串 = 放行（exit 0），
返回 table = 序列化为 stdout，且 `decision = "block"|"blocked"` 时按 exit 2
（block 公告）投递——`post_tool_use` 的 block+reason 由 runner 解析为
`HookDecision::Feedback`，反馈文本附加进模型可见的工具结果（contract 229）。

**第四个参数 `options` 声明钩子自身的失败语义**（2026-11-02）：

```lua
shadow.register_hook("pre_tool_use", gate, "gate",
  { failure = "block", on_timeout = "block" })
```

| 键 | 取值 | 缺省 | 含义 |
| --- | --- | --- | --- |
| `failure` | `"continue"` / `"block"` | `continue` | 钩子**运行失败**时操作继续还是被拒 |
| `on_timeout` | `"pass"` / `"block"` | `pass` | 钩子**超时**时操作继续还是被拒 |

缺省值 `continue` / `pass` 是咨询型钩子的正确语义（规划插件坏了不该卡死回合）。
**守卫型钩子必须显式声明 `block`**：失败若被读成"没有意见"，它与通过完全不可区分，
那道门就在最需要它的时候消失。未知键或非法值在注册期直接报错而不是静默忽略——
`{ fail = "block" }` 这种拼写错误一旦被放过，源码读起来是 fail-closed，实际仍是
失败即放行。声明在没有否决杠杆的事件上（注入面等）不生效，宿主启动时响亮警告。

返回值诊断面（2026-11-02）：字符串返回不是合法 UTF-8、表无法序列化、`decision`
字段不是字符串，三者各自具名报错，不再统一报成"返回类型不对"——把编码错误误诊成
类型错误，排障方向会整个错位。

**`user_prompt_submit` 是注入面（REQ-SHADOW-043-LUA 2026-10-24 修订）**：与该事件上
的 `prompt` 形配置 hook 一样，`lua` hook 的 stdout 会经受信清洗后以 system-reminder
包裹、追加在提交原文之后进入回合上下文（原文不被替换），落 `HookContextInjected`
事件。三条作者规约：

- **注入面返回字符串**。返回 table 会被序列化成 JSON 当正文注入（`continue` 表也是
  如此）；想表达 block 请回 `{ decision = "block", reason = … }`——该形状投影
  exit 2，而注入面没有 block 杠杆，run 归类为失败、**不注入**。所以"想拦"与
  "想注入"在这个事件上是互斥的两种返回。
- **每回合一条注入消息，正文是拼接**。同一事件上的多个注入者按注册顺序各自贡献一段
  （每段带自己的标签），stdout 为空的与以失败结束的都不贡献正文、也不阻挡其余者；
  只落一条 `HookContextInjected` 事件、只追加一条 user 消息。分段边界由宿主统一加，
  注入体里不要自己伪造别人的段落标题。
- 注入正文每回合都可能变化，但它位于回合尾部（append 面），不影响稳定前缀；把时间戳
  之类每次必变的字节写进注入体仍会推高后续回合的 miss，建议注入前做归一或按状态
  指纹去重。

### 示例插件：code-quality

[`examples/code-quality/`](examples/code-quality/) 是 CC `code-quality.sh`
质量门 hook 的 shadow lua 移植（2026-10-16）：装载期注册 `post_tool_use` 钩子，
对 `write`/`edit` 触碰的源码文件做 CC 同形的占位/调试残留扫描（十语言规则族、
四计数、前 10 条明细），命中即 block+reason 回灌模型修复。性能形：整文件一次
读入、全文预筛规则组、逐行单趟 plain find——CC 版逐行 fork/exec grep 的
大文件 60s 超时假阴性（14k 行耗尽 60s 帽）在此为毫秒级全量扫描。安装即复制：

```bash
cp -r crates/shadow-lua/examples/code-quality ~/.shadow/lua/
```

Global 级对全项目生效，但**lua 通道的总开关对 Global 层同样硬性前置**：
global 层 `shadow.toml` 里也要打开 `[lua] enabled = true` 和
`[flags] experimental_lua = true`，少一个脚本就静默不装载（与上文规则相同）。
Global 级免的只有项目信任门——不需要 `SHADOW_TRUST_PROJECT=1`。

放项目级（`<项目>/.shadow/lua/code-quality/`）则复制后还要做两件事，少一件脚本不装载：

1. 项目 `shadow.toml` 打开两个键：`[lua] enabled = true` 和 `[flags] experimental_lua = true`；
2. 启动前 `export SHADOW_TRUST_PROJECT=1`（项目脚本默认不信任）。

规则行为由 `crates/shadow-lua/src/tests.rs` 的 `test_code_quality_*` 钉住
（与 CC 原脚本八夹具对照同判）。

### 示例插件：planning

[`examples/planning/`](examples/planning/) 是 CC/Codex 等宿主共用的
`planning-with-files` 插件的 shadow lua 移植（2026-10-24）：持久化 markdown 计划
（`task_plan.md` / `findings.md` / `progress.md`）作为"磁盘上的工作记忆"。

注册面与对应 CC 机制：

| 面 | 对应 CC | 行为 |
| --- | --- | --- |
| `user_prompt_submit` hook（`inject-plan`） | UserPromptSubmit 注入 | 回合起始注入计划视图 |
| `post_tool_use` hook（`sync-reminder`） | PostToolUse 提醒 | 计划文件写后同步提醒 + 并行写守卫 |
| `stop` hook（`completion-gate`） | Stop 完成门 | **仅 `.mode` 含 `gate` 时**阻断 |
| `/plan` 命令 | `/plan` | 操作员显式拉取，不受视图抑制 |
| `plan_update` 工具 | 模型编辑 task_plan.md | 语义化改阶段状态 / Next Step，原地逐行替换 |
| `/session-catchup` 命令 | `session-catchup.py` | 跨会话补课：no-history / metadata / replay |

括号里是各 hook 的 `register_hook` 名字：它们让 `/status` 与时间线上的归属显示为
`planning#inject-plan` 这种形态。同一事件上装多个插件时（例如全局装了
`code-quality`，两者都在 `post_tool_use` 上挂钩），名字是唯一能把它们区分开的东西。

**格式与 CC 逐字节兼容**：`### Phase` 标题、`**Status:** complete` 字面量、
`- [ ]` 勾选框沿用 CC 拼写。`.planning/` 已 gitignore，CC 与 shadow 共读同一份计划。

**视图抑制是强制的**（CC 为可选）：注入体位于回合内提交之后，每次都变会从该点
切断 provider 前缀缓存。插件按"会话 + 计划路径 + 视图正文"的指纹记状态，未变则
不注入。实测连续两回合计划未变时第二回合零注入，`hit` 保持 93-97%。

**会话补课**三模式（对应 CC 的 `--no-history` / `--metadata` / `--replay`）：
默认 `no-history` 完全不读会话库；`metadata` 只给聚合计数；`replay` 输出有界正文，
**每条消息单独 nonce 定界**并声明为不可信数据。原始 session id 经域分离 SHA-256
压成不透明标签（`session-<12hex>`），从不原样输出；归属无法确认的转录被隔离并
点名。跳过当前会话、至少 2 个会话、只显示最近 100 条、锚点前的消息不回放——
这些都与 CC 一致。

安装：

```bash
cp -r crates/shadow-lua/examples/planning ~/.shadow/lua/     # 全局
cp -r crates/shadow-lua/examples/planning <项目>/.shadow/lua/  # 项目级（需 SHADOW_TRUST_PROJECT=1）
```

行为由 `crates/shadow-lua/src/tests.rs` 的 `test_planning_*` 23 条与
`test_catchup_*` 8 条钉住，另经 tmux + 真实模型冒烟（注入、mtime 排序、
会话级抑制、`/plan`、`plan_update`、gated stop 门、catchup 三模式）。

### 示例插件：dangerous-caution

[`examples/dangerous-caution/`](examples/dangerous-caution/) 是危险命令门的
lua 实现（2026-10-26 建、2026-10-29 入库）：装载期注册 `pre_tool_use` 钩子，
对 `bash` 命令按类别匹危险形状（git 丢弃工作区 / 删除 / 系统级破坏 / 工具选项
误用，共 15 条规则），命中即 block，reason 说明「命中什么 / 后果 / 更安全的做法」
并给出确认口令。

这个插件本身是教训的产品化：一次 `git checkout <path>` 把 300 多行未暂存改动
静默回退（那条命令还原的是**暂存区**而不是 HEAD）。门的目的不是禁止，而是让
模型在执行前停一下判断「这条真的该跑吗、它到底做什么」。

**判定按命令段作用，不按整行**。每条规则先声明自己只认领命令词是哪个程序的那
一段（`core.on_command`），并穿透 `xargs` / `sudo` / `timeout` 这类包装器。这不是
洁癖：早期实现扫描整行所有 token，于是 `rg -n pat f | sort -rn | head` 里 `sort`
的 `-rn` 被当成 rg 的 `-r` 而误杀，`echo rm -rf x` 也会被 rm 规则拦下。误报比
漏报更糟——它会让模型绕过这道门。这一轮修复（2026-10-29）同时钉住了两个方向：
误报清单与被拦清单都必须成立。

**确认口令是完整短语**：reason 里提示模型在命令后附加
`# DANGEROUS-CAUTION-ACK` 重试即放行，单写一个词不生效。这是"先自检再执行"
的杠杆，而不是一道无法越过的墙。

**写坏的正则会静默变死规则**，所以装载期有一次 `compile_gate` 编译全部 pattern，
失败的经 `shadow.terminal.write` 大声报出来（沙箱的 `shadow.regex` 是 Rust regex，
不支持 look-around）。

安装：

```bash
cp -r crates/shadow-lua/examples/dangerous-caution ~/.shadow/lua/     # 全局
cp -r crates/shadow-lua/examples/dangerous-caution <项目>/.shadow/lua/  # 项目级（需 SHADOW_TRUST_PROJECT=1）
```

行为由 `crates/shadow-lua/src/tests.rs` 的 `test_dangerous_caution_*` 5 条钉住
（经生产 loader 与 hook 适配器，含 21 条真阳性、11 条误报清单、口令、长度帽、
面外放行）。插件自带的 `tests/run_selftest.py` 是另一条独立验证路径：它用一个
只跑断言的替代入口驱动同一份 `tests/cases.lua`，需要已构建的 shadow 二进制，
因此**不在** `cargo test` 内，属操作者手工冒烟：

```bash
python3 crates/shadow-lua/examples/dangerous-caution/tests/run_selftest.py \
  --binary target/debug/shadow
```

注意它会把 `init.lua` 换成只含断言的入口，所以**不覆盖真实装配文件**；
装配面由上面那 5 条 Rust 测试把守。

## 3. 标准库（`shadow.*` 全 14 模块）

前 12 个所有级别可用；`process` 与 `http` 是特权模块，**仅 Global 级（`~/.shadow/lua/`）**。

| 模块 | 函数 | 说明 |
| --- | --- | --- |
| `shadow.fs` | `read_file(path)` / `write_file(path, content)` / `list_dir(path)` / `stat(path)` | 文件读写、列目录与元数据（`stat` 返回 `kind`/`size`/`mtime`（epoch 秒，含小数）/`mtime_ns`）；**访问根 = 模块目录 + 当前项目根**（`[lua] fs_roots` 可再追加，见 §4），读面依序试根取首个存在者，写已有文件就地写、新文件落模块目录；`..`/绝对路径/盘符前缀被具名拒绝，symlink 逐根走查防逃逸；目标不存在时 `read_file` 报错而非返回 nil |
| `shadow.path` | `join(a, b)` / `basename(p)` / `dirname(p)` | 跨平台路径拼接与拆分 |
| `shadow.json` | `encode(value)` / `decode(text)` | JSON 序列化与解析 |
| `shadow.regex` | `is_match(pattern, text)` / `find(pattern, text)` | 正则匹配与查找 |
| `shadow.glob` | `expand(pattern)` | 在每个访问根下展开 glob 模式，结果为根相对路径（跨根同名合并） |
| `shadow.time` | `now()` / `epoch()` | 当前时间 / Unix 秒 |
| `shadow.env` | `get(name)` | 环境变量读取，默认拒绝、凭据名单永拒、白名单放行 |
| `shadow.terminal` | `write(text)` | 输出通道：交互会话走进程 stdout；协议/TUI 会话被收进运行报告 |
| `shadow.hashing` | `fnv1a(text)` / `sha256(text)` | FNV-1a（16 位十六进制）与 SHA-256（64 位十六进制） |
| `shadow.strings` | `upper` / `lower` / `trim` / `split` / `join` | 字符串工具 |
| `shadow.compression` | `gzip_compress(data)` / `gzip_decompress(data)` | gzip 压缩与解压 |
| `shadow.os` | `platform()` | 平台名 |
| `shadow.process`（Global） | `run(cmd)` / `run_with_timeout(cmd, seconds)` | 子进程执行，受沙箱超时钳位 |
| `shadow.http`（Global） | `get(url [, headers])` / `post(url [, body] [, headers])` / `request(method, url [, body] [, headers])` | HTTP 客户端，headers 是 string→string 的 table |

`shadow.http` 细节：非 2xx 状态即报错（错误带状态码，不返回响应体）；错误消息以
`<url>: ` 前缀开头且只出现一次；`Host`/`Content-Length`/`Connection` 由宿主管理，
脚本重复设置会被具名拒绝；连接与读取全程受沙箱超时钳位，黑洞地址不会挂死脚本。

## 4. 沙箱边界（写脚本前必读）

- **没有的东西**：Lua 的 `os`、`io`、`package`、`debug` 从装载根就不存在；
  `print` 被移除（用 `shadow.terminal.write`）。一切系统能力走 `shadow.*` 白名单。
- **唯一的代码装载面是受控 `require`**：点分名映射到**模块目录**的子目录
  （`a.b` → `a/b.lua` 或 `a/b/init.lua`；单段名只取目录形态，入口 `init.lua`
  require 不到），per-VM 缓存（失败装载不驻留，可重试），同 VM 执行
  （deadline/内存/协程守卫自动继承）；模块路径经 symlink 越出模块目录同样被拒
  （与 `shadow.fs` 同一边界）。`load`/`dofile`/`loadstring` 仍被移除。
- **可用的 Lua 自身库**：`table`、`string`、`math`、`coroutine`、`utf8`（`_G`/base 随之在位，
  `pcall`/`tostring`/`select` 等常规函数可用）。
- **协程可用且被沙箱接管**：`coroutine.create`/`coroutine.wrap` 创建的线程自动带 deadline
  hook，超时照样击杀；错误对象跨 `wrap` 边界保持原值（`pcall` 拿回的是原 table，不是字符串）。
- **文件访问根**：`shadow.fs`/`shadow.glob` 的根 = **模块目录 + 当前项目根**，
  `[lua] fs_roots` 可再追加（绝对路径或相对项目根；安全键，项目层不可设；
  `..` 成分与不存在的路径启动即具名拒绝）。
  读面依序试根取首个存在者；写已有文件就地写，新文件落模块目录；
  symlink 逐根走查防逃逸（界外目标一律「不存在」报错，无存在性探测面；
  所有根不可读时出具名错误而非空结果）。
- **资源上限（缺省值，可用 `[lua]` 配置覆盖）**：
  - 指令 deadline：缺省 30 秒（`lua.timeout_secs`，1..=600）。任何脚本（含协程、
    含 `shadow.http`/`shadow.process` 的原生阻塞调用）超过 deadline 被强制终止；
  - 内存上限：缺省 128 MB（`lua.memory_mb`，16..=1024，足以容纳 `shadow.fs`
    单次 64 MiB 读帽）；
  - `shadow.terminal.write` 与错误消息各自截断到 2048 字节（带 `(truncated)` 标记）。
  - 配置缺失取缺省值；越界或类型错启动即报错（不会静默取缺省）。

## 5. 工具调用与运行报告

模型每次调用脚本工具：

- 调用在阻塞线程池执行，不占用 async worker；同一脚本的多个工具串行（共享一个 VM）。
- 脚本输出是外部内容，进入模型上下文前过注入防御清洗（数据边界包裹）。
- 每次调用产生一条 `lua_run_report` 事件落会话 JSONL，**成功失败都有**：

| 字段 | 含义 |
| --- | --- |
| `ok` | true/false |
| `wall_ms` / `cpu_ms` | 墙钟与该线程 CPU 耗时（毫秒；亚毫秒截 0；CPU 在无平台时钟时为 null） |
| `memory_bytes` | 运行结束时的 VM 内存用量 |
| `error_kind` | `limit`（超时/内存击杀）或 `script`（脚本自身报错） |
| `error` | 分类后的错误消息（帽内） |
| `terminal_output` | 本次调用 `shadow.terminal.write` 的文本（帽内，per-run 排水不串线） |

超时击杀时模型收到的错误是 `sandbox limit exceeded: script timed out`，回合继续、VM 可复用；
TUI 只显示分类（如 `plugin run spin_forever: limit failure (wall 200ms · cpu 198ms)`），
错误原文与脚本输出不渲染上时间线；审计导出只载代价形状（ok/wall/cpu/mem），不载错误体。
成本形状里 `wall` 标签与 `cpu` 标签都在——缺了标签，`(1ms cpu 1ms)` 这种一行两个裸 `ms`
的句子没有主语。

## 6. 排错

| 现象 | 原因与处置 |
| --- | --- |
| 工具没出现在模型工具表 | 依次查：`[lua] enabled` 与 `[flags] experimental_lua` 是否都为 `true`（少一个即静默关闭）、项目脚本是否缺 `SHADOW_TRUST_PROJECT=1`、文件扩展名是否 `.lua`、`register_tool` 是否在装载期被调到 |
| 启动 stderr 有 `lua tool script: …` | 该脚本装载失败被跳过（语法错/运行错/未注册工具），按消息修脚本，其余脚本不受影响 |
| `attempt to index a nil value`（`os.`/`io.` 开头） | 装载根白名单：改用 `shadow.time`/`shadow.fs` 等替代面 |
| `http headers must be a table…` | headers 传了非 table（缺省不传是合法的，等于无自定义头） |
| `http header \`X\` is set by shadow itself…` | 该键由宿主管理（Host/Content-Length/Connection），不能覆盖 |
| 脚本莫名被杀 | deadline 到点（缺省 30 秒，`lua.timeout_secs` 可调）；协程内死循环、黑洞 HTTP 都会被杀，错误带 `script timed out` |
| `module 'x' not found` | require 只搜脚本目录的子目录：确认 `<脚本目录>/x/y.lua` 或 `<脚本目录>/x/init.lua` 存在；顶层 `*.lua` 是启动入口，require 不到 |
| `require: invalid module name` | 点分段只允许 `[A-Za-z0-9_-]`；`..`、绝对路径、路径分隔符都拒绝 |

## 7. 代码位置（改动时看这里）

| 面 | 位置 |
| --- | --- |
| VM 构建/装载根白名单/deadline hook/运行报告 | `crates/shadow-lua/src/sandbox.rs` |
| 受控 `require` 模块面 | `crates/shadow-lua/src/modules.rs` |
| 工具桥接与注册仲裁 | `crates/shadow-lua/src/tool.rs`、`crates/shadow-lua/src/register.rs` |
| 14 模块实现 | `crates/shadow-lua/stdlib/`（`fs.rs`/`process.rs`/`util.rs`/`text.rs`/`http.rs`；注意 stdlib 在 crate 根、不在 `src/` 内，这是 016 允许变更边界特意如此） |
| 限额与 fs 根配置读取 | `crates/shadow-config/src/lib.rs` 的 `lua_sandbox_settings_from_config`（安全键清单在 `crates/shadow-execpolicy/src/security.rs`） |
| CLI 装配（目录扫描/信任门/限额与根接线/装载警告） | `crates/shadow-cli/src/run.rs` 的 `wire_lua_into_registry*` |
| 合约 | `specs/generated/shadow-lua.spec.md`（REQ-SHADOW-037-LIMITS / -MODULES / -FSROOTS 三 Rules） |
