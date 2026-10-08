spec: task
name: "主循环 PTL/媒体恢复臂与熔断联动"
inherits: project
tags: [core, provider, compaction, recovery, done]
estimate: 2d
---

## 意图

主请求遭遇真实上下文溢出时，当前实现直接以 `LoopError::Provider` 终结回合
（turn.rs:858 `Some(Err(error)) => return Err(LoopError::Provider(error))`），错误裸抛给
用户；类型化 `PromptTooLong` 目前只在摘要生成器（compaction/llm.rs）消费。CC 的响应式
压缩（query.ts:1093-1149 实证）把真实溢出当作可恢复转移：整会话压缩后重试。本合约在
主循环加恢复臂，覆盖用户定夺的最大范围：PTL 恢复 + 媒体超限恢复 + 与 027 auto 熔断
联动；失败收束跳过 Stop hooks 防「错误→hook 注入→再错」死亡螺旋（CC query.ts:1143-1147
同款防护；shadow 存在同构前提：hooks.rs:136-137 Stop/StopFailure 事件）。

## 已定决策

- 触发判定：主请求错误臂捕获类型化 `PromptTooLong { used, limit }`（reduce.rs 既有）
  与新增类型化 `RequestTooLarge`——新变体由 reduce.rs 单源归约三家文案（仅
  status 400/413 且锚串形合才类型化，其余原样）
- 媒体恢复动作：`RequestTooLarge` 先剥离消息中全部图片 content parts（181 链路）
  重试；剥离后仍溢出才升级整会话压缩。剥离为**请求视图投影**——消息存储与历史
  不改写；后续回合再遇媒体溢出按需重施同款剥离（同回合仍受恢复预算约束）
- PTL 恢复动作：直接整会话压缩——复用 `Compactor` manual 同权路径（含 179
  `restore_messages`），成功后以「边界+摘要+恢复段」重建消息数组并重发主请求
- 恢复预算：一次性旗标 `reactive_recovery_attempted`——PTL 恢复与媒体升级恢复共享，
  每回合每类至多 1 次，防恢复循环
- 熔断联动：恢复失败（压缩失败或恢复后重试仍溢出）递增既有 `auto_compact_failures`
  计数（compaction.rs:240），达 `MAX_AUTO_COMPACTION_FAILURES` 走既有 breaker notice；
  恢复成功清零计数；恢复不触发不计（Busy 类沿用现状）。熔断开启后恢复臂**直接以
  `context_overflow` 收束**（不再尝试压缩——否则熔断形同虚设）；manual /compact
  不受限沿用 027 现状
- 失败收束：全部恢复失败 → 完成标记 failure 值 `context_overflow`（`TurnCompleted`
  的 failure 为自由字符串，零 wire 变更），且该收束路径**不执行 Stop/StopFailure hooks**
- 兄弟路径纪律：`RequestTooLarge` 新变体必须同步枚举进 backoff
  `is_permanent_client_error` 与全部既有 ProviderError 匹配臂/谓词（027 评审 C1 教训
  固化），守卫测试钉
- 可观测：恢复链各臂发既有 `compaction_failed` 形状诊断事件，reason 词前缀
  `reactive_`；恢复成功发压缩完成notice（与 manual 同款渲染面）
- 作用域：恢复臂仅主线程 loop 的**主请求错误臂**（摘要生成请求不安装恢复臂，防递归）；
  subagent 子 loop（truncating compactor）不安装

## 边界

### Allowed Changes
- crates/shadow-core/src/agent/**
- crates/shadow-core/src/compaction/**
- crates/shadow-provider/src/**
- specs/shadow-198-compaction-reactive-recovery.spec.md

### 禁止做
- 不改 reduce.rs 既有 `PromptTooLong` 归约语义与锚串
- 不改 wire 事件词汇、`CURRENT_SESSION_VERSION`、`TurnCompleted` 形状
  （failure 字符串值非形状变更）
- 不改 027 auto 触发阈值公式与 `compact_for_turn` 现有语义
- 不引入预计算/后台压缩任务（用户排除项；200 的塌缩另约）
- 不允许新变体漏出 `is_permanent_client_error` 等既有谓词的枚举

## 排除范围

- precomputed compact 换入（用户排除）
- 上下文塌缩 drain 联动（合约 200 承接，本约仅在错误臂预留单一触发点）
- 恢复过程的进度流式呈现（TUI 复用既有 compacting spinner 面即可）

## 完成条件

场景: 真实 PTL 触发整会话压缩恢复
  测试:
    过滤: test_reactive_recovery_runs_on_real_ptl
    层级: 单元
  假设 主请求返回类型化 PromptTooLong 且本回合未尝试过恢复
  当 错误臂处理该错误
  那么 执行一次整会话压缩并以重建后消息数组重发主请求

场景: 恢复后重试成功回合正常完成
  测试:
    过滤: test_reactive_recovery_retry_succeeds_completes_turn
    层级: 单元
  假设 恢复压缩已成功且重发请求返回正常响应
  当 回合继续
  那么 回合按既有路径完成且无 `context_overflow` 标记
  <!-- lint-ack: verification-metadata-suggestion — 绑定测试为内存事件/消息 vec 断言（单元 fixture），无真实外部 I/O；「回合完成」断言走既有 run_turn 路径（004/021/027 同例） -->

场景: 恢复每类动作每回合至多一次
  测试:
    过滤: test_reactive_recovery_attempt_once_per_turn
    层级: 单元
  假设 恢复后重发请求再次返回 PromptTooLong
  当 错误臂再次收到溢出
  那么 不再触发第二次整会话压缩（`reactive_recovery_attempted` 已置位，PTL 与媒体
    升级共享该预算），回合以 `context_overflow` 收束

场景: 恢复失败跳过 Stop hooks
  测试:
    过滤: test_recovery_failure_skips_stop_hooks
    层级: 单元
  假设 注册了 Stop hook 且恢复链最终失败
  当 回合以 context_overflow 收束
  那么 Stop 与 StopFailure hooks 均未执行

场景: context_overflow 完成标记
  测试:
    过滤: test_context_overflow_failure_marker
    层级: 单元
  假设 恢复链最终失败
  当 事件流终结
  那么 末尾存在 TurnCompleted 且 failure 为 `context_overflow`

场景: 恢复链臂发反应式诊断事件
  测试:
    过滤: test_recovery_arms_emit_reactive_diagnostics
    层级: 单元
  假设 恢复链中压缩失败或恢复后重试仍溢出
  当 对应臂收束
  那么 发出 compaction_failed 形状诊断事件且 reason 前缀为 `reactive_`

场景: RequestTooLarge 三家文案类型化
  测试:
    过滤: test_request_too_large_typed_reduction
    层级: 单元
  假设 输入分别为 Anthropic 413 文案、OpenAI 请求体超限文案、
    第三家同义 400 文案
  当 reduce.rs 归约
  那么 三者均产出 RequestTooLarge 变体且非形合输入保持原样

场景: 媒体超限先剥离图片重试
  测试:
    过滤: test_media_overflow_strips_images_then_retries
    层级: 单元
  假设 主请求含图片 parts 且返回 RequestTooLarge
  当 错误臂处理
  那么 剥离全部图片后重发且重发请求不含图片 parts，
    消息存储中图片 parts 原样保留（请求视图投影不改写存储）

场景: 熔断开启后跳过恢复臂
  测试:
    过滤: test_breaker_open_skips_recovery_arm
    层级: 单元
  假设 auto_compact_failures 已达上限且熔断开启
  当 主请求返回类型化溢出错误
  那么 不尝试任何恢复动作，回合直接以 `context_overflow` 收束

场景: 剥离后仍溢出升级整会话压缩
  测试:
    过滤: test_media_stripped_retry_still_overflow_compacts
    层级: 单元
  假设 剥离图片后的重发仍返回溢出错误
  当 错误臂继续处理
  那么 执行一次整会话压缩重发且不再有第三类恢复动作

场景: 恢复失败计入 auto 熔断
  测试:
    过滤: test_recovery_failure_counts_into_auto_breaker
    层级: 单元
  假设 auto_compact_failures 当前为 MAX_AUTO_COMPACTION_FAILURES 减一
  当 恢复链失败
  那么 计数达上限且发出既有 breaker notice

场景: 恢复成功清零熔断计数
  测试:
    过滤: test_recovery_success_resets_breaker_counter
    层级: 单元
  假设 auto_compact_failures 大于零且恢复链成功
  当 重试请求成功
  那么 计数归零且 breaker notice 旗标复位

场景: 新变体枚举进永久性错误谓词
  测试:
    过滤: test_new_error_variants_in_permanent_predicate
    层级: 单元
  假设 is_permanent_client_error 判定表
  当 分别输入 RequestTooLarge 与 PromptTooLong
  那么 两者判定结果一致且判定表测试含两行新断言

场景: 恢复压缩保持角色结构
  测试:
    过滤: test_recovery_preserves_role_structure
    层级: 单元
  假设 恢复触发整会话压缩且触发预截断
  当 生成摘要请求
  那么 消息数组保持逐条 role 结构、无拼接平文本（027 F1 同款纪律）

场景: 恢复臂不安装于 subagent
  测试:
    过滤: test_recovery_arm_absent_in_subagent
    层级: 单元
  假设 子代理 loop 使用 truncating compactor（subagent/mod.rs 装配现状）
  当 子代理主请求返回 PromptTooLong
  那么 错误按现状直返且不触发整会话压缩
