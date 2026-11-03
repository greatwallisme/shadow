# shadow-core — agent 主循环、缓存纪律与工具编排

UI-free 状态机（002/005/006）：TUI、headless CLI、remote control、SDK 都是它的投影；workspace 最大的领域 crate。

## 模块（HLD §1.3）

- `agent/` — 主循环 + 控制平面（002）：`AgentLoop` Facade 在 mod.rs（struct + 构造/查询/控制生命周期 +
  ScriptedProvider 等 test fixture）；五个职责面文件按 C1/C2 拆解挂同一类型的跨文件 impl：
  `events.rs`（事件投影/提交单一发射锚 + `EventPlane` 组件，149/155/176/213：
  镜像、open-delta 折叠、tap、live 总线、控制面队列、去重账本与 debug seq 八项由
  一个私有字段持有，只有 `emit` / `re_baseline` / `drain_pending` 三个写面）、
  `hooks.rs`（hook 派发 + `HookEngine` / `HookPlane` 组件，163/184/228/229：
  runner 槽、诊断 trail 与失败队列、pre/post 工具入参捕获池、待发提示文本与
  展开门五件状态收在一个私有 `hook_plane`，捕获/重放只在平面内配对）、
  `compaction.rs`（回合压缩驱动 + breaker，027/102）、`turn.rs`（回合状态机 + wire 请求构建，002/091/095）、
  `CancelFlag` 组件（mod.rs，048/153 cancel/epoch 私有化）
- `agent/planes/` — `AgentLoop` 的六簇状态平面（B14，opt-core-agent §3）：`Deps`（provider/registry/
  orchestrator/context/clock）、`PrefixState`（message store + 前缀 manager + 工具表 memo + 环境/日期
  两个 session-frozen memo；收集只经一次性闭包，重采集只有 contract 230 `/cd` 一个入口，整库替换只有
  `replace_store` 一处）、`BudgetState`（turn/compact 计数器 + 请求 memo + 缓存诊断 + 两个实时快照）、
  `TurnPolicy`（回合时限 + 恢复臂与三个一次性门 + 重试阶梯 + stop hook 压制闩）、`Reminders`（dream
  通知队列 + lazy 指令 tracker + 提醒开关 + 注入上限门组）、`CompactionState`（压缩输入 + head 边界与
  计价锚 + 对话节点 + collapse 面 + breaker 与 live 旗标）。`AgentLoop` 因此只剩 10 个字段：
  每簇一个平面、事件/`hook_plane` 两个既有平面，加 `cancel` 与 `last_assistant_at`；
  平面字段全私有，只能经方法触达（`test_agent_loop_holds_one_field_per_plane` 钉住）
- `context/` — **前缀稳定纪律** + 预算（005）：latch（system prompt / tools / model / flag 集合）进入稳定前缀后禁止变异
- `toolkit/` + `builtin/` — 工具注册表 + 四层编排（006）与工具实现（含 image 输入）；
  glob 遍历与 grep 同语义（218：ignore walker + globset，gitignore/hidden 剪枝、
  字面路径直查）；工具起跑有 wire 事件（219：`tool_call_started` + `tool_result.duration_ms`，
  起跑点=segment permit 后 / barrier 前，计时不含排队）；挂起门三族同纪律
  （`ParkSlot`：陈旧替换即拒、解析者亡即拒）——`ParkQuestionGate`（189）、
  `DialogApprovalGate`（153 TUI）、`ParkApprovalGate`（231 serve，全回退臂=Deny，
  153「绝不静默放行」红线）；steer 注入点在**下一次 provider 请求前**
  （`queued_prompts`，224——单请求回合无注入点）
- `subagent/` — 子代理（026）：继承父会话 sandbox 配置与 limits（148 边界）
- `compaction/` — 压缩（027/178）：压缩作为一 turn 处理，压缩前后前缀不可混
- `diagnostics/` — 缓存诊断（020）：`run_ci_guard` 跨轮 wire-prefix 字节稳定，`STEADY_STATE_THRESHOLD = 0.99`；
  接线面=仓内 e2e 判别测试 `test_ci_guard_wired_to_real_transcript`（真三回合会话经
  `TranscriptCaptureProvider` 逐轮捕获冻结前缀字节灌 `CiFixture`，2026-10-06 批4b
  DIAG-2 定夺 a）；`.github` workflow 门禁自动化归 spec 库迁移 M5，本仓现无 workflow
- `memory/` — 记忆召回注入 + 回合末自动提取/自动 dream + 退出 drain（160/180，
  2026-09-23 修订；2026-10-16 工具表 parity+活动日志修订）：读写同走
  `shadow_memory::MemoryStore`；触发形状=每用户请求完成（CC Stop 真形，含工具回合）
  + ≥3 词 prose 门 + 直写跳过门；回合末 dream 尝试臂（默认开；门=4h/2 会话/10min
  节流，`DreamTrigger::turn_end`）与提取臂同点 fire-and-forget；**子代理工具表=
  父表字节镜像**（`restricted_child_registry` 全表注册——裁剪会在请求 tools 段打断
  provider 前缀缓存使 fork 冷预填全会话，2026-10-16 定案），受限面在执行层：
  read/grep/glob/只读 bash 管线/rm 限 store .md（`child_shell.rs` 校验器）+
  write/edit 限 store，表内其余工具经 `ChildDeniedTool` 拒绝；dream 数据源=
  `activity_log.rs` 投影的紧凑活动日志（store `logs/YYYY/MM/*.md`，`>`/`<`/`.`
  行前缀+会话头，seq 游标增量，投影降级带诊断回落 transcripts）；
  settle 双面共享 `settle_core` 单源——dream 面（180）规范化重写文件（unparsable
  诊断携带真实解析原因，200 字帽防模型原行回灌用户面），提取面 `extraction_settle`
  索引单面不重写文件（重写即清用户字节，钉死）；事件面=事件时序拆分（DreamStarted 先发）+ MemorySaved 横幅
- `memory/` 的 2026-11-02 修订（operator 报告「提取很慢、索引出错、从没整理过」）：
  dream 每回合用自身 turn clock 卡预算（`dream_pass` 里 `with_turn_timeout(remaining)`），
  外层 `timeout_at` 只剩背停兜底——此前 129 次记录里 117 次死在背停丢 future；
  节流锚改成持久文件 `.dream-attempt`（进程内时钟随会话清零，每个新会话重烧一次）；
  完成戳 `.consolidation-stamp` 只被「真的整合了」推进（超时且零写入不推进）；
  settle 的 `updated` 按内容比对、新增 `removed` 计数（旧形把每个已存在文件都报 updated）；
  活动日志每日 48KB 帽（裁最旧行并写 `digest truncated` 头）；dream 提示词给出合并/删除
  授权、4KiB 召回上限、120 文件目标，并说明索引条目由 `description` 重建（手改无效）
  （saved/improved）+ MemoryStaleReminder 下回合头 tail 注入（缓存前缀不变，
  wire v24）；门链 DebugTrace 探针（2C，--debug 可见）；召回注入体块头 stem 与
  正文同过卫生
- `prompt/` — 系统提示基线与 `compose_system_prompt` 单源拼装（158）：所有入口必经，输出字节稳定

## 已知设计语义：cache break 时 footer 命中率塌落为真实值（2026-10-14 定谳，推翻 09-21「不同步=有意设计」判决）

2026-10-14 用户明确推翻 09-21 的「footer hit 不随 break 刷新=有意设计」定性（原判的三层论证
被评为人机功效上不可接受：数字必须实事求是）。现行语义：

1. **信息滞后一个 API 调用（物理不可观测，维持）**：断裂发生在服务端，shadow 只能从下一次
   请求的 usage 帧感知（150 禁文本估算填充）。该回合生成中 footer 仍显上一回合值是唯一诚实
   显示；usage 一落地 ≤100ms 内换数（`publish_hit_rate_snapshot`，`agent/events.rs`）。
2. **破坏即折叠稳态窗（本修订核心）**：`CacheDiagnostics::record`
   （`crates/shadow-core/src/diagnostics/mod.rs`）在新回合触发 `detect_cache_break`
   （双门槛：跌幅 >5 个百分点且 ≥2000 hit tokens）时，**先捕获告警（保归因基线）再把窗口
   折叠到破坏行起的尾段**——发布的稳态率随即塌落为破缓存后的真实值，并随 re-warm 逐轮回升，
   不再被全历史累计稀释。每次破坏恰好告警一次（折叠后持续 miss 静默，塌落率承载实时信号）；
   `is_first`/`is_post_compact` 排除面不变（re-warm 轮照旧不告警）。
3. **resume 重放折叠形状**：`restore_cache_diagnostics`（`agent/mod.rs`）逐字重建后执行
   `fold_breaks`，恢复窗与实时会话折叠后形状一致——塌落率跨 resume 存续，已报告的破坏
   不重发（告警本体是持久化的 `CacheBreakAlert` 事件，时间线重放仍可见）。

09-21 旧判的「footer=会话级健康度指标（020 硬门禁 ≥99%）」语义由折叠窗继承：稳态下窗口
只含健康回合，读数仍 ≥99%；破坏即时可见即该健康度指标的诚实形态。

## 会话身份与收割链（REQ-SHADOW-042-CORE）

Bash 工具子进程（直连 `sh -c` 面）注入会话身份三键：`SHADOW_SESSION_ID` / `SHADOW_EFFORT`
（有值时，读共享 cell——`/effort` 翻转即时可见）/ `SHADOW_SUBAGENT=1`（子代理面 Bash，主
会话不导出该键）。`[hooks] session_env = true` 时每次执行**先按文件名排序 source**
`~/.shadow/session-env/<会话id>/` 下全部 `.sh`（目录经 `SHADOW_ENV_DIR` 传给子进程，前缀
内嵌零路径零引号风险；目录/文件缺失静默跳过），关闭时零 source；退出码语义零扰动。
`!` 直连面（`run_shell_direct`，141）不是工具面，不注入身份。沙箱执行面 v1 不注入
（边界面隔离，如实行档）。

## 边界（合约硬约束）

- 不 import TUI/CLI/server 任何类型；对外只暴露类型化事件流与控制命令
- 每个工具调用必须过权限管道（`shadow-execpolicy`）——含 subagent 与 SDK 入口（032 全入口同管道）
- 外部内容（工具输出/MCP/文件）进入模型上下文前必须经 `shadow-sanitize` 清洗与数据边界包裹（033）

## 验证

```bash
cargo test -p shadow-core                                    # 含内联 tests.rs（agent/compaction/subagent）
cargo clippy -p shadow-core --all-targets                    # 零警告
# 改本 crate 任何行为前：先在 specs/generated/shadow-core.spec.md 补场景，再改代码。
# 七步法见仓库根 AGENTS.md（合同先于代码；第 4 步失败只许修码，不许改场景）。
agent-spec lifecycle --code . specs/generated/shadow-core.spec.md   # 跨 crate 一律 --code .
```
