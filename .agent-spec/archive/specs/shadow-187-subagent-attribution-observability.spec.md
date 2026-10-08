spec: task
name: "shadow-187-subagent-attribution-observability"
inherits: project
tags: [m5, subagent, observability, wire-v11, wire-v12, attribution, tui, stability, done]
  [m5, subagent, observability, wire-v11, wire-v12, attribution, tui, stability]
depends: [shadow-148-m4-subagent-boundary-inheritance, shadow-113-m3-subagent-tool-only-result-reachability]
estimate: 2d
satisfies: [REQ-SHADOW-015]
---
## 意图

subagent 归因与可观测根治：子代理事件从「位置推断」升级为「字段级归因」（`Event.origin` 附加字段），子事件从「批后 drain」升级为「逐事件 live 转发」，子代理从「运行中零可见」升级为「live 进度行（耗时/当前动作/tokens）」。同时补齐深度守卫与子代理前缀指纹，使单父 JSONL 即可完整重建任意子代理时间线——CC 需 glob 独立 sidechain 文件、codex 需专职 trace reducer 才能完成的事，shadow 一个文件完成。

> 2026-09-22 交叉修订注（9504392 清偿轮）：live 行/Done 行/notice 的耗时数字脸统一
> 收敛到 `format_duration_ms` 单源（≥1000ms 一位小数秒、<1000ms 毫秒整数）——亚秒
> 从 `0.4s` 变 `400ms`，行形状（`· elapsed · 动作 · tokens` / `Done · duration · …`）
> 不变；量纲单一来源，一个数量不再有两种写法。

## 已定决策

- `Event` 增附加字段 `origin: Option<Origin>`；`Origin::Subagent { subagent_id, agent_name, depth }`；序列化缺省 `None` 不落键，v1..=v11 文件互读不变（wire 升 v11，additive，同 v10 hook_context_injected 形态；origin 是 Event 字段不归 min_session_version omit 通道管，additive 于所有版本行、无 writer 版本约束，187-F18 如实定案）
- `CURRENT_SESSION_VERSION` 10 → 11；`shadow-contract` 版本登记 v11（additive on EVENT lines only，header identity）
- 187-F23 根修（2026-09-09 用户定夺）：`SubagentUsage` kind 删除 kind 内 `subagent_id` / `agent_name`——归因统一走 envelope `origin` 单源（TUI/audit 同一面），kind 只留计量字段；`min_session_version(SubagentUsage)` 11 → 12（v11 头降级 omit usage 行=既有降级纪律的有界可观测损失；v11 存量行新 reader 可读——Event 无 deny_unknown_fields，删除键反序列化为忽略的未知字段，归因回退 origin）；`CURRENT_SESSION_VERSION` 11 → 12；`shadow-contract` 版本登记 v12（identity 步骤，header 不变）
- **废除 drain 时的 `event.turn_id = turn_id` 覆写**（crates/shadow-core/src/agent/mod.rs:3024-3034）：子事件保留 subagent_id 作 turn_id，归因字段化后位置推断退化为冗余校验
- live 转发：`SubagentRuntime` 每 spawn 持 `mpsc::Sender<Event>`，子循环事件产出即 send；父循环转发 `emit_event` 统一分配 seq；`drain_events` 保留为中断兜底收割
- 落盘策略=摘要落盘：入盘 `SubagentStart`（含 fingerprint/depth）/ `SubagentStop` / `SubagentUsage`；子 TextDelta/ToolCall/ToolResult 流 **TUI live-only 不入盘**
- `SubagentUsage { prompt_cache_hit_tokens, prompt_cache_miss_tokens, completion_tokens, rounds, duration_ms }` 新事件 kind，min_session_version = 12（187-F23 修订：归因字段删除，统一走 origin；原 v11 形态含 kind 内 subagent_id/agent_name 与 origin 重复编码，两份可不一致且无守卫）
- [2026-09-27 评审备案 Obs2] usage 行不可跨 depth 相加：父回合聚合面（`aggregate_usage`）
  对子 events 里**所有** `TurnUsage` 帧求和，孙代帧随子 events 一并计入——子的
  `SubagentUsage` 天然含孙代 token，孙代又自发表一条自己的 `SubagentUsage`。这是
  设计文档 D6「孙代事件计入父回合聚合预算面」的既定方向，非缺陷；但审计/计费面
  若按行求和会把同一 token 计到两个 depth 上重复计数。定案：`SubagentUsage` 行的
  语义是「该 subagent_id 名下完整子树的总消耗」，跨 depth 求和禁绝，只按单一
  depth（通常 depth 1）取行
- 深度守卫：`SubagentSpec.max_depth` 默认 1（[2026-09-25 用户定夺] 孙代理退役为**默认不可达**：
  原默认 2 允许一层孙代，评审 AG-2 实证 relay 覆写孙代身份产生假生命周期，且单层委派已满足
  现有消费面；深度机制（穿参/`child_may_spawn`/`with_max_depth`/wire `depth` 字段/TUI 显示）
  与 config 键**保留为休眠面**，显式 override 可复活——下述机制场景按 override 钉定）；
  `depth+1 > max_depth` 时子注册表过滤 `task` 工具（结构性过滤，非报错；与 CC 公开版结构性深度 1 同形，codex 为显式报错）
- [2026-09-25 评审修订 AG-2/AG-7] live relay 归因与账本语义归真：(a) relay 仅对
  `origin.is_none()` 的子自有记录贴子身份（对齐 `attribute_tail` 既有孙代保真规则——
  孙代记录保留自身 origin/turn_id，原无条件覆写在 override 复活嵌套时把孙代 usage/stop
  贴成子身份产生假生命周期）；(b) live 去重账本与 drain 面改**插入即判**语义并按 spawn
  生命周期清理（投递面实为三个：relay / harvest re-offer / drain，原 remove-on-match
  使 drain 重复投递已发记录，父事件流与会话 JSONL 双行）；(c) 去重键 = 记录身份
  指纹 `subagent_record_key`（shadow-protocol 单源：`fnv1a(subagent_id + ts 纳秒 +
  kind 全量序列化)`；[2026-09-26 评审归真] 原修订文本误写为
  `(subagent_id, renumber 后 seq)` 与实现互斥——`seq` 不可入键：relay 面见子回合
  每回合重置序，harvest 面 per-spawn 重编号，两空间不同，seq 键即重蹈 187-F20；
  213 的裸 ts 键不唯一缺陷由「ts+payload 全量入指纹」收口。已接受余量：同刻度 +
  同 kind 载荷的两条记录不可分辨、按设计判重吞并（生产打点单时钟 emit 序，
  realistic 碰撞面见 protocol `subagent_record_key` doc）；relay 游标改严格 `<`
  并配任务级身份键集合——同 ts 对整批转发、已转发记录不再逐 tick 重发）
- 前缀指纹：同名 agent 的子**实际组合前缀**（baseline + agent 定义正文经 `compose_system_prompt` 单源组装 + 声明序 allow/deny 交集工具表）FNV-1a 哈希（shadow-protocol hashing 单源），写入 `SubagentStart.fingerprint`；指纹材料与子首回合前缀字节同源（cannot-disagree 由组装单源结构成立）；会话内同名 agent 指纹漂移发新 wire kind `SubagentCacheGuard`（min_session_version=11，警告性记录不阻断；基线锚定=首个同名 spawn，后续同名与基线比较，非最后写者赢）
- [187 追溯钉 2026-09-22，agents 审计 AG-10] 187-F11=子代理身份层入指纹材料与前缀组合（review fix 时未在 spec 侧留钉，代码注释 8 处引用该编号成断链，本行补钉）；agents 审计 AG-1 定案后身份层语义=contract 018 的 `initialPrompt`，缺省时用定义正文顶上（018 修订 2026-09-22），指纹骑乘不变
- TUI live 行：`task` 工具块运行期为每 agent 一行 `agent_name (desc) · elapsed · 最近动作 · tokens`；完成折叠 `Done · duration · N tools · tokens · ok`；live 事件使该块 BlockHeight invalidate（复用 185 缓存失效机制）
- `SubagentStart` 字段扩展：增 `depth`、`fingerprint`（旧字段 agent_name/subagent_id 不变，additive）
- 取消传播：父回合中断 abort 全部子任务；子 Cancelled → `SubagentStop{ok:false}`；中断时 `drain_events` 兜底收割已产出事件
- per-subagent tokens 上屏：live 行与 Done 行显示累计 tokens（来自子回合 TurnUsage 聚合）

## 边界

### 允许修改
- crates/shadow-protocol/src/event.rs
- crates/shadow-protocol/src/lib.rs
- crates/shadow-protocol/src/session.rs
- crates/shadow-core/src/subagent/**
- crates/shadow-core/src/agent/mod.rs（drain 点与 live 转发接线）
- crates/shadow-core/src/tools/mod.rs（SubagentRunner trait 扩展）
- crates/shadow-tui/src/render/**
- crates/shadow-cli/src/interactive.rs（live 面接线：渲染消费 vs 落盘面分流）
- crates/shadow-contract/src/versioning.rs
- crates/shadow-contract/src/migration.rs
- crates/shadow-audit/src/**（usage 投影增补）
- specs/knowledge 同步（req-shadow-015 场景增补）

### 禁止做
- 不引入子代理独立 JSONL 文件（归因字段化后无必要）
- 不把子代理逐 delta 进度写入会话 JSONL（live-only）
- 不改变结果预算 RESULT_TOKEN_CAP=1000 语义
- 不绕过 restricted permission / boundary inheritance（148 语义不变）
- 不修改父回合工具编排分段逻辑（188 职责）
- 不做跨 spawn 的子代理 resume/pool
- 不引入进度轮询 API（live 通道是推不是拉）

## 完成条件

### Rule: origin-attribution — 字段级归因

场景: 交错流中按 origin 重建单子代理时间线（critical）
  标签: critical
  测试:
    过滤: test_origin_attribution_parallel_interleave
    层级: 单元
  假设 两个子代理并发运行且事件交错进入父流（[2026-09-27 复审 F-4] 并发前提
    由双到齐 rendezvous 门实测：两子都进 provider 才放行，串行扇出转红；
    两 origin 索引区间在父向量中交叉亦被断言）
  当 按 `origin.subagent_id` 过滤落盘 JSONL（[2026-09-27 复审 F-8] 归真：
    测试现真实经 `SessionStore.append_batch` 落盘并 resume 回读，此前仅内存
    向量断言，写路 origin 序列化回归不可测）
  那么 每个子代理可独立重建 start ts / 落盘事件序列 / stop ts / 时长，且互不串线
    （落盘面=每 origin 恰 start/usage/stop 三行摘要且 origin 归因完整）

场景: 子事件 turn_id 保留 subagent_id
  测试:
    过滤: test_subagent_events_keep_own_turn_id
    层级: 单元
  假设 子代理运行产出 TextDelta 与 ToolCall 事件
  当 父循环转发这些事件
  那么 事件 `turn_id` 等于该子代理 `subagent_id` 且 `origin.subagent_id` 同值

场景: 旧会话文件零迁移可读
  测试:
    过滤: test_v10_session_reads_unchanged
    层级: 集成
  假设 存在 v10 头会话 JSONL（无 origin 键）
  当 以 v11 读取器加载
  那么 全部事件 `origin` 为 None 且内容逐字节不变

场景: v11 写入旧头文件降级
  测试:
    过滤: test_v11_events_downgrade_to_v10_header
    层级: 单元
  假设 目标会话头版本为 v10
  当 写入携带 origin / SubagentUsage 的事件
  那么 `consolidate_deltas_for_version` 按 `min_session_version` 单源 omit，旧读取器不 Corrupt

场景: v12 写入 v11 头 omit usage 行
  测试:
    过滤: test_v12_usage_omitted_into_v11_header
    层级: 单元
  假设 目标会话头版本为 v11
  当 写入 v12 形态的 SubagentUsage 与 SubagentCacheGuard
  那么 usage 行被 omit（v11 读取器会对新形态 Corrupt）而 cache_guard 行保留

场景: v11 存量 usage 行 v12 读取器零损失可读
  测试:
    过滤: test_v11_usage_line_with_legacy_keys_reads_on_v12_reader
    层级: 单元
  假设 存在携带 kind 内 subagent_id/agent_name 的 v11 usage 行
  当 以 v12 读取器反序列化
  那么 未知键被忽略、计量字段完整、归因回退 origin 单源

场景: 归因覆写废除守卫
  测试:
    过滤: test_drain_no_longer_overwrites_turn_id
    层级: 单元
  假设 父循环在 task 完成后走兜底 drain
  当 drain 返回的事件被发射
  那么 任何事件的 turn_id 不被改写为父回合 id（守卫断言覆盖）

### Rule: live-forward — live 转发与中断收割

场景: 子事件逐条实时转发
  测试:
    过滤: test_subagent_events_forwarded_live
    层级: 单元
  假设 子代理流式产出 3 个 TextDelta
  当 子循环尚未结束时父事件流已可观测
  那么 3 个事件在 SubagentStop 之前逐条到达（非批后一次性）

场景: 父中断收割子已产出事件
  测试:
    过滤: test_interrupt_harvests_partial_subagent_events
    层级: 单元
  假设 子代理运行中被父回合中断
  当 父循环收割
  那么 已产出子事件落盘且 SubagentStop{ok:false} 存在

场景: seq 全局序不因 live 通道破坏
  测试:
    过滤: test_drained_subagent_events_seq_contiguous
    层级: 集成
  假设 live 转发与父自身事件并发产生
  当 全回合事件落盘
  那么 seq 连续无重复（沿用 6169 既有断言形态）

场景: 子崩溃不阻断父回合
  测试:
    过滤: test_subagent_panic_isolated
    层级: 单元
  假设 子循环任务 panic
  当 父循环回收
  那么 父回合继续且该子结果为 Failed 文本

场景: relay 保真孙代身份（override 嵌套下）
  测试:
    过滤: test_relay_preserves_grandchild_origin
    层级: 单元
  假设 显式 override max_depth=2 且孙代理记录流经子代理 live relay
  当 父循环接收转发
  那么 孙代理记录保留自身 origin 与 turn_id，子身份不覆写（[2026-09-25 AG-2a]
    原无条件覆写把孙代 usage/stop 贴成子身份，父流出现假生命周期）

场景: 子记录跨三投递面恰一次
  测试:
    过滤: test_child_records_delivered_exactly_once
    层级: 单元
  假设 live relay、回合末 harvest re-offer 与兜底 drain 三面同持一份子记录
    （含 relay 窗口内外的记录混合）
  当 父 run_turn 事件向量收敛
  那么 每条子记录按 `subagent_record_key` 记录身份指纹恰投递一次，无重复行
    （[2026-09-25 AG-2b/AG-7] 原账本 remove-on-match 使 drain 重发已投递记录，
    且 ts 键同 ts 互吞；改插入即判+按 spawn 清理+身份指纹键；
    [2026-09-26 评审归真] 键表述原误写 `(subagent_id, seq)`，与 protocol 实现
    互斥，随指纹键归真）

### Rule: usage — per-subagent 用量

场景: stop 时发射 SubagentUsage
  测试:
    过滤: test_subagent_usage_event_emitted
    层级: 单元
  假设 子代理运行 2 回合消耗 tokens
  当 SubagentStop 发射
  那么 同 turn_id 跟随 SubagentUsage 且四类 token 计数与 turns=2 一致

场景: usage 计入审计投影
  测试:
    过滤: test_subagent_usage_in_audit_projection
    层级: 集成
  假设 会话含 SubagentUsage 事件
  当 跑审计投影
  那么 usage 记录出现在审计面且 subagent_id 归因保留

场景: 摘要落盘与 delta 排除（file-output）
  测试:
    过滤: test_session_log_summary_only
    层级: 单元
  假设 一个产出 100 个子 TextDelta 的子代理完成
  当 检查落盘会话 JSONL
  那么 文件含该子的 SubagentStart/SubagentStop/SubagentUsage 各一行且不含任何子 TextDelta 行

### Rule: tui-live-row — TUI live 进度行

场景: 运行中显示耗时与当前动作
  测试:
    过滤: test_tui_subagent_live_row
    层级: 单元
  假设 子代理运行 12 秒且最近动作为 grep
  当 TUI 渲染 task 工具块
  那么 行内容含 `grep` 与 elapsed 计时且随 live 事件刷新

场景: 完成折叠为 Done 行
  测试:
    过滤: test_tui_subagent_done_fold
    层级: 单元
  假设 子代理完成
  当 渲染收尾帧
  那么 行折叠为 Done 形态且含 duration 与 tokens

场景: live 刷新不回退 185 CPU 红线
  测试:
    过滤: test_long_session_streaming_cpu_bounded
    层级: 集成
  假设 400-turn 历史下子代理 live 事件高频到达（task 卡即普通 Tool 块，同一 185 视口路径）
  当 TUI 渲染 12 秒窗口
  那么 单核 CPU 口径不高于 5%（185 同口径复测）

场景: golden 逐字节不回退
  测试:
    过滤: test_tool_cards_render_inside_timeline
    层级: 单元
  假设 会话无 subagent 活动（subagent_rows 为空 -> 行族零变化）
  当 渲染全流程
  那么 现有 golden 基线逐字节不变

### Rule: depth-guard — 深度守卫

场景: 默认上限 1 子代理 task 结构性过滤
  测试:
    过滤: test_depth_one_filters_task
    层级: 单元
  假设 默认配置 max_depth=1
  当 子代理（depth=1）注册表构建
  那么 `task` 工具不可见且子代理不可 spawn 孙代（[2026-09-25] 孙代理默认不可达）

场景: 显式 override 2 允许一层孙代（机制钉定）
  测试:
    过滤: test_depth_two_allows_grandchild
    层级: 单元
  假设 显式 override max_depth=2（[2026-09-25] 默认改 1，机制与 config 键保留）
  当 子代理（depth=1）spawn 孙代理
  那么 孙代理（depth=2）成功启动且 spawn 记录 depth=2

场景: 曾孙代被结构性过滤
  测试:
    过滤: test_depth_three_filtered
    层级: 单元
  假设 显式 override max_depth=2 下孙代理（depth=2）尝试 spawn
  当 子注册表构建
  那么 `task` 工具不可见且 spawn 返回 unknown agent 类错误

场景: depth 进审计链
  测试:
    过滤: test_spawn_records_depth_in_audit
    层级: 集成
  假设 显式 override max_depth=2 下三层 spawn 链（0→1→2）
  当 查审计投影
  那么 每层 SubagentStart 携带递增 depth 可完整重建树

### Rule: fingerprint — 子代理前缀指纹

场景: 同名 agent 同会话指纹稳定
  测试:
    过滤: test_fingerprint_stable_same_session
    层级: 单元
  假设 同会话两次 spawn 同名 agent（spec 与工具表不变）
  当 比较两次 SubagentStart.fingerprint
  那么 两值相等（首回合前缀字节稳定的可验证形态）

场景: 组合前缀变化触发漂移告警
  测试:
    过滤: test_fingerprint_drift_warns
    层级: 单元
  假设 同名 agent 的组合前缀在两次 spawn 之间变化（spec.system_prompt 变体 / 会话中途注册 MCP 工具进同一 registry）
  当 第二次 spawn
  那么 发射 `subagent_cache_guard` kind 警告事件且 spawn 不阻断

场景: 指纹材料为子实际组合前缀
  测试:
    过滤: test_fingerprint_material_is_child_composed_prefix
    层级: 单元
  假设 spec 带 system_prompt 定义（baseline + 定义正文经 compose_system_prompt 单源组装）与 allow/deny 工具交集
  当 spawn 并核对指纹材料
  那么 指纹 = fnv1a(子实际组合前缀)——材料与子首回合前缀同源，覆盖 spec.allow 交集与定义正文，非父注册表全量

场景: 不同 agent 指纹不同
  测试:
    过滤: test_fingerprint_differs_across_agents
    层级: 单元
  假设 两个不同定义的 agent
  当 各 spawn 一次
  那么 fingerprint 互异

## 排除范围

- 并行扇出与并发闸（合约 188 职责，本轮串行语义不变）
- 子代理独立会话文件 / resume / pool
- 子代理间直接通信（仅经父中转）
- 加密 inter-agent 消息（codex v2 形态，无此需求）
- 跨 spawn KV 复用量化基准（四维验收走指纹稳定 + 命中率既有指标）
