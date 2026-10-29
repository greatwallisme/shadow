# skills/

本目录是 shadow skill 的**唯一真源**，共 11 个。

它们原先只活在 `.shadow/skills/`（本仓 `.gitignore` 里，属于会话的运行态配置），
所以一直无法随仓库分发与版本化。这份副本与 `.shadow/skills/` 逐字节相同
（唯一差异是运行时产生的 `__pycache__`，未被复制）。

```
skills/<name>/           本目录：唯一真源，所有修改都在这里进行
.shadow/skills/<name>/   运行态副本（gitignore），由操作者手工同步
```

## 改 skill 的工作流（先读这条）

**所有 skill 的新建与修改都只在本目录 `skills/` 里做。**

`.shadow/skills/` 是 shadow 实际加载的那份，但它是**操作者手工同步**的运行态副本，
不由开发流程维护。因此：

- 新增或修改 skill → 只改 `skills/`，**不要去动 `.shadow/skills/`**。
- 改完由操作者手动同步到 `.shadow/skills/` 才生效；在那之前本地运行的仍是旧版本。
- 两处若出现差异，**以 `skills/` 为准**——它是立项、评审、提交所依据的那一份。

> 只想知道怎么用？看下一节「怎么启用这些 skill」。Windows 用户请直接从
> 那里跳到「Windows 怎么办」——**不要用软链接**，那一条在 Windows 上是静默失效。

## 怎么启用这些 skill

上面那节讲的是**开发**（在哪改）；这节讲的是**使用**（改完的东西怎么被 shadow 加载）。

**本目录不会被 shadow 加载。** 要用其中某个 skill，必须把它放到下面两个位置之一：

| 作用范围 | 目标路径 | 前置条件 |
|---|---|---|
| 当前用户（所有项目共用） | `<user_dir>/.shadow/skills/<name>/` | 无 |
| 当前项目 | `<project_dir>/.shadow/skills/<name>/` | **项目必须受信任** |

`<user_dir>` 取 `$HOME`（Unix）或 `%USERPROFILE%`（Windows）；
`<project_dir>` 是会话的工作目录。两个位置各自拼 `.shadow/skills`，这是
`crates/shadow-skills/src/discovery.rs` 里 `project_skill_dirs` /
`global_skills_dir_from` 的实际行为。

复制的是**整个 skill 目录**，不是只有 `SKILL.md`——`references/`、`scripts/`、
`evals/` 都是正文按需引用的附件，缺了它们正文里指名要读的文件就不存在。

```bash
# 用户级：一次装好，所有项目可见
mkdir -p "$HOME/.shadow/skills"
cp -r skills/rust-mlua "$HOME/.shadow/skills/"

# 项目级：只在这个仓库生效
mkdir -p .shadow/skills
cp -r skills/shadow-plugin .shadow/skills/
```

### 项目级那条有一个会静默失效的前置条件

`discover()` 里项目层整段包在 `if self.trusted` 里：**项目未受信任时，项目级 skill
一个都不收集**。这个失败不会报错，也不会让你少看到什么明显的东西——skill 就是不在
清单里。

好在它不是完全无声：`untrusted_skip_diagnostic()` 会点名被跳过的数量与名字，并给出
逃生口：

```
N project skill(s) skipped (untrusted project; set SHADOW_TRUST_PROJECT=1): a, b, c
```

看到这一行就去受信项目，或改用用户级路径。不确定当前是否受信时，`SHADOW_TRUST_PROJECT=1`
是那个逃生口。

### Windows 怎么办

**不要用软链接。** 这不是偏好问题，两层原因任意一层都足以让它失效：

1. **建链接要特权。** `mklink /D` 默认需要管理员权限，或先在系统设置里开启开发者模式。
2. **git 在 Windows 上不保留软链接。** `core.symlinks` 为 false 时，软链接被检出成
   **一个内容为路径文本的普通文件**，而 `git clone` / `git init` 在 Windows 上会探测
   环境并把该值设为 false（Git for Windows 安装器与 GitHub Desktop 也都默认关）。
   于是 `.shadow/skills` 变成文件而非目录，`read_dir` 找不到它，结果是**零个 skill 且
   没有任何诊断**——最糟的一种失败。

所以 Windows 上一律用**复制**（`cp -r` / `xcopy` / 资源管理器），或者：

```bat
:: 目录联接：不需要管理员权限，只指向本地目录，正好符合这个场景。
:: 但它是本机手工动作、不能入库，且只在 Windows 适用——当本机提速技巧用，别当机制。
mklink /J "%USERPROFILE%\.shadow\skills\shadow-plugin" "%~dp0skills\shadow-plugin"
```

目录联接（junction）是这里唯一可行的“链接”形态：它只连目录、不需要提升权限。
但它**不能随仓库分发**（每台机器都要手工做一次），所以它解决的是本机重复，
不是分发问题。


## shadow 怎么读这里的文件

发现逻辑只认一种形状：`<dir>/<name>/SKILL.md`。

- 扫描的是**两个** `.shadow/skills/`：`<project_dir>/.shadow/skills`（从 cwd 向上
  拼到 git 根，受信任才收集）与 `<user_dir>/.shadow/skills`（`crates/shadow-skills/src/discovery.rs`
  的 `project_skill_dirs` / `global_skills_dir_from`）。
- **本目录 `skills/` 不在扫描面内**，它是可提交的副本，不是加载源——启用办法见上一节。
- 因此这个 `README.md` 放在这里**不会**被当成第 11 个 skill：`collect_dir` 只收
  带 `SKILL.md` 的子目录，单个文件直接跳过。
- 目录名不必等于 `name`，但约定上保持一致，免得排错时对不上号。
- 同名冲突：项目层先于用户层收集，**先到者胜**，后者整份被丢弃（含它的门控）。
  复制前先确认目标位置没有同名目录。

`SKILL.md` 的 YAML frontmatter 由 `shadow-skills` 解析（`skill.rs` 的
`parse_skill`）：`name` 与 `description` **必填**，缺失是硬错误而非静默跳过。
其余字段都是可选的：`when_to_use`（同时接受 `when-to-use` 拼写）、`version`、
`license`、`compatibility`、`metadata`、`allowed_tools`、`paths`、
`user_invocable`（默认 true）、`disable_model_invocation`（默认 false）。

本目录 11 个 skill 的实际用字段只有 6 个：`name` `description`
`when_to_use` `version` `user_invocable` `disable_model_invocation`。
其中只有 `cc-plugin-port` / `code-review` / `init` / `shadow-plugin` /
`skill-creator` 五份写了 `when_to_use` 与 `version`。

## 这 11 个 skill 是什么

按「作用于 shadow 自身」与「作用于 Rust 代码」分成两类。

### 一、作用于 shadow 自身（5 个）

| skill | 干什么 | 规模 |
|---|---|---|
| `shadow-plugin` | 写/修 shadow 的 Lua 插件——注册 tool、hook、slash command，读注入的 context 文档，选 hook 事件与返回值，用 `shadow.*` stdlib | 430 行 + 3 篇 references + 1 个冒烟脚本 |
| `cc-plugin-port` | 把 Claude Code 插件移植到 shadow——逐组件映射，并先讲清哪些 CC 特性在 shadow 没有对应面 | 458 行 + 2 篇 references + 清点脚本 |
| `skill-creator` | 新建/修改 shadow skill，并用 eval 集实测它的 description 是否能被正确触发 | 408 行 + 3 个 agent + 9 个脚本 + eval viewer |
| `code-review` | 多 agent 代码评审：定范围→找候选→验证→出带类型的 findings 报告，可选 `--fix` | 313 行（单文件） |
| `init` | 建/审/优化 `AGENTS.md`：六维质量评分 → 报告 → 定向 diff 落盘。默认根目录，可指定子模块路径、`--modules` 发现、`--all`、`--check` 只评分；子模块按项目自身清单发现，不绑语言或目录名约定 | 339 行 + 3 篇 references + 触发 eval 集 |

`init` 的正文有一半在讲 shadow 与 Claude Code 的**指令文件语义差异**，因为照搬
CC 的 `/init` 会错五处：同目录 `AGENTS.md` **静默顶掉** `CLAUDE.md`（不是合并）、
子模块文件只走 lazy 通道（逐字注入、frontmatter 与 `@import` 全部失效、模型写过
的目录当会话不再注入）、无信任则零读取、没有 `CLAUDE.local.md` 这个个人层（个人层
是 `~/.shadow/AGENTS.md`）、`/reload` **不**重读主链（须新会话）。

### 二、作用于 Rust 代码（6 个）

前五个是 Rust 工程纪律与特定技术栈，最后一个 `commit` 是通用的 git 打包动作
（不是 Rust 专属，但同样不属于 shadow 自身的能力面）。

| skill | 干什么 | 规模 |
|---|---|---|
| `rust-guidelines` | 写任何 `.rs` 之前必须先读的微软风格规范，零警告零错误 | 324 行 + 12 篇编号准则（`00_`–`11_`） |
| `rust-design-patterns` | GoF 模式与 Rust 惯用法、反模式；trait object vs 泛型 vs 枚举的取舍 | 244 行 + 5 篇 references |
| `rust-concurrency` | 线程/原子/async/无锁数据结构/内存序/执行器/work-stealing 等 | 401 行 + 17 个专题目录共 41 篇 |
| `rust-hex-arch` | 六边形架构（ports & adapters）的分层落地与迁移 | 237 行 + 15 篇步骤文档 |
| `rust-mlua` | mlua 嵌入 Lua 的全部 API 面（含 `vendored` 特性、UserData、async） | 162 行 + 3 篇 references |
| `commit` | 收集 git status/diff/branch/近期提交，产出一次提交 | 16 行（很短，是刻意的） |

`commit` 之所以只有 16 行：它的正文是一段带 `` !`cmd` `` 预取的模板，由宿主在
展开时把真实 `git` 输出填进去，剩下的指令只有"据此创建一次提交"。约束都在
操作者的判断里，不在文本里。

## 目录布局

大部分 skill 是「SKILL.md + 若干按需加载的附件」，附件不进上下文，只有
`SKILL.md` 会被渲染进 skill 清单；正文里指名要读哪篇时才读。这个模式在
`rust-concurrency`（41 篇）、`rust-hex-arch`（15 篇）、`rust-guidelines`
（12 篇编号准则）里最典型——它们是**手册**，不是提示词。

```
skills/
├── README.md                   ← 本文件（不是 skill）
├── code-review/SKILL.md                      单文件
├── commit/{SKILL.md, evals/}                 + 触发 eval 集
├── cc-plugin-port/{SKILL.md, references/, scripts/}
├── init/{SKILL.md, references/, evals/}
├── rust-mlua/{SKILL.md, references/}
├── rust-design-patterns/{SKILL.md, references/}
├── rust-guidelines/{SKILL.md, 00..11 准则, references/}
├── rust-hex-arch/{SKILL.md, 15 篇步骤}
├── rust-concurrency/{SKILL.md, 17 个专题目录}
├── shadow-plugin/{SKILL.md, references/, scripts/, evals/}
└── skill-creator/{SKILL.md, agents/, scripts/, assets/, eval-viewer/, evals/}
```

`evals/trigger-evals.json` 是触发测试集：一组 `{query, should_trigger}`，
用来量 description 的准召——`skill-creator` 讲的就是怎么用它。目前
`commit` / `init` / `shadow-plugin` / `skill-creator` 四份带这个文件。

## 怎么验证一个 skill

结构检查不需要凭据：`name`/`description` 是否齐全、`SKILL.md` 是否能被解析。
触发是否准确则要用 `evals/trigger-evals.json` 跑一遍，而不是"读一遍觉得没问题"。

```bash
# 结构：用 skill-creator 自带脚本（加 --probe 再要 shadow 自己的判定）
python3 skills/skill-creator/scripts/quick_validate.py skills/<name>

# 触发：跑 eval 集，量 description 的真实准召
python3 skills/skill-creator/scripts/run_eval.py \
  --eval-set skills/<name>/evals/trigger-evals.json \
  --skill-path skills/<name>
```

`shadow-plugin` 另有一个冒烟脚本，可以离线驱动一个插件而不起真会话——它要一个
装着 `init.lua` 的模块目录作为参数，名字即成模块名：

```bash
python3 skills/shadow-plugin/scripts/smoke_plugin.py <plugin-dir> --scenario hooks
```

## 已知问题

1. **`skills/` 与 `.shadow/skills/` 之间没有自动同步。** 这是**既定分工，不是缺陷**：
   `skills/` 是唯一真源，开发只在这里进行；`.shadow/skills/` 由操作者手工同步后
   才会被 shadow 加载。代价是「改完 `skills/` 但忘了同步」时，本地跑的仍是旧版本，
   且没有任何提示。审阅时以 `skills/` 为准即可判断哪一份是对的。
   **软链接不在选项内**——理由见「Windows 怎么办」，它在 Windows 上是静默失效。
2. ~~`__pycache__` 随复制带进来~~ —— **已关闭（2026-10-29）**。仓库根的
   `.gitignore` 增加了 `__pycache__/` 与 `*.pyc`，两处编译缓存不再进版本库。
   磁盘上仍可能存在（`python3 <script>` 一跑就重建），这是正常现象。
3. 部分 skill 的版本类事实会随上游漂移（例如 `rust-mlua` 的正文写着
   mlua 0.11.6 / Rust 1.85+）。这类数字没有守卫，读到时应对着仓库 `Cargo.toml`
   或上游 release 复核——`skills/` 里没有"自动更新"这回事。
4. **两个加载位置可能同名。** 项目层先于用户层收集，先到者胜、后者整份被丢弃
   （包括它的 `disable_model_invocation` 等门控）。所以同一 skill 别在两个位置
   各放一份不同版本，冲突时不会有任何提示。
