# shadow-core — agent 主循环、缓存纪律与工具编排

UI-free 状态机（002/005/006）：TUI、headless CLI、remote control、SDK 都是它的投影；workspace 最大的领域 crate。

## 模块（HLD §1.3）

- `agent/` — 主循环 + 控制平面（002）：`AgentLoop` Facade 在 mod.rs（struct + 构造/查询/控制生命周期 +
  ScriptedProvider 等 test fixture）；五个职责面文件按 C1/C2 拆解挂同一类型的跨文件 impl：
  `events.rs`（事件投影/提交单一发射锚，149/155/176）、`hooks.rs`（hook 派发 + `HookEngine` 组件，163/184）、
  `compaction.rs`（回合压缩驱动 + breaker，027/102）、`turn.rs`（回合状态机 + wire 请求构建，002/091/095）、
  `CancelFlag` 组件（mod.rs，048/153 cancel/epoch 私有化）
- `context/` — **前缀稳定纪律** + 预算（005）：latch（system prompt / tools / model / flag 集合）进入稳定前缀后禁止变异
- `tools/` + `tooling/` — 工具注册表 + 四层编排（006）与工具实现（含 image 输入）；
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
  2026-09-23 修订）：读写同走 `shadow_memory::MemoryStore`；触发形状=每用户请求
  完成（CC Stop 真形，含工具回合）+ ≥3 词 prose 门 + 直写跳过门；回合末 dream
  尝试臂（默认开；门=4h/2 会话/10min 节流，`DreamTrigger::turn_end`）与提取臂
  同点 fire-and-forget；子代理工具面=read/grep/glob/只读 bash 管线/rm 限
  store .md（`child_shell.rs` 校验器）+ write/edit 限 store；事件面=事件时序
  拆分（DreamStarted 先发）+ MemorySaved 横幅（saved/improved）+
  MemoryStaleReminder 下回合头 tail 注入（缓存前缀不变，wire v24）；门链
  DebugTrace 探针（2C，--debug 可见）；settle 双面共享 `settle_core` 单源——
  dream 面（180）规范化重写文件，提取面 `extraction_settle` 索引单面不重写
  文件（重写即清用户字节，钉死）；召回注入体块头 stem 与正文同过卫生
- `prompt/` — 系统提示基线与 `compose_system_prompt` 单源拼装（158）：所有入口必经，输出字节稳定

## 已知设计语义：cache break 时 footer 命中率不同步（2026-09-21 定性：有意设计，非 bug）

现象：缓存断裂发生后，TUI 状态栏 hit% 不随之变化/归零。三层原因，各有合约依据，勿当缺陷「修」：

1. **信息滞后一个 API 调用（物理不可观测）**：断裂发生在服务端，shadow 只能从下一次请求的
   usage 帧感知（SSE usage 帧仅流末一次；150 禁文本估算填充）。故断裂后正在生成的那个回合，
   footer 仍显示上一回合的命中率是唯一诚实的显示。usage 一落地，`publish_hit_rate_snapshot`
   （`crates/shadow-core/src/agent/events.rs:310`）即在 ≤100ms ticker 内换数，显示层无迟滞。
2. **footer 显示稳态累计窗比率，非最近一次调用比率（刻意）**：`steady_state_hit_rate`
   （`crates/shadow-core/src/diagnostics/mod.rs:196`）对全窗做 `hit/(hit+miss)` 累计，并排除
   `is_first` 与 `is_post_compact`。一次全 miss 断裂只稀释累计值不归零；压缩后 cold re-warm
   回合被 `mark_post_compact`（同文件 :177）整体排除，footer 数字完全不动
   （`crates/shadow-core/src/compaction/mod.rs:952` 注释：re-warm 的合法 hit 下降
   never reported as a break）。footer 是会话级健康度指标（硬门禁 ≥99%，020），不是
   最近一次调用指示灯。
3. **break 有独立通报面**：`detect_cache_break`（同文件 :221，双门槛：跌幅 >5 个百分点
   且 ≥2000 hit tokens）产出带归因的 `CacheBreakAlert`，呈现在 `/status` 面板
   （cause: server TTL / idle gap / model changed 等），不通过 footer 数字表达。

补充：resume 路径 `restore_cache_diagnostics`（`crates/shadow-core/src/agent/mod.rs:1074`）
重建窗口后强制重发布，footer 只读快照通道，跨 resume 无陈旧态。
**待定夺**：是否给 footer 提供 break 即时反馈（hit 段变色 / alert 标记）——候选显示增强，
触及 131/020/176，尚未立项；动手前先走机制对比 + 用户定夺。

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
agent-spec lifecycle --code . specs/capabilities/shadow-core.spec.md   # 跨 crate 一律 --code .
```
