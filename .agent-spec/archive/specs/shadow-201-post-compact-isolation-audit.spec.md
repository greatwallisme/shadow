spec: task
name: "压缩后清理主/子门控与缓存面审计"
inherits: project
tags: [core, audit, subagent, compaction, done]
estimate: 1d
---

## 意图

CC 以 postCompactCleanup（postCompactCleanup.ts:31-77）解决「subagent 压缩腐蚀主线程
模块级单例状态」的问题；其根因是 CC 的 React/模块级单例缓存架构。shadow 为实例化架构
——子代理独立持有 Compactor（subagent/mod.rs:946-950 独立 `AgentLoop::new` +
truncating compactor）——表面上免疫。用户定夺：不凭表面判断，做**全量缓存面审计**
证实或证伪。本合约产出审计报告与守卫测试组；审计发现的 shared-risk 面当轮修复。

## 已定决策

- 审计清单单源：代码常量 `AUDITED_SHARED_SURFACES`（core 内定义），枚举十面——
  memory(160)、instructions lazy 缓存(172)、skills(171)、agents(159)、
  diagnostics 缓存诊断(020)、filehistory(193)、flags(024 FlagState)、
  config 合并缓存(008)、MCP 注册表(161/186)、prompt 组装缓存(158)；另设
  `MAIN_COMPACT_RESET_SURFACES` 常量枚举主线程 compact 的重置面（与审计清单分列，
  两者语义不同不得混用）
- 逐面三态结论：`immune`（实例化隔离，无共享面）/ `shared-safe`（共享但只读或
  幂等，附论证）/ `shared-risk`（可被子代理压缩路径污染，需处置）——每面附
  file:line 证据；场景「审计报告逐面给出结论与证据」钉三态与证据形态
- 交付物：审计报告文件 `doc/reference/post-compact-isolation-audit.md`——面×结论×
  证据×处置表，外加「子代理压缩触点清单」（从 subagent 装配点出发的写操作枚举）；
  场景「审计报告逐面给出结论与证据」以该文件存在为前提
- 守卫测试组三件：`test_subagent_compact_uses_own_compactor`（钉 946-950 装配现状）、
  `test_audited_surfaces_inventory_complete`（钉清单与报告映射完备）、
  `test_main_compact_resets_only_enumerated_state`（钉主线程 compact 重置面恰为
  枚举集）
  <!-- lint-ack: decision-coverage — 决策条为守卫组构成描述（元层面），三个选择器即本文件既有场景的 测试: 绑定，无独立运行时行为可另钉场景 -->
- shared-risk 处置纪律：沿 187/188 实例化原则修复（子代理侧持副本/传值），**禁止**
  以全局 mutex/全局单例注册表方式「统一管理」；修复与本合约同轮交付
- 审计辅助断言：`test_guard_detects_shared_state_touch` 守卫提供可复用的检测函数
  （给定面访问器，断言子代理压缩前后观察值不变），供三件守卫与后续新面复用
  <!-- lint-ack: decision-coverage — 检测函数由「共享压缩器误装配被守卫检出」场景的绑定测试承载（元层面），无可独立钉场景的运行时行为 -->

## 边界

### Allowed Changes
- crates/shadow-core/src/agent/**
- crates/shadow-core/src/compaction/**
- crates/shadow-core/src/subagent/**
- doc/reference/post-compact-isolation-audit.md
- specs/shadow-201-post-compact-isolation-audit.spec.md

### 禁止做
- 不改 026/187/188 的 subagent 回合语义与扇出管道
- 不改 027 压缩阈值、熔断与摘要生成行为
- 不引入全局锁/全局注册表式的隔离方案
- 审计报告不得以「待后续确认」替代结论——每面必须三态之一

## 排除范围

- CC postCompactCleanup 的逐项行为对齐（getUserContext 双层缓存等在 shadow 无对应物，
  报告以对照表说明即可）
- 非 subagent 来源的共享状态演化（如未来 remote 模式）
- 塌缩 store（200 新面）的隔离审计——该面由 200 自身守卫覆盖

## 完成条件

场景: 子代理压缩器实例独立
  测试:
    过滤: test_subagent_compact_uses_own_compactor
    层级: 单元
  假设 子代理 loop 经既有装配点创建
  当 触发子代理压缩
  那么 使用的是子代理自有 Compactor 实例且主线程 compactor 状态零变更

场景: 审计清单完备且逐面有结论
  测试:
    过滤: test_audited_surfaces_inventory_complete
    层级: 单元
  假设 AUDITED_SHARED_SURFACES 常量与审计报告并存
  当 交叉核对
  那么 清单非空且每个面在报告中恰有一条三态结论映射

场景: 主线程重置面恰为枚举集
  测试:
    过滤: test_main_compact_resets_only_enumerated_state
    层级: 单元
  假设 主线程 compact 执行且 `MAIN_COMPACT_RESET_SURFACES` 清单已定义
  当 对比重置前后状态面
  那么 发生重置的状态面集合与 `MAIN_COMPACT_RESET_SURFACES` 相等（不多不少）

场景: 检测函数可检出共享态污染
  测试:
    过滤: test_guard_detects_shared_state_touch
    层级: 守卫
  假设 人为构造一个会被子代理压缩改写的共享观察面
  当 运行审计辅助断言
  那么 检测函数报告该面污染（非恒过）

场景: 审计报告逐面给出结论与证据
  测试:
    过滤: test_audit_report_lists_verdict_per_surface
    层级: 单元
  假设 审计报告文件 `doc/reference/post-compact-isolation-audit.md` 已生成
  当 解析报告
  那么 每个清单面结论为 `immune`/`shared-safe`/`shared-risk` 之一且至少一条
    file:line 证据行

场景: 清单缺面使交叉核对失败
  测试:
    过滤: test_inventory_gap_fails_crosscheck
    层级: 单元
  假设 审计报告缺少某个清单面的结论条目
  当 执行清单与报告的交叉核对
  那么 核对失败并指名缺失面（非通过）

场景: 共享压缩器误装配被守卫检出
  测试:
    过滤: test_guard_fails_on_shared_compactor_wiring
    层级: 守卫
  假设 人为将主线程 compactor 实例装配给子代理 loop
  当 运行子代理压缩器独立性守卫
  那么 守卫失败并报告装配点

场景: shared-risk 面附带处置
  测试:
    过滤: test_shared_risk_findings_have_remediation
    层级: 单元
  假设 报告中存在结论为 `shared-risk` 的面
  当 解析报告
  那么 每个该面存在处置小节且不引用全局锁方案
