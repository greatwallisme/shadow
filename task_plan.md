# Task Plan: shadow subagent 可观测性调研 + 机制方案设计

## Goal
原三问（TUI 显示 / 日志可追溯 / 三家对比）已闭环。
用户新指令升级：设计 subagent 机制方案，目标在**性能、稳定性、KV-cache 利用率、可观测**四维优于 CC/codex/pi；先方案与合约，后代码。

## Phases

### Phase 1: shadow 现状取证 — COMPLETE
- [x] 合约 026 / subagent runtime / protocol 事件 / TUI 渲染 / rollout 落盘
- **Status:** complete

### Phase 2: 三家参考取证 — COMPLETE
- [x] claude code（sidechain 文件/progress ephemeral 定性/后台优先）
- [x] codex（双代 multi-agent/rollout-trace reducer/深度守卫）
- [x] pi（无原生/子进程扩展/details 寄生通道）
- **Status:** complete

### Phase 3: 调研报告落盘 — COMPLETE
- [x] /root/project/shadow/doc/subagent-observability-research.md（证据行号齐）
- **Status:** complete

### Phase 4: 方案设计（四维超越） — COMPLETE
- [x] 三定夺收讫：①扇出纳入（187+188 双合约）②摘要落盘 ③并发4×深度2
- [x] 用户纠正落地：CC 公开版=结构性深度 1（工具清单无 Task），设计文档已修正
- [x] 设计文档 /root/project/shadow/doc/subagent-mechanism-design.md（D1-D10 机制清单）
- [x] 合约 187 起草：lint 100% 零警告，22 场景 6 Rule
- [x] 合约 188 起草：lint 100% 零警告（lint-ack 1 条有据豁免），16 场景 5 Rule
- [x] 依赖边验证：148/113→187→188+143 全部生效（graph DOT 实证）
- **Status:** complete

### Phase 5: 呈报 — COMPLETE
- [x] 对话一句话结论 + 文档绝对路径
- **Status:** complete

## Key Facts（本轮新增）
| 事实 | 出处 |
|------|------|
| 子事件 turn_id 被 drain 覆写为父回合 id → 归因靠位置 | agent/mod.rs:3024-3034 |
| TUI apply() 不读 turn_id | render/mod.rs grep |
| 默认 spec 不过滤 task → 无深度守卫 | subagent/mod.rs:250-256 |
| 合约 187-189 编号空闲 | specs/ ls |
| CC progress 禁入 JSONL 因链分叉事故 | sessionStoragePredicates.ts:16-28 |
| codex begin/end transient、ItemCompleted 落盘 | rollout/policy.rs:126-182 |

## Errors Encountered
| Error | Attempt | Resolution |
|-------|---------|------------|
| subagent 事件「字段级归因」初判有误 | 1 | 细读 drain 代码纠正为「位置归因」，findings.md D 节 |
