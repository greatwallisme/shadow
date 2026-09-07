# Findings（研究/发现记录）

## M1 R4 已决 findings（来自 memory + specs）

最高危（跨 finder 双确认 + verifier 实证）：
- **permissions.mode 洞**：运行时唯一被消费的 auto-approve 开关 `permissions.mode` 不在安全键白名单；`permissions.automode` 是零消费死键；`with_project_trust` 零生产调用者 → 不可信项目可配置全局免审批。
- **execpolicy 首 token 元字符绕过**：SAFE_PATTERNS 只匹首动词无尾锚 → `echo hi; rm -rf /`、`git status\nrm -rf /`、`ls -la | sudo dd`、`find . -delete`、`git diff --output=` 全 Allow。


## 实现中的发现（实时记录）

### 2026-08-25 排查结论（TUI界面新问题节：表格 + ask 三连 + cache 单位）

1. **TUI 无法渲染 Markdown 表格 —— 根因实锤（LineBuilder 把单元格逐行堆叠）**
   - `crates/shadow-tui/src/render/markdown.rs` LineBuilder 的
     `Tag::TableHead | Tag::TableRow | Tag::TableCell` start 分支一律 `close_line()`，
     每个 Text 事件进通用行流 → 每个单元格独占一行，`|` 分隔与列结构全丢
     （`| a | b | / | 1 | 2 |` 渲染成 `a\nb\n1\n2`）。
   - 修复：表格态下 Text/Code/SoftBreak 累积进 `table_cell_text`，
     `End(TableCell)` 收格子、`End(TableRow)`/`End(TableHead)`（pulldown-cmark
     表头不包 TableRow）整行渲染 `| c1 | c2 |`，表头后补 `| --- | --- |` 分隔行。

2. **ask 弹窗不稳定 —— 双根因实锤**
   - ssh ask 完全无对话框：`emit_permission_events`（agent/mod.rs）硬编码
     `if call.tool_name != "bash" { return false }` → ssh 的 Ask 挂起在门上但
     PermissionRequest 事件从不发出，TUI 永远看不到（用户看到的「有些时候
     弹不出」= 全部 ssh 操作 + 部分 bash 时序）。
   - 事件不含命令文本：PermissionRequest 只有 kind/tool/decision 三字段，
     TUI `apply_permission_request` 的 `text: String::new()` 恒空 → 对话框
     即使弹出也不显示待批命令（违反 153 已定决策「呈现待审批命令文本」）。
   - 修复：emit_permission_events 泛化 bash+ssh（ssh 评估文本单源
     `ssh_evaluation_text`，与工具内部 gate 评估同串）；PermissionRequest
     增 `text` 字段（serde default 兼容旧行，session schema v4→v5 迁移登记）。

3. **y 无反应 + 重复 y 泄漏 —— 双根因实锤**
   - y 丢失竞态：键路由 `approval_decision(&event, model.approval.is_some())`
     只看渲染态；ask 已挂起（gate.pending 非空）但模型还没吃进事件时按 y，
     y 落进 key_router 被当普通字符打进输入框。
   - 重复 y 泄漏（用户报告属实，代码可证）：首 y 弹出 pending 后对话框仍开
     （直到 PermissionGranted 到达才关），第二/第三个 y 在 `resolve_any` 里
     见 pending 空 → 全部入 `pre_decided` FIFO → **下一个 ask 直接吃到陈旧
     Allow 自动放行**。
   - 修复：路由条件改 `model.approval.is_some() || gate.has_inflight()`；
     `pre_decided` 改单槽 Option（ask 串行，第二个 pre-park 决策必为重复→丢）；
     新增 `just_resolved` 闩锁（resolve 发送后置位、下次 approve 挂起新请求
     复位），窗口期重复决策丢弃。三新单测钉死（resolve 后重复丢弃、
     pre-park 重复丢弃、时序测试保持全绿）。

4. **ask 30 秒超时 —— 根因实锤（实现违反 153 自己的决策）**
   - spec 153 已定「审批门无自动超时（等待用户不限时）」，但
     `orchestrator.rs run_one` 用 `tokio::time::timeout(ctx.timeout=30s,
     tool.run(...))` 包住整个工具 future——审批挂起在 tool.run 内部，
     30 秒一到整个 future 被 drop，ask 以 `tool timed out` 失败。
   - 参考核实（非闭门造车）：**codex** TUI approval keymap `y`=approve/
     `a`=approve_for_session/`p`=approve_for_prefix/`d`=deny/`Esc`/`n`=decline，
     无超时等用户；**claude-code** dedicated `permission` package，
     PermissionPrompt Select + `Esc to cancel`，无超时；**pi** 内置工具
     无审批门（直跑），唯一 `ui.confirm` 超时是调用方可选参数。三家均无
     「审批等待 30 秒自动失败」设计。
   - 修复：agent 把 `asked_calls`（ask 标记的 call_id 集）传入
     `orchestrator.execute_asked`，run_one 对 ask 挂起调用**跳过** per-call
     超时（bash/ssh 的命令执行仍由工具内部 deadline 真实约束——local_shell
     的 drain_deadline 与 ssh EXEC_TIMEOUT 不变）；非 ask 的慢 Cancel 工具
     照旧 30s 超时。新单测：ask 挂起撑过 exec 预算不超时 + 未标记慢工具
     照旧超时。

5. **状态栏 cache 单位 —— 确认为稳态命中率百分比**
   - `cache N%` 的 N 是 CacheDiagnostics 稳态 prompt-cache 命中率（0-100），
     但标签 "cache" 读起来像「缓存用量」，与 ctx N%（窗口占用）混淆。
   - 修复：标签改 `hit N%`（命中率语义显式），三处 footer 断言同步。

（修复合约：specs/shadow-167-m4-tui-markdown-table-rendering.spec.md、
shadow-168-m4-approval-ask-no-timeout.spec.md、
shadow-169-m4-approval-dialog-reliability.spec.md、
shadow-170-m4-footer-cache-stat-label.spec.md 已随实现入库，四 lifecycle
--code . 全 pass 零 skip。附带根治 PTY ask e2e 间歇失败：既有缺陷
tier_rows 在恰 8 行输出时 `len - EDGE*2` debug 下溢 panic〔render/mod.rs:512〕，
saturating_sub 修复 + 回归测试，pty_e2e 连续 10/10 全绿——此前 ~1/3 失败。）


### 2026-08-24 排查结论（选中两节：ctx 0% + session 记录）

1. **状态栏 ctx 恒 0% —— 根因实锤（显示公式整数截断）**
   - footer 计算点 `crates/shadow-tui/src/render/mod.rs` stats_spans：
     `ctx_used.saturating_mul(100).checked_div(ctx_window)` 整数除法直接截断。
   - 数据面正常：refresh_stats（interactive.rs:1609）取
     estimate_tokens_messages(messages) 与 budget().effective_window，均有值；
     单测里 stats 给足即显示 "ctx 50%"。
   - 触发条件：144/147 后 deepseek 有效窗 ~967K → 使用率 <1%（<9,670 token）
     一律显示 0%。实测用户大会话估算仅 9,536 token → `9536*100//967000 = 0`，
     恒显 "ctx 0%"。属 1M 窗口时代的新 bug（旧 128K 窗口下同式不会截到 0）。

2. **session 日志行数爆炸 —— 根因实锤（持久化边界逐 delta 落盘）**
   - 实测 01a02e4e 会话：15,074 行 = reasoning_delta 12,920 + text_delta 2,026
     + 其余 128 行；delta 占 99.1%。
   - 写入点：run.rs:1128/1254、interactive.rs 多处 append_batch 直接落盘
     run_turn 返回的原始事件列表；EventKind 只有 delta 形态无合并形态。
   - 兼容性利好：reconstruct_messages 重放路径本就在内存做 delta 合并——
     持久化投影与既有重建逻辑同构。
3. **token 明细项已被 150 覆盖**：用户样例会话是 v3 头（150 之前的二进制产生），
   v4 起 turn_usage 行已含 hit/miss/completion 三真值；剩余工作=合并行数 +
   可读性验收，token 明细无需重做。

（修复合约：specs/shadow-154-m4-footer-ctx-percent-precision.spec.md、
specs/shadow-155-m4-session-log-delta-consolidation.spec.md）

### 2026-08-24 排查结论（相关工具节：web 工具 + grep）

1. **grep「依赖系统 grep」证伪**：现 GrepTool 为纯 Rust regex 逐行匹配、零系统
   调用；真实缺口=仅单文件检索（整文件读入），无目录递归/多文件/include 过滤。
   兑现 PRD §6.7.1「ripgrep 内核」→ 内嵌 ignore/grep-regex/grep-searcher 官方库。
2. **web_search/web_fetch 确未实现**（PRD §6.7.1 表列 M2+反污染 §7.6）。两家搜索
   API wire 已对官方文档核实（2026-08-24）：Tavily POST api.tavily.com/search +
   Bearer + results[].title/url/content/score；博查 Bearer +
   data.webPages.value[]（Bing 兼容），错误码 401/403/429 分类明确。
   用户定夺：密钥配置于 shadow.toml 才启用 web_search，未配置不启用；web_fetch
   无凭证恒启用。密钥键位叶名命中协议 SENSITIVE_KEYS 单源 → 自动安全分类。

（开发合约：specs/shadow-156-m4-web-search-fetch-tools.spec.md、
specs/shadow-157-m4-grep-ripgrep-kernel.spec.md）

### 2026-08-24 排查结论（记忆和system_prompt 节）

1. **三层 AGENTS.md 不能自动加载**：InstructionLoader 库完整（全局+cwd→git
   root 逐级、三层 tier、信任门控、@import、topic/paths、prefix_inject 标记块
   与 fingerprint）但生产零调用者；CLI 只注入 [project] instructions 配置串。
2. **autodream 记忆完全未接线**：MemoryStore/DreamPass 库完整零生产消费者——
   无注入、无触发。PRD §8.5 完整形态在列。
3. **内置默认 prompt 不存在**：全仓库生产代码无一条系统提示词；未配置时裸奔。
4. **三家 prompt 已补课实证**：codex base_instructions/default.md 编译期静态
   md 章节化基线（identity/personality/AGENTS.md spec/task execution/
   validating）；pi system-prompt.ts 动态组装器（实时工具表+project_context
   分段+cwd 尾注）；claude-code systemConstants.ts 前缀分形态。
5. **为什么没实现**：合约只钉库单元级不钉生产接线（方法论缺陷已在 TUI 轮记录，
   本两库不在被点名断层内）+ 参考研究漏了 prompt 专题。

（开发合约：specs/shadow-158-m4-default-system-prompt-baseline.spec.md、
specs/shadow-159-m4-agents-md-auto-load-wiring.spec.md、
specs/shadow-160-m4-memory-recall-wiring.spec.md）

### 2026-08-25 评审处置（a1b57be 合约 157 实现后 /code-review max，7 findings 全 CONFIRMED 全修复）

探针实证方法：独立探针工程直调 ignore 0.4.31 / grep-regex / grep-searcher
0.1.17 与生产同参数组合，逐项钉死第三方语义（符号链接根递归、CRLF `$` 锚
新旧对照、同行双 match、`\n` pattern 拒绝、invalid UTF-8、无尾换行、
`su nobody` EACCES、include 白名单）。修复（原地修订 157，零新建合约）：

1. **单文件读取失败中止整树**：EACCES/EIO 等任一文件错误曾使整次搜索失败。
   改为跳过+尾注 `[grep skipped: …]` 聚合（对齐 ripgrep）；walker 根打开后的
   transient 错误（procfs 线程目录消失竞态——并行测试实测撞上）同样降级；
   根本身打不开仍硬错误。测试用 /proc/self/mem 经 include 钉入（root 下
   chmod 000 无效、符号链接不跟随、FIFO 非 regular 均不可行的第四方案）。
2. **输出无界累积+超时后 spawn_blocking 脱缰**：命中收集在
   SINGLE_RESULT_LIMIT_CHARS 处止损（TRUNCATION_NOTE 尾注，防 OOM 前科），
   cancel 检查下沉 sink 逐 match（巨型文件内可取消）。
3. **符号链接根绕沙箱**：walker 对 depth-0 根豁免不跟随（ignore walk.rs
   `if ent.depth() == 0 { return Ok(false) }` + 探针 case2 实证）。修复=
   canonicalize 后搜索 + 解析目标重过 SandboxGate::check_path。
4. **CRLF `$` 锚回归**：旧实现匹配 str::lines（剥 \r）故 CRLF 命中；内核
   匹配对象含 \r 故不命中。grep-searcher 无「双行尾同锚」配置（crlf(true)
   组合矩阵探针四态全试：双 CRLF 坏 LF 文件、matcher 单开报终止符不匹配）。
   修复=pattern 层锚点适配：作为锚的 `$`→`\r?$`（字符类内 [a$] 与转义 \$
   字面量不动，表驱动十例钉死）。
5. **include 形状静默忽略**：非数组/非字符串元素曾静默丢弃退化整树搜索。
   改 InvalidArguments 明确报错；null/缺省仍等价无过滤。
6. **含 \n pattern 从成功变内部错误**：提前以可读 InvalidArguments 拒绝。
7. **invalid UTF-8 从报错变静默替换**：单文件模式恢复旧整文件报错语义；
   目录模式跳过+尾注，U+FFFD 不再进模型上下文。首版检测在 lossy 之后做
   （恒真）——检测必须对原始 bytes（教训入注）。

验证：lifecycle 18/18 零 skip（10 旧+8 新）；workspace 1404 passed 零失败；
clippy --workspace --all-targets 零警告；fmt 通过；spec lint Quality 100%。

### 2026-08-25 全库暗坑清剿结果（26 crate pub 符号外部引用穷举 + 定向甄别 + REQ 映射核对）

## A 类：整库完成、生产零接线（PRD 功能面整体缺失，实锤）

1. **shadow-mcp（012）最大暗坑**：McpClient/三传输/register_mcp_tools 在
   core/cli 零消费——MCP 服务器从未接进工具注册表。PRD §6.2 扩展生态缺失。
2. **shadow-server serve 模式（029）空壳**：src 仅 auth/+lib.rs，全 crate 无
   AgentHarness/run_turn/provider 调用（仅 builtin 字面量回显）——远程控制
   支柱没有真实执行链。
3. **shadow-hooks（013）零触发**：HookRegistry/HookRunner/HookEvent 零消费，
   16 事件×4 形态从不运行。PRD §6.9。
4. **shadow-lua（015/016）未接线**：LuaTool/register_lua_tools/lua_command
   零消费——Lua 扩展工具与命令不存在于生产会话。PRD §8.1。
5. **shadow-agents（018）未接入**：AgentLoader/AgentRegistry 零消费——自定义
   agent 未进 TaskTool 子代理体系。
6. **shadow-flags（024）死系统**：FlagState/FlagRegistry 零消费。
7. **shadow-audit（031）无生产入口**：AuditLog/AuditRecord 在 cli/server 均
   无消费者（119 只修了库内脱敏泄漏，未接入口）。

## B 类：入口不对称

8. sdk harness 无 compose/instructions/记忆装配点（158 已含 SDK 决策）；server
   归 A2 一并解决。

## C 类：甄别后的假阳性（如实记录，勿再误报）

- provider CircuitBreaker/TtlPolicy/AuthFileStore/KeyringStore：crate 内凭证
  链与重试路径闭环自用 ✓
- contract migrate_header 被 rollout/store.rs:431 真实调用 ✓；其余孤儿为
  快照/回归报告工具性质
- skills：interactive discover_skills→shadow_skills::Skill 已接线
- sanitize_for_model_context：core orchestrator/tooling 真实消费 ✓
- REQ→spec satisfies 映射 26/26 全覆盖（首查用小写 id 误报 GAP，已纠正）

## 待用户定夺两项

- flags：接线（runtime 开关面）还是删除（保留编译期 cfg）？
- audit：入口形态选哪种（serve 自动落盘 / CLI 导出命令 / 两者）？

## 暗坑台账（跟踪至全部排除，排除标准见下）

| ID | 暗坑 | 状态 | 排除载体 |
|----|------|------|----------|
| P-01 | shadow-mcp 零接线（MCP 工具不进注册表） | 已立项待实现 | 合约 161 |
| P-02 | serve 模式空壳无执行链 | 已立项待实现 | 合约 162 |
| P-03 | hooks 零触发 | 已立项待实现 | 合约 163 |
| P-04 | lua 扩展工具未接线 | 已立项待实现 | 合约 164 |
| P-05 | 自定义 agents 未进 TaskTool | 已立项待实现 | 合约 164 |
| P-06 | flags 死系统 | 已定夺=接线为实验开关载体，已立项 | 合约 164 |
| P-07 | audit 无生产入口 | 已定夺=serve 落盘+CLI 导出双入口，已立项 | 合约 165 |
| P-08 | ctx 恒 0%（footer 截断） | **已排除**（154 实现：lifecycle 11/11 零 skip；workspace 1368/0+clippy 0+fmt；真机形态由渲染集成测试钉 ctx 1.0%） | 合约 154 |
| P-09~P-14 | session/web 工具/grep/prompt/AGENTS.md/记忆 | 已立项未实现 | 合约 155~160 |
| P-15 | 测试执行器被强杀时 PTY 孤儿不自愈 | **已排除**（166 实现：根因=strace 实证 pts 读返回 EOF(0) 致 crossterm 内部 poll 永久空转；修复=fstat nlink==0 快路径+300ms 独立看门狗强退兜底+e2e 防虚化；手工复现 0.8s 自愈；lifecycle 5/5 零 skip；workspace 1371/0+clippy 0+fmt） | 合约 166 |
| 备注 | 本机计时 flake 一枚（workspace 首跑 failed=1，两次复跑 1368/0 全绿） | 观察中 | 与 133 排空预算同族嫌疑 |

**排除标准（逐项可机械验证，不以口头承诺计数）**：
1. 对应修复合约 lint 全清并实现完成，lifecycle --code . 零 skip；
2. 该 crate 公开 API 在其它 crate 生产代码出现真实调用者（孤儿扫描复扫归零，
   或经用户定夺走删除路径并移除公开面）；
3. workspace cargo test/clippy/fmt 全绿；
4. 真机验证留痕（如：MCP 配置一个 stdio server 后工具出现在会话工具表并被
   成功调用；serve 后 WebSocket 发消息得到真实模型回复而非回显）。

## 建议立项（161+，按严重度）

161 MCP 接线 → 162 server 真实执行链 → 163 hooks 触发点 → 164 lua+agents
扩展面 → 165 audit 入口（含定夺项）。154~160 七合约继续按序实现。


### 2026-08-30 排查结论（TUI界面节收尾批注：缓存命中 + 顶部运行时间）

1. **cache 命中恒 0 / prompt_cache_hit_tokens 恒 0 —— 根因实锤（usage 映射器不读网关命中字段）**
   - 用户配置 `[provider.deepseek] base_url = ark.cn-beijing.volces.com`（火山方舟
     OpenAI 兼容网关），usage 形状为 OpenAI 形态：命中报在
     `prompt_tokens_details.cached_tokens`，无 DeepSeek 专有双字段。
   - `deepseek_usage` 只读专有双字段，缺席即 hit=0 → session 日志三个实测会话
     hit 全 0、miss 随上下文全额增长（5321→12199）；footer `hit N%` 永不出现
     （稳态命中率无真值可算）。
   - 探针实证（同 4771 token 前缀连发三次）：req1 cached=0、req2 cached=4096、
     req3 cached=4608——网关缓存真实命中，shadow 侧全瞎。
   - 修复（原地修订 150，零新建合约）：deepseek_usage 升三级优先级——①专有
     双字段齐→直用；②读 `cached_tokens` 作 hit、`prompt_tokens-cached` 作
     miss（saturating 防负）；③回退 miss=prompt_tokens。网关形状测试以探针
     实测数值（4771/4096→hit=4096, miss=675）钉死。

2. **顶部运行时间单位恒 s —— 未实现的分级格式，已补**
   - `activity_label` 原实现仅 `format!("{elapsed_secs}s")` 一行，无分级。
   - 修复（原地修订 131）：分级时长——`<60s → 45s`；`<1h → 2m 5s`（整分显
     `1m 0s`）；`>=1h → 1h 2m 3s`（零值段不省略）。六值表驱动单测钉死。

3. **ctx 恒 0% / input 恒 0 / output 不流式 —— 复核结论（无需动作）**
   - ctx 0%：154 已根治（u128 千分位 + 0.1% 下限），08-29 会话（6113/967K）
     按当前代码显 0.6%；若仍见 0% 需终端宽度与二进制版本信息。
   - input 恒 0：150 一轮已修（miss=prompt_tokens 回退）；真恒 0 的只有 hit
     （本节第 1 项，已修）。
   - output 不流式：协议形态——SSE usage 帧只在流末发一次，TurnUsage 每回合
     到达一次属正常；150 明文禁文本估算填充（provider truth only）。

（验证：lifecycle --code . 150=11:11、131=31:31 全 pass 零 skip；workspace
1708 passed 零失败；clippy --workspace 零警告；fmt 通过。）

## ask模式仍旧不稳定
- ask模式下获取许可的窗口弹出，识别字符输入大部分情况下能正常工作，但有时明明输入的是y或a，结果显示为相关命令的执行被拒绝，详见截图@shadow.png, 显示：Permission denied for bash (shell): deied by approval, 这是识别到用户输入的是“n”吗，我当时根本没有输入“n”或esc。难道要执行这个命令除了要获得用户许可外，还有其它的系统检查？？你现在已经重构了相关技术，别再找借口了，要排查处真正的原因！！！

（批注指针勘误：截图为 shadow1.png〔未跟踪〕；截图文案转录笔误 "deied"，
代码真实文案为 "denied by approval"。）

### 2026-08-31 排查结论（ask模式节：y 被误判为拒绝）

1. **「denied by approval」是伪造的——不是识别到了 n**。shadow1.png 时序
   实证：两条 `✅approved` 之后才出现 `⚠️ Permission denied ... denied by
   approval`，用户按键（y）全程生效，拒绝事件与按键无关。
2. **根因（代码链实证）**：合约 153 的裁决补录 `backfill_ask_decision`
   （agent/mod.rs:1898）拿 `outcome.ok` 猜操作者决策——非零退出即补发
   PermissionDenied。截图涉事命令 `command -v tokei cloc rustfmt` 因本机
   未装 tokei 按设计返回非零退出码 → 被伪证成「用户拒绝」。169 重构后
   真实拒绝已有决策瞬间通道，该推断机制成过期残留。
3. **修复（f6a3574，原地修订 153）**：`ToolCallOutcome` 新增结构化字段
   `refused_by_gate`（仅 `ToolError::PermissionRequired`〔gate 拒绝唯一
   错误形态〕置 true），backfill 改读字段不再猜——拒绝⇔refused_by_gate；
   批准后命令失败⇒仍 Granted，失败由既有 `tool_result ok:false`+真实输出
   承载（失败留痕照旧）。三态表驱动测试钉死（exit 3 / 真拒绝 / 成功）。
4. 附带治理：153 lifecycle 暴露 3 场景 skip——系 169 二轮（32d13a8）删旧
   测试未回填选择器的遗留漂移，spec 153 approval-dialog 规则三场景已对齐
   169 落地测试族，lifecycle 13:13 全 pass。

（验证：lifecycle --code . 153=13:13、169=17:17、007=7:7 全 pass 零 skip；
shadow-core 466、workspace 1729 passed 零失败；clippy --workspace 零警告；
fmt 通过。）


## dream 和 remember 命令保存内容的输出位置（2026-08-31 恢复留档：原批注在 68c4250 台账清理中被删，问题本体无书面答案，此处恢复）

- 两者写同一个 store 目录：`$XDG_CONFIG_HOME/shadow/projects/<项目根消毒
  名>/memory/`（无 XDG 时 `~/.config/shadow/projects/<消毒名>/memory/`，
  Windows 为 `%APPDATA%\shadow\projects\...`）；目录内 `<主题>.md` 为记忆
  文件、`index` 为索引行、`.consolidate-lock` 为 dream 锁。
- `//dream`：对上述目录全部主题做合并整理（DreamPass），不新增文件。
- `//remember <文本>`：以文本前几词的消毒 slug 写 `<slug>.md`（slug 消毒
  只认 ASCII——中文输入回落固定名，同 slug 重写会覆盖旧条目，该数据
  销毁风险已在 160 评审记录待修复）。
- 代码锚点：`shadow-memory` `MemoryStore::open`（store 布局）+
  `InstructionLoader::platform_global_dir`（base 解析）+
  `interactive.rs` `run_remember_command`/`run_dream_command`。


## agent 停转（2026-08-31 恢复留档：原「连续运行稳定性」批注在 68c4250 被删且清退理由「并入停转深挖线」在 tracked 文件零锚点，此处恢复防断链）

- 原批注（2026-08-26 前后）：agent 经常工作一段时间就无故停掉，用户提示
  「继续」才会继续运行；停止时并无任何请示，怀疑内部判断停止的逻辑有误。
- 状态：**未排查**。已知关联面：149 live bus broadcast Lagged 静默吞事件
  （175 合约已起草未实现）、回合完成判定与 EmptyResponse 软完成路径
  （143 删迭代帽后 child 裸奔无超时）。与「TUI 渲染不完整」批注中「用户
  以为中断」的体感可能同源（渲染丢尾 vs 真停转需先分清）。
- 排查入口：复现时抓 `.shadow/sessions/` 最新日志尾部，区分「turn_completed
  已落盘=渲染侧丢尾」与「无终局事件=真停转」，再分别深挖。


## TUI渲染内容仍然不完全 以 @shadow3.png 和 @shadow4.png 为例
- 以.shadow/sessions/01a052dd-8df3-7643-a55b-4ec9d83896e1.jsonl这个日志为例，可以在日志中清晰的看到，明明shadow已经针对用户的问题回答完毕，但TUI界面（shadow3.png）上却只显示了部分内容，没有将shadow的回复内容完全显示，只显示至“## 我当前所处的项目”， 这样用户还以为是shadow突然中断了
- 此外也能从截图中看到 TUI没有对markdown文本进行渲染显示，其中的等级标题都没有渲染，在之前的对话中输出的markdown表格也没有被渲染显示
也不明白你之前的markdown渲染都开发的是什么狗屎玩意

### 2026-08-31 排查结论（TUI渲染节：截断 + 标题/表格渲染）

0. **【root cause 后补，shadow5.png 定案】「回复显示到一半戛然而止」根因
   实锤——live 总线 Lagged 静默吞帧 + 完成臂回放游标被污染，双缺陷复合**
   （shadow5.png 为当前会话现场：屏幕停在 read 工具卡，日志 51 行后完整，
   turn_completed failure=null 已落盘）。
   - 缺陷一：mid-turn 消费臂 `if let Ok(received)` 把 broadcast
     `Err(Lagged(n))` 静默丢弃——丢掉的帧 TUI 永远看不到（会话日志由
     run_turn 返回列表承载，完整落盘——「日志完整屏幕断」的机理）。
   - 缺陷二（更重，使兜底失效）：完成臂回放谓词 `seq <= live_seq` 依赖
     live_seq 游标，而 Lagged 分支被静默吞后游标停在丢失前的旧值、后续
     实收事件照常推进渲染——回放把「丢失区间+已显区间」全部当已显跳过，
     **兜底对 Lagged 场景结构性失效**。
   - 修复（合约 175 实现，落地本日）：Lagged 记 warn notice（"live view
     lagged: N events"）不再静默；游标重锚于最后实收事件——回放覆盖锚点
     之后全部帧一次，与已显集合零交集（无重复渲染）。
   - 探针实证：独立 broadcast 探针（300 事件灌 256 槽）drain 正常终结
     lags=44；生产形测试 300 chunk 灌爆后 Lagged 实测触发、notice 落
     时间线、循环不挂。
   - 为什么此前的「TestBackend 复现不了」结论没抓住它：复现探针只喂了
     Model::apply 渲染层（单块 863 字），未驱动「事件广播→消费」的实时
     链路——丢帧发生在链路上而非渲染层；这是复现形状≠生产形状的教训
     （第 N 次）：**「显示丢失」类缺陷的复现必须含事件传输通道**。
1. ~~「回复显示到一半戛然而止」在当前 HEAD 复现不了~~（被第 0 项推翻——
   渲染层无缺陷成立，但截断真因在传输链路，与旧二进制无关）。
   此前测得「全文与尾行在所有帧宽下渲染可达」仍为真——问题从来不在
   max_scroll/wrapped_height。
2. **「markdown 没渲染」的真身是两个「渲染了但看不出渲染」的质量缺陷**
   （探针以 shadow4 红框的真实源文本喂 render_markdown 实证）：
   - **表格**：pulldown-cmark **确实解析了表格**（反引号/加粗折叠进单元
     格、table_open=false 释放正常），但 167 的设计决策是「整行渲染
     `| c1 | c2 |` 管道行」——渲染产物与源文本几乎同形，用户的「没有
     渲染」观感即源于此。属**设计选型问题**：管道行形态 vs 真正画出的
     表格（对齐列/框线），需用户定夺后重做。
   - **等级标题**：Heading arm 只输出 `##` 字面前缀+加粗正文——`##`
     残留使观感等同未渲染。同为呈现选型：保留 # 前缀+加粗（现状）vs
     去 # 用颜色/反差呈现（CC/codex 形态）。
3. 三项症状两项定性翻转（截断=旧二进制待复测；表格/标题=渲染了但形态
   不达预期）。代码修复方向已明确，呈现选型待用户定夺后排期。


### 2026-08-31 追加排查（01a05577 会话：修 175 后仍「显示到第 28 行」——真根因在此）

用户以 09:37 新构建（已含 175 修复）复测仍截断。systematic-debugging 全流程：
PTY 探针复现（同形状 mock 网关）→ 事件流/完成臂 trace（完成臂 1ms 跑完、
model blocks 含全文到 ZZPROBEEND）→ gdb 线程栈（无死锁无 panic）→ 滚动可达
性探针抓到 max_scroll=0 → **真根因实锤**：

- `Renderer::draw`（shadow-tui render/mod.rs）把 `model.content_height` 赋成
  **整帧高度 area.height**，而滚动界 `max_scroll = wrapped_height -
  content_height` 需要的是**内容面板净高**（扣除 header/sep/输入带/横线/
  footer 共 ~7 行 chrome）。系统性少算 7 行 → 内容尾部恰好 [面板高, 帧高]
  这段永远滚不进视口，PageDown 也被钳在同一错值——「回答显示到一半戛然而
  止」且按键无 recover。此前所有 TestBackend 探针未触发（帧高≥内容高，无滚
  动），是复现形状≠生产形状的第 N 次：**截断类缺陷必须在内容超高的小终端
  里测**。
- 修复：content_height 改取 Layout 产出的 content pane 真实高度。
- 完成臂补画：break 前补一次 terminal.draw（idle 环只在按键时画，补录的
  tail 此前要等下一次按键才可见）。
- 残留（LOW，另案）：PTY 探针在合成超长 notice 文本形状下实测仍差最后 1
  行——estimator 与 ratatui 实际折行在该形状下存在 1 行级分歧；主线症状
  （成段回答缺失）已根治，残留待 176 渲染纪律合约统一处理 estimator 单源。

（验证：探针 tail 可达 follow view tail=true、max_scroll 0→5；PTY 探针
PASS；shadow-tui 156、shadow-cli 352、workspace 1735 passed 零失败；clippy
零警告；fmt 通过；lifecycle 131=31:31、175=3:3。临时探针/trace 已清理，
zz_probe 保留为回归测试。）


### 2026-08-31 二次追加（01a055cc 会话：content_height 修复后仍截断——第二个叠加根因）

用户以 11:10 新构建（含 content_height 修复）复测，显示停在日志 125 行（seq
124 巨型 ask），最终回答仍不见。真会话文本回灌探针（24/30 行小帧）抓到第二
个缺陷：

- **markdown 围栏代码块的换行从不断行**：`markdown.rs` CodeBlock Text 臂按
  `
` split 后把所有 part 追加进**同一个 open line**（只有空 part 才
  close_line）——多行代码块整块粘成一行渲染 blob。用户会话最终回答的
  Top-5 文件清单（6 行围栏块）粘成一行 ~530 cells 的巨行，渲染与估算双双
  失真，回答尾部被推出可达区。属**历史遗留缺陷**（131 时代就有，此前测试
  只用单行代码块 `fn main(){}` 从未暴露）。
- 修复：每个 part push 后即 close_line（行尾空 part 且无 open line 时
  no-op），围栏块每源行独立成行。探针复验：rendered_lines 21→25、Top-5
  五行逐行渲染、尾句在视口内。
- 两个根因叠加解释了全部三轮「修了还断」：①content_height（截断尾部 7 行
  chrome）；②代码块粘连（含围栏块的回答尾部整段失真）。任一单独修都留残
  症状。

（验证：真会话回灌探针 tail 可达；shadow-tui 156、workspace 1735 passed 零
失败；clippy 零警告；fmt 通过。）


### 2026-08-31 根治（01a055f5 会话后：放弃补丁路线，滚动估算器整体废除）

三个补丁（Lagged / content_height / 代码块粘行）各自是真 bug，但同出一根：
**滚动上限靠手写估算器（word_wrap_rows）独立推算行数，渲染走 ratatui 另一
套折行**——两套实现必然存在分歧，修一处冒下一处（60≠52 的第八处分歧当场
复现）。用户裁定「打补丁无法根治」成立，本轮执行架构级根治：

- **估算器整体删除**：`word_wrap_rows`（~75 行手写折行状态机）删除。
- **官方单源替代**：ratatui 0.29 的 `Paragraph::line_count(width)`（启用
  `unstable-rendered-line-info` feature）——它内部跑的就是屏幕渲染同一个
  WordWrapper，估算与渲染**结构上同一实现**，分歧类缺陷从数学上消灭。
- 每块行数测量改走 `wrap_rows_ratatui`（line_count 的薄适配）；Assistant
  块计入了渲染器 line0 的 `• ` 前缀（前缀可致折行 +1 的形状）。
- 终验：用户会话真实回答（01a055f5，536 字符）在 30 行小终端渲染到最后一
  行可见；`bound == rendered` 逐行精确吻合（修复前 52 vs 60 的分歧形状当
  场复现并消除）。
- parity 测试（contract 140）改钉新契约：bound 与渲染行数相等 + max
  scroll 可达末行。

（验证：shadow-tui 156、workspace 1735 passed 零失败；clippy 零警告；fmt
通过；lifecycle 131=31:31、140=4:4、167=3:3 零 skip。Cargo.toml 为 ratatui
启用 additive feature 一处。）


## shadow运行时cpu占用率偏高，竟然达到12%甚至更高，本身没有进程消耗资源的复杂工作，为什么cpu占用率还这么高？？？

（状态：176 渲染纪律合约已起草未实现，其已定决策钉了先决条件——归因探针
先行：pty 灌合成流式回合量三态〔空闲/回合静默/流式突发〕实测 CPU 与 draw
次数，基线落本台账后方可实现；若空闲态也高 CPU 则 B6 无罪、176 暂停转向
真凶调查〔嫌疑：166 看门狗 300ms fstat 循环、reader 200ms poll、flusher
serde〕。待办中。）

### 2026-08-31 归因探针基线（176 实现先决条件，spec 排除范围条款）已落盘

方法：`crates/shadow-cli/tests/zz_probe_176_baseline.rs`（一次性临时探针，
两类跑完即删）——mock 网关第 1 请求挂起 finish（回合内静默态）、第 2 请求
1200 个 delta 流（~500/s，流式突发态）；`script -qec` PTY 灌真 TUI，每态
采样窗口内 /proc/<pid>/stat 的 utime+stime 增量与 /proc/<pid>/io 的
syscw/write_bytes 增量（draw 体量的零开销代理，strace ptrace 会扭曲 CPU
计量故不采用）。debug 与 release（01:35 新构建）各跑一轮：

| 状态 | release CPU（4s/8s 窗口） | release 写调用 | 判读 |
| --- | --- | --- | --- |
| 空闲挂机 8s | 1 tick（≈0.1% 单核） | 0 | 空闲零渲染零唤醒，B6 空闲态无罪，176 不暂停 |
| 回合内静默 8s | 8 tick（≈1% 单核） | 400 = 每 100ms tick 一画 | ticker 无条件 draw 实锤（弹窗挂起也画） |
| 流式突发 4s | 106 tick（≈27% 单核） | 3589 ≈ 900 画/s | **每事件一画实锤**（1200 delta → ~3589 次写），12%+ 用户观感的真凶 |
| debug 对照 | 突发 367 tick（≈92%） | 2469 | debug 放大 3.5 倍，同形状 |

结论：B6（每事件全量 draw）定罪成立，与用户 12%+ 观感（release 27% 单核
在多核总表上即 3~4%，交互卡顿感来自 900 次/s 的终端写放大）一致；空闲与
回合静默态的健康度同时被证明（静默态的唯一开销 = ticker 每 100ms 无条件
画，正是 176 要改的 DrawIfDirty）。同合约顺带根治 ctx 时效
（findings「TUI」节第 4 条：refresh_stats 只在回合完成臂被调、mid-turn
对 agent 的 &mut 借用使其结构上无法中途调用 → 需 core 发布免借用快照）。
复测方法 = 同探针同窗口对照本表。

### 2026-08-31 176 实现闭环：修复后复测对照 + ctx 时效根治

**同探针同窗口复测（release）**：

| 状态 | 修复前 | 修复后 | 变化 |
| --- | --- | --- | --- |
| 空闲挂机 8s | 1 tick / 0 写 | 0 tick / 0 写 | 持平（本就零渲染） |
| 回合内静默 8s | 8 tick / 400 写 | 1 tick / **80 写** | 写调用 -80%（挂起零重绘生效） |
| 流式突发 4s | 106 tick / **3589 写** | **22 tick / 1275 写** | CPU -79%（≈27%→5.5% 单核），写 -64% |

剩余写调用量 = 流式内容真实增长的终端输出（write_bytes 两轮同为 12288，
内容量不变），渲染侧重绘已压到 ticker 量级。

**实现落点**：①core `CtxSnapshot`（Arc 双 AtomicU64）+ 全部 15 处消息存储
结构变更点发布 `publish_ctx_snapshot()`（estimate_tokens_messages 单源，
构造/换窗 builder 同步发布）；②CLI `render_policy(WakeKind)` 纯函数表驱动
（TurnEvent→MarkDirty / Ticker→DrawIfDirty / Input·ApprovalNotify·RunDone·
Transient→DrawNow）——四个生产臂真消费该决策（非测试镜像）；③turn_rx 臂
批量排空 DRAIN_BOUND=64（recv 首事件 + try_recv 循环，Lagged 臂保持 175
语义）；④循环头无条件 draw 删除；⑤ticker 臂先拉 ctx 快照再 DrawIfDirty
（动画仅脏时推进 = 挂起零动画）；⑥`refresh_stats` 的 ctx 对改读快照
（单一消费源）。

**ctx 时效（用户 TUI 批注第 4 条）随之根治**：mid-turn 持 `&mut agent`
期间经快照句柄读 ctx%，footer ctx% 逐 tick 刷新（≤100ms 级）而非回合末；
估算仍走 `estimate_tokens_messages`（合约 154 语义不变，无第二套估算）。

**e2e 断言形状教训**：视口跟随尾部，高速流式下头部内容在首个 tick 前即
滚出视口属正确行为（模型/日志仍全量持有，175/149 保证）——「全部内容
最终可见」的集成断言必须钉尾部 marker，钉头部会假 FAIL。

（验证：176=17:17 零 skip；149=11:11、155=33:33、169=17:17、175=3:3、
131=32:32 全零 skip；workspace 1770 passed 零失败；clippy --workspace
--all-targets 零警告；fmt 通过。pty_e2e 三连跑稳定。临时探针
zz_probe_176_baseline.rs 与 /tmp 证据已删，无残留。）



## TUI
- 不要跟一个坐井观天的癞蛤蟆一样 
- 没有对代码进行渲染，显示效果奇差无比。详见 @shadow6.png, 你要仔细参考 claude code /codex/pi 的tui渲染机制，不只代码渲染，还有其他元素，
- 此外你是否考虑过当代码行数过多、READ操作读取内容过多等情况下，TUI 如何截断，只显示部分内容的操作，这个操作在以上三个产品中应该都有涉及
- 状态栏 ctx 信息更新不及时，目前都是在每一轮结束时才更新ctx信息

### 2026-08-31 排查与修复（TUI 节 shadow6.png：命令文本墙 + 截断三问）

1. **文本墙根因实锤（代码链 + 三家参考对照）**：shadow6.png 两面红框 = bash 多行
   命令（heredoc）被整串塞进①工具卡头摘要 `tool_arg_summary`（bash 臂取
   `command` 全文）②`✔ approved:` 裁决留痕 notice（`dialog.text` 全文）——
   ratatui 丢 Span 内 `\n` grapheme（`draw_approval_overlay` 既有注释自证该
   机制），Paragraph 通栏折行成密集文本墙、行结构全丢。`!` 直跑块
   `bash_exec_row_texts` 的 `$ {command}` 同族第三处。
2. **三家机制实证**（子代理逐文件调研）：codex 决策回执 = 首行 + " ..." +
   80 grapheme（`history_cell/approvals.rs:5-12`）、命令逐行 `  │ ` 前缀 +
   续行帽 2/输出帽 5（`exec_cell/render.rs`）；claude-code 摘要 = 2 行/160
   字符（`BashTool/UI.tsx:24-26`）、审批框 verbose: true 强制全文；pi 全文
   呈现但 UI 预览帽 5/20 行。共同取向：**审批时全文、裁决回执才截断；截断
   先 wrap 再按视觉行切；省略行统一 `… +N lines` 形态**。
3. **修复（合约 177，用户 AskUserQuestion 四项定夺）**：三嵌入点类级统一
   「首行 + `… (+N 行)`」摘要（`command_digest` 单源，逻辑行计数）；展开卡
   bash 命令以原始行逐行呈现（替 JSON 转义串，帽 20 头尾保留）；展开卡结果
   文本帽 200（头尾各 100，diff 豁免）；审批弹窗维持全文（三家同形，169 已
   逐行化不动）；estimator 镜像单源化（删 `tool_card_row_count` 空串平行
   实现，`wrapped_height` 直接以 `tool_card_row_texts` 真文本估算，顺带消除
   「两格前缀不进估算」的既有分歧源）。ctx 时效归 176。
4. **附带根治一个现场发现**：tier_rows 零隐藏行时渲染无意义 `… (+0 行)`
   省略行（tmux 实机夹在空行间可见）→ 零隐藏改整显。169 的防下溢回归测试
   原地修订钉新契约（防下溢由 hidden==0 分支天然保证）。
5. **tmux 实机验证（133x42，release 二进制）**：heredoc 卡头 =
   `✓ bash cat > /tmp/demo.py <<'EOF' … (+3 行)` 无文本墙；Ctrl-O 展开逐行
   完整；裁决留痕单行摘要正常；`!` 直跑块形态不变。

（验证：lifecycle --code . 177=14:14 全 pass 零 skip；workspace 全量零
失败；clippy --workspace --all-targets 零警告；fmt 通过。）

## shadow的相关配置、记忆文件位置不合理
- 应该从 <user_root_dir>/.config/shadow 更改为 <user_root_dir>/.shadow
- 项目的记忆保存不合理，应该从 <user_root_dir>/.config/shadow/pojects/memory 更改为 <project_root_dir>/.shadow/memory, 便于项目迁移和记忆共享
- <user_root_dir>/.config/ 中不应该有shadow的任何信息和文件
- shadow的用户级AGENS.md需要在哪里配置？

### 2026-09-01 位置体系根治（本节四条全部闭环，用户定夺：审计随项目走 + 旧数据手动迁移、代码干净切换）

改动前的全路径面（六类数据、四处钉住 `~/.config/shadow`）：

| 数据 | 旧位置 | 新位置 | 代码锚点 |
| --- | --- | --- | --- |
| 全局配置 | `~/.config/shadow/shadow.toml`（XDG 优先） | `~/.shadow/shadow.toml` | shadow-config `platform_global_config` |
| 全局 AGENTS.md | `~/.config/shadow/AGENTS.md` | `~/.shadow/AGENTS.md` | shadow-instructions `platform_global_dir` |
| 全局 skills | `~/.config/shadow/skills` | `~/.shadow/skills` | completion.rs `global_skills_dir` + lib.rs `skills_global_dir` |
| 全局 agents | `~/.config/shadow/agents` | `~/.shadow/agents` | run.rs `global_agents_dir` |
| 项目记忆 | `~/.config/shadow/projects/<消毒名>/memory` | `<project>/.shadow/memory` | shadow-memory `MemoryStore::open(project_root)`（签名从两参改一参） |
| serve 审计 | `~/.config/shadow/projects/<消毒名>/audit` | `<project>/.shadow/audit` | shadow-server `audit_log_path(project_root, session_id)`（三参改两参，`ServeHarness::new` 的 `audit_base: Option<&Path>` 改 `audit_enabled: bool`） |

- **会话本来就落项目内**（`<project>/.shadow/sessions`），无需动。
- **windows 对称**：unix `<HOME>/.shadow`，windows `<USERPROFILE>/.shadow`；
  XDG_CONFIG_HOME / APPDATA 不再参与任何 shadow 路径解析（用户硬性约束
  「.config 中不该有 shadow」的直接落实，探针代码与 doc 注释同步清除）。
- **`sanitize_root` 删除**：审计随项目走后其最后一个生产调用者消失，按零死代码
  纪律连同单测一起删除（MemoryStore 不再按项目消毒名分桶）。
- **顺带修正一个测试隔离缺陷**：cli.rs `test_doctor_detects_auth_file_credential`
  原经 `doctor_in` 强制空 XDG 沙箱，会把测试自己布置的全局配置一并隔空——
  路径迁移后该测试必败并当场暴露此事实。修复=`doctor_in_with_home` 显式
  传 HOME 沙箱（布置配置的测试指 `dir/.home`，其余测试保持空沙箱）。
- **用户级 AGENTS.md 在哪配置（第 4 问答案）**：`~/.shadow/AGENTS.md`
  （windows `%USERPROFILE%\.shadow\AGENTS.md`）。该文件是用户级全局指令层，
  对所有项目生效；项目级仍是 `.shadow/AGENTS.md`（或兼容 `CLAUDE.md`），
  同名时全局层胜出（159 优先级序不变）。CLAUDE.md 同位置兼容读取。
- **本机数据迁移（手动，用户定夺）**：`~/.config/shadow/projects/root-project-shadow/memory/`
  5 个真实记忆文件已迁入 `/root/project/shadow/.shadow/memory/`；
  tmp-* 测试残留与 `~/.config/shadow` 整目录删除，`~/.config` 零 shadow 残留（已验证）。
- **合约处置**：017/023/025/159/160/164/165 七合约 + req-shadow-024 + PRD
  四处原地修订（审计形状「用户级聚合」→「随项目走」属已定决策变更，已在
  165 已定决策段留修订痕）；无新建合约（用户变更=原地修订轨道）。

（验证：lifecycle --code . 025=8:8、165=12:12、017=6:6、023=8:8、159=17:17、
160=25:25、164=15:15、008=9:9、042=12:12 全 pass 零 skip；workspace 1768
passed 零失败；clippy --workspace --all-targets 零警告；fmt 通过；spec lint
全库 No issues；knowledge/requirements gate 通过。真机验证（release 二进制 +
干净 HOME 沙箱）：doctor 从 `~/.shadow/shadow.toml` 读到密钥、`shadow run`
真实出网（假密钥被网关拒=请求真发出）、run 后 `.shadow/{memory,sessions}`
落项目内、`~/.config` 全程零写入。探针现场已清理。）

### 2026-09-01 路径迁移 commit 082b5d2 评审 findings（8 findings 全部闭环，用户定夺：不新建合约、旧合约原地修订）

代码评审 9 候选 → 8 findings 成立（1 项探针复核 REFUTED：serve.rs 审计写失败
测试的阻断算术在新布局下依然有效——`blocker_parent` 即 `<root>/.shadow/audit`
目录路径自身，`DirBuilder::recursive` 撞同名文件必失败，outage 面真实覆盖）。
三项安全级 + 一项同族缺口 + 一项 Windows 测试隔离缺口 + 三项文档缺陷：

1. **记忆信任门缺失（最重）**：store 落项目内后 `MEMORY.md` 即项目内容，
   `open_memory_store` 零信任检查——未受信仓库预置 `.shadow/memory/MEMORY.md`
   可逐字注入系统提示词（旧布局存 $HOME 下 repo 无法布置，属本次迁移新引入）。
   修复=`open_memory_store` 加 `project_trusted` 门（四入口共享单点），未受信
   零开 store（零读零注入零写），`config: None` 视同未受信。
2. **空 HOME 伪受信全局层**：`platform_global_config` 双胞胎无空串过滤，
   `HOME=""` 产出 `./.shadow/shadow.toml` 以受信全局层合并（安全键可注入）。
   修复=双胞胎加 `.filter(|h| !h.is_empty())`（对齐同 crate `home_dir()` 125 纪律）。
3. **`skills_global_dir()` 的 `"."` 回退双实现**：HOME 缺失产出 `./.shadow/skills`
   以全局 tier 零信任装载（159 冒充形态；171 明文禁止）。修复=该双实现删除，
   reload_cmd 收口单源 `completion::global_skills_dir`。
4. **`unwrap_or_default()` 两处抵消 Option 契约（同族）**：`skills_layer_with_diagnostics`
   与 `discover_skills` 把 None 抹成空 PathBuf（unix join 产出 CWD 相对路径）。
   修复=Option 贯通 loader 构造：`SkillLoader::new(cwd, Option<PathBuf>, trusted)`，
   None 在 `discover` 内结构跳过全局 tier。
5. **cli.rs 测试 helper 只设 HOME**：Windows 上全局层解析只读 USERPROFILE，
   隔离静默失效读操作者真实配置。修复=doctor_in_with_home/reload_in 双设
   HOME+USERPROFILE。
6. **serve.rs 过时注释**：`resolve_serve_audit_enabled` 改签名后上方注释仍描述
   已删的 Option 语义与「无全局目录仅警告」分支。修复=注释原地重写。
7. **run.rs 文档残句**：`open_memory_store` doc 被拼接进悬空旧句
   （「The layer snapshot reads...off the」半句）。修复=删除残句。
8. **shadow-memory 文档错位**：`index_line` 的契约 109 说明粘在
   `safe_topic_name` doc 内（删除 sanitize_root 时遗留）。修复=两段 doc 各归其位。

- **合约处置（全部原地修订，零新建）**：008（空串纪律 + 三场景）、
  080（SkillLoader 签名解禁留痕 + 禁止做段修订）、160（信任门定案 + 三场景）、
  171（Option 贯通修订痕 + 两场景）。spec lint 四份全 100%。
- **新增测试**：config 3（空串/形态/缺失）、skills 2（None 恰好一次收集、
  None+未受信零收集）、cli 3（未受信零开/受信落项目内/None 配置门关闭）。

（验证：lifecycle --code . 008=12:12、160=28:28、171=15:15、080=12:12 全 pass
零 skip；workspace 1776 passed 零失败；clippy --workspace --all-targets 零警告；
fmt 通过。）

## shadow.toml 中permission配置
配置`[permissions]\nmode = "allow"`后，不生效，仍旧会频繁向用户提出许可请求 

### 2026-08-31 排查结论（permission 配置节：mode=allow 不生效）

1. **不是 bug，是「安全键」设计 + 配置放错层**。`permissions.mode` 是安全键
   （合约 042，M1 R4 最高危 finding 的产物）：`merge_layer`
   （shadow-config/src/lib.rs:682）对**项目层无条件剥安全键**——
   `layer == Layer::Project` 分支根本不看 trusted。`SHADOW_TRUST_PROJECT=1`
   只解锁 `.shadow.local/` 层的安全键与项目 instructions，救不了项目层
   `shadow.toml`（该文件进 git 全团队可见，设计上不允许携带免审批开关）。
   测试注释原文即证：「stripped even from the trusted project」。
2. 机制链本身无缺陷：`allow → ApprovalPolicy::Never`（shadow-cli/src/lib.rs:208）
   → `evaluate` 对 Dangerous/Unknown 一律 Allow。mode 以 "allow" 到达就真的
   不问；它从未到达，有效 mode 恒为默认 `ask`，故频繁弹审批。
3. **两个伴生真缺陷已修（用户定夺：文案+可见性都修）**：
   - 剥离警告文案误导：原文案对项目层剥离也提示「set
     SHADOW_TRUST_PROJECT=1」，而该补救对项目层根本无效（trust 不解锁项目层
     安全键）——正是本次误会的直接推手。修复=按层分层文案（原地修订 042）：
     Project 层提示「项目层永不携带安全键，移到 .shadow.local 或全局层」；
     其余层保留 SHADOW_TRUST_PROJECT 提示。
   - 警告在 TUI 下不可见：走 stderr，备屏激活后即丢失——键被静默剥掉毫无
     线索。修复=build_agent 返回元组增设 `Vec<String>`，run_tui 建 Model 后
     落 timeline warn_notice；stderr 打印保留给 run/rpc/config 等非 TUI 入口。
4. **用户侧正确用法**（任选其一，均已实测生效）：`.shadow.local/shadow.toml`
   追加 `[permissions] mode = "allow"`（本项目已用此法落地）；或全局层
   `~/.config/shadow/shadow.toml`；或环境变量
   `export SHADOW_PERMISSIONS__MODE=allow`（env 层最高优先级）。
5. 排查期间发现 `.shadow.local/shadow.toml` 曾出现重复 `[permissions]` 表头
   （TOML 解析会失败），已合并为单一干净段。

（验证：lifecycle --code . 042=12:12 全 pass 零 skip；workspace 1738 passed
零失败；clippy --workspace --all-targets 零警告；fmt 通过。端到端实证：
release 二进制 + trust=1 + local 层 allow，`shadow run --json` 全回合
permission_request 事件 0 条，bash 直接执行。）

## Tool中的Read工具是否支持读取图片，当配置的模型是多模态模型的模型时claude code和codex都可以通过read工具读取图片

### 2026-08-31 宽屏维补全（01a05644/shadow7.png：表格框线错乱 + 尾部仍截断）

281c84d 后用户在**宽屏终端（≥120 列）**复测仍断。根因=宽度维的同一单源断
裂（高度维已在 281c84d 修）：draw 把 model.content_width 赋整帧宽
area.width，而宽屏下内容实际收窄到 WIDE_CONTENT_WIDTH=100 渲染——测量
133、渲染 100 → ①行数少算尾部再度不可达；②表格列宽按 133 算格后在 100
面板内被硬折（shadow7.png 红框的框线错乱/底线被吃）。此形状只在
width≥120 触发——此前所有探针 ≤110 列，再次「复现形状≠生产形状」。

- 修复：content_width 取实际渲染面板宽（宽屏 100 / 常规 area.width），
  与 content_height 同一纪律：滚动界的宽高都必须是**内容面板的真实值**。
- 终验（真会话文本 + 133x40/160x45 宽屏）：bound 与渲染行数一致、表格
  框线上下规则等长对齐（len=63/63）、全部内容行（含末行）在视口内。
- 方法论入账：此轮「看起来又是表格渲染烂」的观感，实为视口折叠线切在
  表格中间——截断类症状的观感定位不可直接归因于最近改动过的模块。

（验证：宽屏探针 133/160 两档 bound==渲染行数；workspace 1735 passed 零
失败；clippy 零警告；fmt 通过。）


### 2026-08-31 终局（shadow8.png 两症状：框线错乱 + 大块空白——tmux 实机调试闭环）

①**框线错乱=draw_table 自身算术错误**（与视口无关）：规则行
`┌─ + [─*w].join(─┬─) + ─┐` 比数据行 `│ cell │` 宽 2 格且结点错位——
每条横线比行宽凸出 2 格、每个┬与│错 1 列。修复=单一几何源：行=
`│ <cell(w)> │`（cell 字段 w 格+1 空格），规则=`┌ + ─*(w+1) + ┬…`，
结点列与行边框列严格重合；grid 测试新增「规则显示宽==行显示宽（CJK
2 格）+ 结点列==行内边框列」断言。真形状可视化探针验证完美对齐。

②**大块空白=渲染面积与测量宽度不统一（最后一处双源）**：Paragraph 的折
行宽度取自**渲染时传入的 rect**——代码把 content_paragraph（按 content_area
=100 测量）渲染进了全宽 `content` rect（133）→ 渲染折行少（133 列）而滚
动界按 100 列测量偏大 ~25% → follow 钉到 max 后视口越过内容末尾，内容
之后整段空白（shadow8.png 下半屏）。修复=渲染进 content_area（与测量、
与 131「宽屏收窄可读」设计意图一致）。

③**tmux 实机调试法（本轮决定性工具，替代用户截图）**：`tmux new-session
-d -s shadowdbg -x 133 -y 42` 复刻用户终端尺寸；send-keys 提交任务、
capture-pane 抓取真实屏幕、循环注入 y 处理 ask；配合 stderr 临时插桩
（bound-dbg 行）+ 按键走查（Up×100 / Down 逐步）实测真实内容行数边界，
当场锁定 369(measured) vs ~300(true) 的 25% 过计。方法已录入 CLAUDE.md。
上轮「draw 插桩只打一行」之谜同解：release 二进制是旧版——**tmux 内
复验必须用刚构建的二进制**。

（验证：tmux 实机 turn 全程——表格对齐、无空白带、answer tail 在视口；
workspace 1735 passed 零失败；clippy 零警告；fmt 通过；lifecycle
131=31:31、140=4:4、167=3:3 零 skip。临时插桩已移除。）


### 2026-08-31 宽屏居中留白根治（shadow9.png：两侧各 ~55 列空白——131 宽屏设计原地修订）

fdcc853 后用户在 **211 列超宽终端**复测：上轮症状已消，但内容区两侧大片
空白，输入栏/状态栏通栏不受影响。根因=131 原设计「宽(≥120, 内容限宽
100 居中)」在制定时对照 120–140 列终端（两侧仅 10~20 列）；211 列下
inset=(211-100)/2≈55 列，固定 100 帽放大成视口级留白（shadow9.png）。
核对参考实现：codex `usable_content_width` 只减前缀保留列、全文用满终
端宽；claude-code 亦无内容限宽——限宽居中是 131 自创设计而非业界形态。

- 处置（用户 AskUserQuestion 定夺：全宽渲染）：删除 WIDE_BREAKPOINT /
  WIDE_CONTENT_WIDTH 两常量与 draw 的 inset 分支，content_area=content
  单一面积；content_width==帧宽，测量/渲染/滚动界同面积纪律不变；footer
  档位降级（STANDARD/NARROW 断点）不变。131 合约已定决策段+BDD 场景
  原地修订（新增 test_render_wide_screen_full_width_content 场景）。
- 附带：draw 缩短后 #[expect(too_many_lines)] 失效产生 unfulfilled
  warning，按「不放宽只移除」处理（attribute 已不再需要）。
- 方法论：worry=131 场景此前只在 ≤160 列探针验证过；「复现形状≠生产形
  状」再次升级为「设计时终端尺寸≠用户实际终端尺寸」——宽屏类设计必须
  在 200+ 列档位复验。
- 附记（范围外独立缺陷，不混入本修复）：`test_hook_bare_name_resolves_
  via_seeded_path` 在 workspace 全量并发跑时偶发 ETXTBSY（os error 26）
  ——tests.rs:1004 临时目录按 PID 命名、write_dummy_hook 写后即 exec，
  重负载下与前轮残留进程 exec 同一脚本路径碰撞（/tmp 遗留 Aug17/23 目录
  即清理未达证据）；单独复跑 5 次全过。待后续以「写后 exec 改临时唯一文
  件名」类级修复。

（验证：tmux 实机 211x42 真会话 turn 全程——内容首列=0、长行折行
204/211 格、无居中留白、answer tail 可见、hit 96% 正常收尾；workspace
1736 passed 零失败；clippy --workspace --all-targets 零警告；fmt 通过；
lifecycle --code . 131=32:32 零 skip。）


（2026-09-01 上两节定案与实施——用户样例即验收标准，四项定夺全部落地：
①加载已由合约 172 实现，TUI 提示升级为「挂卡」形态：注入提示以
`⎿ Loaded <path>` 缩进行挂在触发它的 read 卡片下方（独立 notice 仅作
无卡降级）；tmux 实机验证通过——read crates/shadow-skills/src/discovery.rs
下一回合捕获 `⎿ Loaded /root/project/shadow/crates/shadow-skills/CLAUDE.md`。
②卡片头行 CC 显示名形态 `● Bash(命令)`/`Read(路径)`/`Update(路径)`
（edit→Update 映射，未知工具名原样保留）；③工具族配色三段拆分：状态符
保持状态色（✓ 绿/✗ 红/● dim），显示名取工具族色（Palette 新增
tool_bash/tool_read/tool_edit，bash 橙/读族蓝/改族玫红），`(target)` 段
回状态色，行文本逐字节不变（140/177 estimator 单源不破）；④edit/write
结果行计数化：core 结果文本带 `(+N -M)` 行差（模型同见），TUI 折叠行渲染
`Added N lines, removed M lines`（单侧 0 只显一侧，单数 line）；
read 折叠行按用户定夺保留内容首行。tmux 实机（release 二进制 +
capture-pane 真实截屏）四卡形态全命中。合约原地修订 151（三决策+两场景）、
172（TUI 挂卡决策）、177（卡头嵌入显示名说明），lint 全 100%，lifecycle
151=15:15、172=22:22、177=14:14 全 pass 零 skip；workspace 1780 passed
零失败；clippy --workspace --all-targets 零警告；fmt 通过。）

### 2026-09-01 两新问题闭环：长命令计时冻结 + bash 执行超时（CC 对齐，tmux 实机验证）

1. **计时冻结（根因=176 实现偏差）**：interactive.rs tick 臂把 `activity.advance()`
   门在 `frame_dirty || stats 变化` 内——长 bash 执行零事件零 ctx 变化 → advance
   永不执行 → header `run Ns` 卡死被误读为挂死。176 spec 的冻结豁免仅限
   「弹窗模态」，实现把豁免扩大到整个无事件期。修复=advance 无条件执行
   （豁免面精确回 `model.approval.is_some()`），绘制仍守 DrawIfDirty。
   tmux 实证：sleep 12 期间 header 3s→7s→11s 持续推进。
2. **bash 执行超时（用户印象正确，CC 确有；shadow 原为 30s 硬编码不可配）**：
   CC 参考（本地泄漏源码 packages/config/timeouts.ts + BashTool/prompt.ts:335
   实证）默认 120s / 上限 600s / `BASH_DEFAULT_TIMEOUT_MS`·
   `BASH_MAX_TIMEOUT_MS` 环境变量 / schema 暴露 per-call timeout 参数。
   用户定夺 CC 全形态：shadow 默认改 120s（`DEFAULT_EXEC_TIMEOUT`）、
   `[tools] exec_timeout_secs` 配置键（`resolve_tool_limits` 单源，>600s
   分类报错 139 纪律）、bash schema 加 per-call `timeout` 毫秒参数
   （钳帽 600s，`MAX_EXEC_TIMEOUT`）。**实现中测试抓出双层预算缺陷**：
   orchestrator 外层 `timeout(ctx.timeout, ...)` 会先于 bash 内层
   per-call deadline drop future（扩展臂失效）——修复=orchestrator 读一次
   per-call 值同时喂内外两层（单源）；ask-gated 仍无外层超时（153/169 不变）。
   tmux 实证：模型自带 timeout=10000ms 跑 sleep 130，10s 真实被杀（✗）。

- 测试 +5：config 4（默认/覆盖/误类型/帽）、tooling 1（per-call 延长/遵守/钳制/缺省四臂）。
- 合约原地修订：006（执行超时决策段）、176（计时冻结豁免面修订痕）；lint 全
  100%，lifecycle 006=10:10、176=17:17 全 pass 零 skip。
- 终态：workspace 1785 passed 零失败；clippy --workspace --all-targets 零警告；
  fmt 通过。tmux 会话与探针文件已清理。

### 2026-09-01 4f6c747 评审 6 findings 全修复（同日原地修订，零新建）

评审（1 agent 批量验证，6/6 CONFIRMED）→ 全部修复：

1. **interactive 缺预检 → panic**：四装配面唯 interactive 无
   `resolve_tool_limits` 预检，误配 `exec_timeout_secs` 走 gated_context
   内部 panic 而非 run/rpc/serve 的分类报错。修复=interactive.rs build_agent
   在 gated_context 前补同形预检（`?` 上抛）。
2. **bang-shell 不吃配置键**：`!` 直跑硬编码 `DEFAULT_EXEC_TIMEOUT`，
   exec_timeout_secs=300 时 `!` 面仍 120s，违背 141「两面同源」。修复=
   `run_bang_command` 接 `tool_context.timeout`（装配期已解析值）。
3. **edit (+0 -0)**：行差公式 `lines().count()-1` 把最常见单行原位替换计成
   (+0 -0)，TUI 渲染「Added 0 lines」。修复=core 新 `line_diff_counts`
   （LCS 行差，+1 -1；16.7M 单元帽外降级 bag-diff 保界）+ TUI (+0 -0)
   形态钉测。
4. **lazy 挂卡错归因**：倒序首张 read 卡即挂，同回合多 read 即把 Loaded 行
   钉到其他模块的卡。修复=`attach_lazy_notice_to_read_card` 改目录匹配
   （read 目标须在被加载模块目录内，`starts_with` 目录语义拒前缀近似名），
   无匹配降级独立 notice；错卡/近似名两臂钉测。
5. **超时常量双源**：120/600 字面量在 config（secs）与 core（Duration）各存
   一份无等值钉。修复=core 两常量改 `shadow_config::*_EXEC_TIMEOUT_SECS`
   const 派生（编译期单源，core→config 无环）+ 结构守卫
   `test_guard_exec_timeout_single_sourced` 扫生产源码字面量（测试模块豁免，
   分隔法同 shadow-cli 守卫）。
6. **编排层名字符串特判**：`orchestrator` 里 `name.eq("bash")` 特判读超时
   参数。修复=`ToolDefinition` 新增 `outer_timeout_arg: Option<&'static str>`
   声明键（bash=Some("timeout")，其余 None），orchestrator 改声明式读取；
   第二个带 per-call 超时的工具零编排层改动。结构守卫
   `test_guard_outer_timeout_key_declared_not_name_matched` 扫
   `.name`+`eq(` 回归并钉 bash 声明值。
   （纠偏记录：初次实现带 builder 方法 `with_outer_timeout_arg`，触发
   zero-production-caller 守卫假阳性——守卫按首个 `#[cfg(test)]` 分隔剥离，
   bash 定义点在其后。按守卫诚实原则改字段直赋消假阳性，未 allowlist 绕过。）

- 测试 +7：core（line_diff_counts 族/降级臂/端到端 (+1 -1)/两守卫）、
  TUI（(+0 -0) 钉/错卡两臂）、cli（context 超时直跑）。
- 合约原地修订：006（单源+声明式决策段+两守卫场景）、141（预算同源决策
  +场景）、151/172（挂卡目录匹配措辞）；lint 全 100% 零 issue，lifecycle
  006=12:12、141=18:18、151=15:15、172=22:22 全 pass 零 skip。
- 终态：workspace 1792 passed 零失败；clippy --workspace --all-targets 零
  警告；fmt 通过。
- 流程纠偏：修复 006 新决策的 coverage 警告时曾先加 lint-ack 豁免，用户
  质疑后撤回，改补两守卫场景 + 真实结构守卫测试举证。

### 2026-09-07 Round 3 启动速度排查（Phase 1 根因取证，systematic-debugging）

**用户反馈**：shadow 启动变慢，难以接受。参考指示：最新版 codex 对启动速度做了优化（已通过
proxychains4 拉取 origin/main 至 121f91fd，2026-09-07）。

**实测启动时间线（release ee42c04，tmux 220x50，❯ 提示符=可交互）**：

| 场景 | 启动到可交互 |
| --- | --- |
| A：完整配置（docs-rs + context7 双 npx MCP） | **4.7~4.8s**（两次复测 4.80/4.69） |
| B：干净 HOME 无 MCP | **0.49s** |
| resume 432K 会话 | 4.99s（MCP 阻塞不分冷热） |
| resume 368K/213 行会话 | 4.88s |

**结论：MCP 接线独占 ~4.2s（88%）；非 MCP 启动路径 0.49s（二进制加载 6ms + 键盘探测
≤100ms 有界 + 配置/装配 ~0.4s）本身健康。**

**根因链（三因子叠加，全部实证）**：

1. **串行接线**（wiring.rs:256 `wire_mcp_servers_with_reports` 的 for-await）：server 2
   等 server 1 完整握手（spawn+initialize+list_tools）才启动。2×npx 成本相加。
2. **接线在首帧之前**（interactive.rs build_agent:338 → run_tui 之后才有 TerminalGuard/
   首帧）：MCP 冷启动整体阻塞终端出现。
3. **npx 固有慢**：`npx -y pkg@latest` 单次 2.0~3.1s（@latest 强制 registry 网络检查，
   波动可至 6.8s）；用户配置 `connect_timeout_secs = 120`——网络差时串行双 npx 可拖
   至 10s+，即「难以接受」的体感来源。
   （裸 node 启动仅 34ms；慢的是 npx 解析层，非 node 本身。）

**codex 最新启动优化机制（已读源码取证）**：

- `tool_catalog.rs` `capture_binding_with_metadata`：`join_all` 并发连接全部 server；
- required/optional 分级：required 阻塞等完；optional 给 1s grace
  （`mcp_optional_startup_grace_ms` 可配，#41199）超时 omit 后台续连；
- `tool_catalog_cache_context`：跨会话工具目录缓存，`has_cached_tools()` 命中即先行；
- TUI 先行系列（#38639/#38641/#38642）：provisional composer 启动期即可编辑，
  session 初始化后台化；probe 读有界（时间+字节）。

**shadow 侧修复可行性锚点（已核实）**：

- `ToolRegistry` 目前 `Arc<ToolRegistry>` + `&mut self` register（无内建可变性）；
  `.get()` 调用面 13 处（生产 ~5 处）。
- 迟到工具集更新通道已存在：`schema_memo: Arc<RwLock<Option<Vec<u8>>>>` +
  `toolset_changed_rebuild`（合约 062，先例=159 AGENTS.md 热重载 run.rs:6312 同形）。
- 系统提示词含 `{{TOOLS}}` 展区 → 迟到注册后必须 rebuild prompt（该函数即为此设计）。
- 键盘探测 100ms 有界，非瓶颈，不动。

**Round 3 用户定夺（2026-09-07）**：
- 并发上限：限流 4 固定（Semaphore，不加配置键）；用户质疑 CPU 飙升经实证支持
  （10 并发 97% vs 限流4 66% vs 串行 41%/最慢）。
- 入口分层：仅 interactive 后台化（首帧不等 MCP）；run/rpc/serve 保持 await 全就绪
  （一次性执行模式工具必须先于首请求），自动吃并发化收益（串行和→max）。
- dormant/目录缓存不建（用户问询后定）：012/161 从未建过非架构禁止；限流已解 CPU、
  迟到注册已解可用性；进程级缓存对 shadow 一会话一进程模型恒空，daemon 化再立项。
- npx @latest 文档建议：采纳（shadow.toml.example MCP 段注释 + 字节镜像守卫同步）。

**codex 深读补充（connection_manager.rs:630-680 / tool_catalog_cache.rs / rmcp_client.rs:91）**：
- 非 dormant server 全部 join_set.spawn（无并发上限），dormant 才 tokio::spawn 延后；
  构造函数立即返回不阻塞调用方；后台任务逐 server 渐进发 McpStartupUpdateEvent。
- DEFAULT_STARTUP_TIMEOUT=30s（shadow 用户配 120s）。
- 目标架构（合约 186）：事件循环新增 wiring_rx 臂——后台任务只做握手（Semaphore(4)
  并发），注册/prompt 重建/timeline 提示在事件循环臂内做（守「TUI 只渲染不决策」与
  &mut agent 归属）；注册序=声明序（005 schema 字节序/183 报告序不变）；
  toolset_changed_rebuild(&self) 已可从共享路径调用；ToolRegistry 需内建可变性
  （RwLock 化，get() 改返回 Option<Arc<dyn Tool>>，13 处调用面随迁）。

**合约 186 实现要点（2026-09-07）**：
- `tokio::select!` 的臂 future 表达式每轮 select 都会重新构造（precondition 只 gate poll 不 gate
  构造）——臂内 `.expect()` 在资源被消费后必 panic；安全形态 = async 块内 match None→pending，
  且获胜臂体内立即清空资源槽（`outcomes = None`），payload 经枚举变体传出。
- `tokio::JoinHandle` 完成后再次 poll 会 panic（`JoinHandle polled after completion`，tokio 1.53
  debug 断言）——select! 多臂轮转下「别的臂先就绪→下一轮重新 poll 已完成 JoinHandle」是真实触达
  路径，tmux 实机才暴露（单测都是臂立即获胜的形状，复现形状≠生产形状又一例）。
- `env!("CARGO_BIN_EXE_*")` 只在集成测试目标可用，lib 内联测试引用编译失败——lib 内测试用
  内嵌 TcpListener HTTP mock 替代（3 交换：initialize/initialized 通知 POST/tools/list，逐请求
  echo id）。
- HTTP MCP 传输的 notifications/initialized 是独立 POST 新连接——mock 轮次数必须算上它，
  少一轮表现为 `sending notifications/initialized failed: Connection refused`。
- 结构守卫子串匹配的误命中：`PromptLayers {` 会命中 `SessionPromptLayers {`（160 单通道守卫
  4≠1 假红）——守卫钉全限定形态 `prompt::PromptLayers {`。
