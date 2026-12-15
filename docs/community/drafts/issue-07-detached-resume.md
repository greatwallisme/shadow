# detached 委派跨进程退出恢复

## 动机与场景

后台（detached）委派是长耗时任务的常态形态，但 shadow 进程退出即任务死亡，重开 后用户不知道有过任务、更无法继续。需要「任务落盘 + 重启发现 + 恢复入口」。

## 现状（缺口证据）

- detached 委派是 `tokio::spawn` 任务（`crates/shadow-core/src/subagent/mod.rs:2872`），进程退出即随之死亡，退出时仅内存内收割（`shadow-core/src/agent/hooks.rs:1509-1518`）。
- 终端挂断 mid-turn 直接 drop run future，已流式落盘的保留、剩余丢弃（`shadow-cli/src/interactive/turn_feed.rs:1285-1303`）。
- 已有的基础（本提案要接住的部分）：mid-turn 每 500ms 增量持久化会话 JSONL（`turn_feed.rs:966-971`）、失败轮持久化 terminal events（`turn_feed.rs:499-513`）、下次启动有「未干净关闭」检测（`shadow-cli/src/interactive.rs:449-465`）。即现场不丢，但任务不续跑、也无「有后台任务被中断」的提示。

## 提案

1. detached 委派启动时落盘任务状态（目标、发起时间、关联会话 id、状态机：running/interrupted/finished）到既有 `.shadow/` 目录下的独立文件，随状态机变更更新。
2. shadow 启动时扫描该状态目录：存在 interrupted 任务时，时间线给出明确提示与恢复入口。
3. 恢复语义：默认只提示不自动续跑；用户确认后从持久化的会话现场（既有 JSONL 增量）续接任务上下文，重放按 fork/续跑语义重建前缀。

## 落点判断

- 影响 crate：shadow-core（委派生命周期挂状态落盘）、shadow-cli（启动扫描与提示）、shadow-rollout（状态文件读写复用 JSONL 既有设施）、shadow-protocol（若需新事件词汇，单源在此登记）。
- 冻结表面：Session（新增持久化形态需评估 `CURRENT_SESSION_VERSION` 迁移）。
- 缓存前缀：恢复路径涉及前缀重建，按 fork/续跑语义设计，不旁路。
- 三平台：无新平台特例（进程内状态 + 既有 JSONL 设施）。

## 验收设想

1. 发起耗时数分钟的 detached 委派，任务进行中退出 shadow，重开 后出现「N 个后台任务在上次退出时中断」提示（具名测试）。
2. 确认恢复后任务从持久化现场续接，产出写入原会话（事件可判定）。
3. 干净退出的任务（正常完成/取消）不产生中断提示（反向用例）。
