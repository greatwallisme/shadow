# shadow 代码评估报告

- 评估基线：upstream `master`（`85e97d5e`），全部 file:line 已抽样复核
- 评估方法：三路并行代码调研（产物落盘 / TUI 输入与渲染 / daemon 与 provider 可靠性），关键点位人工复核
- 本目录（`docs/community/drafts/`）是内部工作材料，不应随 feature 分支进入上游；可上游化的只有 `.github/` 模版四件

---

## 一、四个问题的定性

以下按「原始感知 → 代码级根因 → 提交形态」给出。多处原始感知与代码事实有出入，issue 草稿已按修正后定性撰写。

### 1. 「所有产物都在根目录下，缺 output 目录」

产物并不在裸根目录，而是统一落在启动目录下的 `.shadow/` 隐藏目录，且已按类型分目录（sessions / debug/logs / audit / memory / file-history），`.gitignore:17-19` 已忽略。关键落点：会话 JSONL `run.rs:438-440`（取 cwd）、tracing 日志 `diag.rs:59-66`（取 shadow.toml 所在目录）、审计 `run.rs:554-556`、记忆 `shadow-memory/src/lib.rs:334-343`、serve.log `serve_detach.rs:49`。

真正的问题有两个：

1. **两套项目根语义不一致**：会话取 cwd（`run.rs:438-440`），debug 日志取 shadow.toml 所在目录（`diag.rs:287-293`）。从子目录启动时会话与日志散落到两棵 `.shadow/` 树，gc 与 resume 的可见性受影响。
2. **agent 产出的脚本/日志没有约定落点**：模型在任务中通过 shell 写出的文件默认落在项目根。

提交形态：项目根语义统一单独提 issue（issue 未单独成稿，可并入后续）；agent 产出落点走 skill 方案（issue-05）：新增 bundled skill 约定 `output/scripts`、`output/logs`，仓库已有 `skills/` 体系，零核心代码改动。

### 2. 「TUI 中文输出异常导致错乱和截断」+「/root 报错」+「resume 等不显示」

三个独立问题：

**2a. 中文截断**——unicode-width 已正确接入热路径（wrap `render/mod.rs:89-112`、光标投影 `mod.rs:230-312`、页脚 `mod.rs:9114`、markdown 表格 `markdown.rs:592-625`），漏网的是按字符数截断的路径：`render/mod.rs:1066-1073` `truncate()`（消费点 `mod.rs:951` 工具摘要、`mod.rs:3143-3150` task 卡头）、`shadow-cli/src/interactive/commands.rs:478` `pivot_preview`、`shadow-cli/src/run.rs:5641-5648`（次要）。修复方向：统一切换到仓库已有的宽度感知实现 `truncate_to_width`（`mod.rs:9619-9632`）。→ issue-01 / pr-01。

**2b. `/root` 报错**——设计如此，不是解析缺陷：`/` 开头一律按命令处理（`submit.rs:667-669`），逐层未命中后报 `UnknownCommand`（`commands.rs:403-407`、文案 `commands.rs:20`）。不存在误当文件路径的分支（`@` 才触发路径，`complete.rs:258+`）。唯一改进：错误文案增强（未注册命令 + 最接近的已注册命令 + 回落指引）。→ issue-03。

**2c. `/resume` 不显示**——纯登记缺失：resume/rename 由 `route_submit` 硬路由（`routes.rs:1513-1576`、`submit.rs:602-607`）但不在 `HOST_SLASH_TABLE`（`interactive.rs:2790-2826`），补全菜单宇宙只认两表并集（`submit.rs:143-157`）；`/help` 同源缺口（`commands.rs:510-513`）；表旁注释已漂移（`interactive.rs:2840-2843`）。排除特性开关因素（Minimal 过滤表不含 resume）。→ issue-02 / pr-02。

### 3. 「后台运行意外截断中止」+「无法在任务中切换模型」

**3a. 定位修正**：`shadow-daemon` 是内网中继（`shadow-daemon/src/lib.rs:1-14`），不是后台任务管理器；「后台运行」指 shadow-core 的 detached 委派。截断与中止全部是设计内上限，缺口在可见性与生命周期：

- 子进程输出 64 KiB 帽（`shadow-protocol/src/event.rs:23`；`shadow-core/src/builtin/mod.rs:517-635`）
- 委派报告 8000/1000 token 帽（`subagent/mod.rs:37,49,58`）
- hook 输出尾帽 4 KiB（`shadow-hooks/src/runner.rs:319`）
- 事件总线 256 槽 Lagged 丢帧（`agent/events.rs:154`；CLI 计数 `turn_feed.rs:954-958`）
- detached 委派随进程退出死亡（`subagent/mod.rs:2872`；`agent/hooks.rs:1509-1518`）；终端挂断丢弃剩余输出（`turn_feed.rs:1285-1303`）

→ 可见性 issue-06；跨退出恢复 feature issue-07。

**3b. 模型切换**——机制不存在：模型装配时固化（`run.rs:105-130` → `assembly/mod.rs:154-160`），Provider trait 只读（`provider.rs:342`），`/reload` 明确拒绝应用 provider 变更（`reload.rs:8-11`）。实现路径照 `/effort` 模板：SubmitRoute 变体 + `Provider::set_model`（模板 `set_effort`，`openai/mod.rs:422-424`）+ fork 记录（`commands.rs:302-304,536`）；换模型导致缓存前缀冷启动（`subagent/mod.rs:2464-2473` 注释明示），切换必须显式确认。→ issue-04。

### 4. 「供应商风暴重试」+「日志清理」

上游已有完整的重试防护：`is_retryable` 单源（`backoff.rs:26-48`）、默认 3 次重试指数退避 ±20% 抖动 + Retry-After 钳 120s（`reliability.rs:132-219`、`backoff.rs:143-191`）、断路器 5 失败周期开路/30s 冷却/半开单探针（`backoff.rs:258-300`）、并行子代理共享 breaker（`backoff.rs:261-269` 注释记录的历史案例已修）。**不存在风暴问题，「加退避/断路器」类提案不应提交。** 真实缺口三项：单轮上游请求无跨层汇总观测（adapter 4 次 × core 流重连 3 次 ≈ 最坏 12 个请求，`agent/turn.rs:370,1352-1403`）→ issue-08；serve.log 无轮转上限（`serve_detach.rs:49,147`）→ issue-09；记忆 topic 文件失去索引引用后永留磁盘（`memory/lib.rs:490-540`）→ issue-10。

### 5. 调研中新发现的第 11 个问题：编辑器方向键

↑/↓ 的光标/历史判定只认硬换行（`router.rs:184-199` `contains('\n')`）：编辑软换行的长段落（中文输入最常见形态）时按 ↑/↓ 不移动光标，而是触发历史切换并**整缓冲区替换**当前输入（`input/editor.rs:193-228` `replace_text`）。且 `caret_up/down` 按字节列保持位置（`editing.rs:178-200`），CJK 内容下视觉列漂移。修复方向：把判定与移动升级为视觉行，复用 shadow-tui 已有的宽度感知折行布局（`wrap_cells_prefix`、`caret_at_offset`）。→ issue-11。

---

## 二、其他潜在问题清单

| # | 问题 | 证据 | 严重度 | 归宿 |
| --- | --- | --- | --- | --- |
| 1 | 项目根语义分裂：会话取 cwd、debug 取 shadow.toml 目录 | `run.rs:438-440` vs `diag.rs:287-293` | 中 | 后续单独 issue |
| 2 | 会话保留 30 天硬编码不可配置 | `shadow-rollout/src/store.rs:70-75` | 低 | 并入 issue-09 |
| 3 | stderr 面 `clip_memory_trail_text` 字符数截断 | `run.rs:5641-5648` | 低 | 并入 pr-01 |
| 4 | `.github/` 无 issue/PR 模版、无根级 CONTRIBUTING | `.github/` 仅 workflows | 低 | 模版四件已备好，整包 PR 上游 |
| 5 | `HOST_SLASH_TABLE` 注释与表格漂移 | `interactive.rs:2840-2843` | 低 | 并入 pr-02 |

---

## 三、提交路线

1. 先发零争议 bug：issue-01、issue-02、issue-11（根因与修复方向都已明确，接受率最高）。
2. issue-03 是 UX 增强（现行为是设计如此），单独提、方案唯一。
3. feature 类：issue-04（/model）、issue-05（output skill）、issue-07（后台恢复）各自需要 REQ 文档 + 活合约场景，PR 前先在 issue 里对齐方案。
4. issue-06 / 08 / 09 / 10 是可观测性与存储卫生，独立小 issue。
5. pr-01 / pr-02 对应 issue-01 / issue-02，是第一批代码 PR。
