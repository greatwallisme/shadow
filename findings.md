# Findings（研究/发现记录）

## M1 R4 已决 findings（来自 memory + specs）

最高危（跨 finder 双确认 + verifier 实证）：
- **permissions.mode 洞**：运行时唯一被消费的 auto-approve 开关 `permissions.mode` 不在安全键白名单；`permissions.automode` 是零消费死键；`with_project_trust` 零生产调用者 → 不可信项目可配置全局免审批。
- **execpolicy 首 token 元字符绕过**：SAFE_PATTERNS 只匹首动词无尾锚 → `echo hi; rm -rf /`、`git status\nrm -rf /`、`ls -la | sudo dd`、`find . -delete`、`git diff --output=` 全 Allow。

## TUI界面设计人机效果非常差
- 思考内容与工具执行被分割成上下两部分，与codex/pi/claaude code等的布局完全不同，根本无法反应真正的思考、执行工具的顺序，我严重怀疑你是随便设计的这个TUI界面，你根本不懂人机工效，这个界面简直是难用无比，是我见过的最难用的界面
- 思考内容没有流式输出，与codex/pi/claaude code等的效果完全不同，要等思考结束后才会显示思考内容
- 工具执行没有显示结果，与codex/pi/claaude code等的效果完全不同，claude code会根据工具输出的内容量大全部渲染显示或部分显示
- 状态栏中输入token处的数值一直为0，根本没有正确显示，输出token的数值也变化不及时，应该与其它内容同步流式变化，显示输入和输出token的数值是绝对大小还是以k为为单位的？
- prompt用拼音输入法输入中文单词时，只会显示第一个字，等下一次输入结束后或者向左移动光标，上一次输入的单词中剩余的字才会在输入栏显示出来
- 输入栏中在已输入内容中无法移动输入光标
- ask模式下，需要用户许可进行相关操作（Permission ask requested）时根本看不到该过程，只有最后失败的结果
- 信息冗余：在TUI顶部和状态栏都显示当前的模型，只需要保留一处，建议保留状态栏中的模型信息，TUI顶部的
- 状态栏 ctx 数值一直显示为0%, 你要仔细检查是否有问题

## session记录相关问题
- 以.shadow/sessions/01a02e4e-12dc-7fd2-9a09-9f0d56524567.jsonl和.shadow/sessions/01a02e4d-7e16-7fb3-92ae-b981d8c0a5dc.jsonl为例，一次思考内容需要为一行，现在是每次收到的delta内容都被保存成一行，这导致seesion 日志中行数会达到一个天文数字
- 保存内容的颗粒度不够，需要再重新仔细设计，其中有一项可以做的内容就是每项的token消耗情况（输入、输出、命中缓存的token数目），其它的类似项目你要仔细思考，要是session日志具备能保留详细的信息，但也要有很好的可读性

# 相关工具
- web_search和web_fetech还没有实现
- grep会依赖系统的grep，最好内置ripgrep，这与就可以无需依赖系统环境

## 记忆和system_prompt
- 用户级，项目级，模块级的AGENTS.md是否能自动加载
- 通过autodream自动保存的项目的记忆文件如何加载消费
- shadow根本没有有内置默认的各种prompt，没有精细的prompt，agent根本无法可靠工作, 你有没有仔细参考学习pi/codex/claude code的prompt

## TUI界面新问题
- tui界面无法渲染Markdown表格
- ask模式下有些时候还是无法弹出Permission ask requested窗口，有的时候可以弹出，还是不稳定
- 为什么ask模式下Permission ask requested有超时设定，这个设计很不合理，如果开发者没有注意到，就会超时导致执行失败，你认真看过claude code/codex/pi的相关机制吗，还是你闭门造车编的
- 状态栏 cache的单位是什么，有没有像input, output, ctx那样有较高的可读性

## 连续运行稳定性
- agent经常工作一段时间就无故停掉，用户提示继续才会继续运行，这其中肯定你内部判断停止的逻辑有问题，不要甩锅ask模式的问题，因为停止时根本没有向用户请示相关步骤，agent loop是一个非常细致的工作，你放着那么多成熟的案例不参考，给我写了这么粗糙垃圾的半成品


## 实现中的发现（实时记录）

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
