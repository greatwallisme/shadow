spec: task
name: "partial compact 枢轴选消息交互"
inherits: project
tags: [core, tui, cli, compaction, wire, done]
estimate: 2d
---

## 意图

CC 的 partial compact（compact.ts:772-996 完整实现）允许围绕选定枢轴消息做半边压缩：
`from` 压缩枢轴之后（保留前缀与缓存）、`up_to` 压缩枢轴之前（保住近期细节）。shadow
现状只有全量 /compact。用户定夺入口为选消息交互形态：`/compact select` 打开枢轴选择
器（复用 193 `RewindPickerRow`/`selected_seq` 的 seq 读回模式），选定后二级浮层选方向。
`/compact` 无参的全量语义**保持不变**（027/066 稳定面）。持久化需 wire 一次 bump
v15→v16（`Compaction` 事件增 `mode`/`pivot_seq`，serde 缺省零迁移）。

## 已定决策

- 入口：`/compact select` 子命令——仅**精确词** `select` 进入选择器；
  `/compact selectable` 等其他参数保持既有全量自定义指令语义（路由零变更）；
  消息数不足 2 时报错不开选择器
- 选择器形态：复用 shadow_tui picker 模式（render/mod.rs:1358-1424 的
  `RewindPickerRow`+`selected_seq` 读回先例）——行=(seq, 角色标记, 首行截断 60 列)，
  时间正序，up/down 或 j/k 移动，Enter 选定，Esc 取消；列表域=**全部存活消息**
  （含既有摘要标记，与 CC `allMessages` 域对齐——跨既有摘要的再压缩由下方
  from/up_to 规则原生处理，不以「边界后」设限）
- 方向浮层：选定枢轴后弹二级选择，数字键 `1`=from（压缩其后，保留前缀缓存）、
  `2`=up_to（压缩其前，缓存将失效）；浮层附缓存后果提示文案；Esc 返回选择器
- 引擎语义（对照 CC compact.ts:772-996）：`from` 压缩枢轴之后、`up_to` 压缩枢轴
  之前，细则：
  - from：保留 seq≤pivot 的存活消息原样，压缩 seq>pivot 段；摘要请求发送全量数组
    （尾段不具缓存性），**kept 前缀请求字节逐字节不变**（守卫场景钉）；保留段内的
    旧摘要**保留不剥**（删除即丢失其覆盖历史，CC :791-795 同款论证）
  - up_to：压缩 seq≤pivot 段，保留 seq>pivot 段且**剥除保留段内旧 Compaction 事件**
    （旧边界在反向扫描中会压掉新摘要，CC :791-795 反向扫描陷阱——全量列表域下
    该规则承重）；摘要请求只发待压缩段
  - 摘要生成走 LlmSummaryGenerator 同构路径（方向域过滤 + 预截断预算同款），
    仅 prompt 资产替换为方向模板
- 边界消费者盘点（mode 使 Compaction 不再恒为前缀边界）：resume 重建、TUI 呈现、
  066 fork 投影、194 facts sidecar、audit 投影五面逐一 mode 感知处理；重建语义按
  **事件序逐条应用**——每个 Compaction 事件按其 mode 变换当前数组（非「取最后
  边界」式重写）；守卫场景钉枚举完备
  - 每方向专属 prompt 资产：`prompt/assets/partial-compact-from.md`、
    `partial-compact-up-to.md`，include_str! 单源 + texts.rs 常量纪律（模型可见
    字面量零内联），结构同构 NO_TOOLS 哨与 `Additional Instructions:` 拼接位
  - 摘要自愈：复用 llm.rs `drop_ptl_gap` + `MAX_SUMMARY_ATTEMPTS=3`，逐条丢弃保持
    role 结构（027 F1 纪律）
  - 压缩后恢复与清理：179 `restore_messages` 应用（manual 同权）；计数器/清理口径=
    manual /compact 同款（折叠保留遥测的两入口分治）
- wire v16：`Compaction` 事件增 `mode: Option<String>`（缺省 "full"）与
  `pivot_seq: Option<u64>`；`CURRENT_SESSION_VERSION` 15→16（protocol/src/lib.rs:123）；
  migration v16 步骤为 serde 缺省 no-op 形态；audit 投影与 sanitize 臂同步两新字段
- resume 重建语义：按事件序逐条应用——mode=full 沿用现状前缀丢弃；mode=from →
  当前数组保留 seq≤pivot 存活消息 + 追加 `[compacted session summary]` 标记；
  mode=up_to → 追加标记在前 + 保留 seq>pivot 段（剥保留段旧边界后）；三向变换后
  数组首消息 role 均为 user（标记恒为 user role，连续 user 消息由 provider 适配层
  既有合并面处理）
- 失败原子性：partial 压缩失败（摘要失败/PTL 自愈耗尽）不写任何 rollout 事件、
  不改消息存储，错误上抛呈现（无半完成状态）
- 完成呈现：picker 关闭；timeline **不折叠**——在枢轴对应位置插入摘要 notice 块
  （`from` 折叠会藏掉保留前缀，摧毁 partial 保留细节的意义；区别于全量 /compact
  的折叠呈现）

## 边界

### Allowed Changes
- crates/shadow-core/src/agent/**
- crates/shadow-core/src/compaction/**
- crates/shadow-core/src/prompt/**
- crates/shadow-protocol/src/**
- crates/shadow-rollout/src/**
- crates/shadow-tui/src/**
- crates/shadow-cli/src/**
- specs/shadow-199-partial-compact-pivot.spec.md

### 禁止做
- 不改 `/compact` 无参全量语义与 027/066 既有场景
- 不改 027 auto 触发面与摘要生成器既有行为
- wire 只 bump 一次且仅本合约触碰 `CURRENT_SESSION_VERSION`
- 不允许消息存储出现无 seq 归属的重建消息（pivot 身份恒为 rollout seq）
- 不允许失败路径留下部分写入的 rollout 事件

## 排除范围

- 区间多选 / 多枢轴压缩
- 用户附言入口（Additional Instructions 仅来自 PreCompact hooks 注入）
- partial 对 collapse 投影视图的感知（200 的塌缩对 picker 不可见，以存储原文为准）

## 完成条件

场景: select 子命令打开枢轴选择器
  测试:
    过滤: test_compact_select_opens_pivot_picker
    层级: 单元
  假设 存活消息数大于等于 2
  当 提交 "/compact select"
  那么 进入枢轴选择器且不触发压缩

场景: 选择器行携带 seq 与预览
  测试:
    过滤: test_picker_rows_carry_seq_and_preview
    层级: 单元
  假设 选择器已打开
  当 渲染行列表
  那么 每行含 `seq`、角色标记与截断首行（`RewindPickerRow` 行模型、`selected_seq`
    读回），且按时间正序

场景: Esc 取消无状态变更
  测试:
    过滤: test_picker_esc_cancels_without_state_change
    层级: 单元
  假设 选择器已打开
  当 按 Esc
  那么 关闭选择器、消息存储与 rollout 均无变更

场景: from 方向压缩枢轴之后
  测试:
    过滤: test_partial_from_compacts_after_pivot
    层级: 单元
  假设 选定枢轴 seq 并选 `from` 方向
  当 压缩完成
  那么 seq≤pivot 的消息原样保留且其后的消息被摘要替换

场景: up_to 方向压缩枢轴之前
  测试:
    过滤: test_partial_up_to_compacts_before_pivot
    层级: 单元
  假设 选定枢轴 seq 并选 `up_to` 方向
  当 压缩完成
  那么 seq>pivot 的消息原样保留且其前（含枢轴）被摘要替换

场景: up_to 剥除保留段旧边界
  测试:
    过滤: test_up_to_strips_stale_boundaries_from_kept
    层级: 单元
  假设 保留段内存在旧 Compaction 事件
  当 up_to 完成重建
  那么 保留段不含旧边界/旧摘要且反向扫描定位到新摘要

场景: from 的 kept 前缀请求字节不变
  测试:
    过滤: test_from_request_prefix_bytes_unchanged
    层级: 单元
  假设 选定 from 方向
  当 构造摘要请求
  那么 请求中 kept 前缀部分与压缩前请求的对应前缀逐字节一致

场景: wire v16 持久化与旧文件迁移
  测试:
    过滤: test_partial_wire_v16_persists_and_migrates
    层级: 单元
  假设 分别写入 mode=from 与 mode=up_to 的 v16 会话文件，
    并加载一份无 mode 字段的 v15 旧文件
  当 读取
  那么 v16 两形完整读回且旧文件以 mode="full" 缺省读出

场景: resume 重建 from 形
  测试:
    过滤: test_resume_reconstruct_from_mode
    层级: 单元
  假设 会话文件含 mode=from 的 Compaction 事件
  当 reconstruct_messages
  那么 产出「seq≤pivot 原样消息 + 摘要标记」且首消息 role 为 user

场景: resume 重建 up_to 形
  测试:
    过滤: test_resume_reconstruct_up_to_mode_user_first
    层级: 单元
  假设 会话文件含 mode=up_to 的 Compaction 事件
  当 reconstruct_messages
  那么 产出「摘要标记在前 + seq>pivot 保留段」且首消息 role 为 user

场景: partial 应用压缩后文件恢复
  测试:
    过滤: test_partial_runs_post_compact_restore
    层级: 单元
  假设 partial 压缩完成且存在可恢复文件状态
  当 应用压缩结果
  那么 restore_messages 产出恢复段且计入 head_len（manual 同权口径）

场景: 枢轴位于端点被拒绝
  测试:
    过滤: test_pivot_at_end_rejected
    层级: 单元
  假设 选定枢轴使某一方向无消息可压缩
  当 确认方向
  那么 报错呈现、无压缩执行、无事件写入

场景: 压缩失败原子回退
  测试:
    过滤: test_partial_failure_atomic_no_events
    层级: 单元
  假设 摘要生成走 `LlmSummaryGenerator` 同构路径且持续失败至
    `MAX_SUMMARY_ATTEMPTS` 耗尽（`drop_ptl_gap` 逐条丢头）
  当 partial 流程收束
  那么 rollout 无新增事件、消息存储不变、错误上抛呈现

场景: 方向 prompt 资产单源装配
  测试:
    过滤: test_partial_prompt_assets_single_source
    层级: 守卫
  假设 `partial-compact-from.md` 与 `partial-compact-up-to.md` 两资产文件
  当 构造两方向摘要请求
  那么 经 include_str! 单源装配、方向模板结构完整且零内联模型可见字面量

场景: 完成后关闭选择器且不折叠时间线
  测试:
    过滤: test_partial_completion_closes_picker_with_notice
    层级: 单元
  假设 partial 压缩成功
  当 呈现收束
  那么 选择器关闭、timeline 不折叠且在枢轴对应位置插入摘要 notice 块

场景: 边界消费者枚举完备且 mode 感知
  测试:
    过滤: test_boundary_consumers_enumerated_mode_aware
    层级: 单元
  假设 mode=from 的 Compaction 事件存在
  当 枚举边界消费者（resume 重建、TUI 呈现、066 fork 投影、194 facts sidecar、
    audit 投影）
  那么 每一消费者存在 mode 感知处理路径且守卫测试钉枚举完备
  <!-- lint-ack: verification-metadata-suggestion — 守卫为结构化枚举断言（消费者清单与 mode 分支存在性），内存级断言无真实外部 I/O 写入 -->
