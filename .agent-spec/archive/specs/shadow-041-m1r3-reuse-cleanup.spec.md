spec: task
name: "shadow-041-m1r3-reuse-cleanup"
inherits: project
tags: [m1, review-fix, reuse, done]
depends: [shadow-005-cache-discipline, shadow-008-config-layer, shadow-031-auth-audit]
estimate: 0.5d
---
## 意图

处置 M1 第三轮评审发现的重复实现：`fnv1a` 相同 8 行实现复制于 shadow-core / shadow-flags /
shadow-instructions / shadow-lua 四个 crate（相同 offset basis 与 prime，升级需同步四处）；config 的
脱敏遍历逻辑与 shadow-audit 的 `sanitize_value` 平行维护（键集已单源 `SENSITIVE_KEYS`，遍历结构
两处各自实现）。修复后哈希实现与脱敏遍历收敛为单一来源。

## 已定决策

- `fnv1a` 单源：公共实现置于 `shadow-protocol`（或与 039 共同确认的共享模块），四个 crate 改调
  同一函数；算法、offset basis、prime 不变（字节稳定契约）
- 脱敏遍历单源：config 与 audit 共用的「按键匹配 SENSITIVE_KEYS 递归替换 `<redacted>`」遍历收敛
  到 `shadow-protocol` 提供的共享函数（输入抽象保持：config 为 TOML 树、audit 为 JSON 树，
  由共享函数提供按键遍历的统一入口）
- 现有测试断言（四 crate 的 fnv1a 值、config/audit 脱敏结果）保持通过
- [2026-09-22 评审修订] 单源守卫升级（PT-1）：检测针从函数名 `fn fnv1a` 换为
  **FNV 算法常数本身**（`0xcbf2_9ce4_8422_2325` / `0x0000_0100_0000_01b3`），扫描面从
  四文件手工清单改为**全 workspace 递归**（排除 hashing.rs 自身非测试段与全部测试段）——
  旧形态对「不叫 fnv1a 的副本」双重失效（shadow-config 的 `fingerprint` 逐字节同型
  副本即由此漏网）；config 副本就地退役改委托 `shadow_protocol::fnv1a`，持久化指纹
  值不变

## 边界

### 允许修改
- crates/shadow-protocol/src/**
- crates/shadow-core/src/agent/mod.rs
- crates/shadow-flags/src/registry.rs
- crates/shadow-instructions/src/loader.rs
- crates/shadow-lua/stdlib/text.rs
- crates/shadow-config/src/lib.rs
- crates/shadow-config/src/reload/report.rs（2026-09-22 评审修订：fingerprint 副本委托单源）
- crates/shadow-audit/src/lib.rs

### 禁止做
- 不改变 fnv1a 的哈希输出值（既有持久化指纹与 Lua 用户脚本依赖）
- 不改变脱敏的替换标记（仍为 `<redacted>`）与 SENSITIVE_KEYS 单源
- 不新增第三方依赖

## 完成条件

<!-- lint-ack: error-path — 本合约为纯重构（提取共享实现，行为保持不变量），不引入新的失败路径；错误语义由被重构的合约 008/031 覆盖 -->

### Rule: fnv1a-single-source — 哈希实现单源

场景: 四 crate 调用同一实现
  测试:
    过滤: test_fnv1a_single_source
    层级: 单元
  假设 检查 shadow-core / shadow-flags / shadow-instructions / shadow-lua 的源码
  当 搜索 `fn fnv1a` 定义
  那么 生产代码中仅存在一处定义，其余 crate 引用共享实现

场景: 全仓常数针扫描封死任意命名的第二份副本（2026-09-22 评审修订）
  测试:
    过滤: test_fnv1a_single_source
    层级: 守卫
  假设 全 workspace 的 Rust 源码（测试段除外）
  当 守卫以 FNV offset basis 与 prime 常数为针递归扫描
  那么 仅 shadow-protocol/src/hashing.rs 生产段携带该常数（config 的
    fingerprint 副本已委托 `shadow_protocol::fnv1a`，任意命名的新副本一律红灯）

场景: 哈希输出不变
  测试:
    过滤: test_fnv1a_output_unchanged
    层级: 单元
  假设 输入字节序列 "shadow-prefix"
  当 调用共享 `fnv1a`
  那么 输出等于重构前的既定值（字节稳定契约）

### Rule: redaction-traversal-single-source — 脱敏遍历单源

场景: config/audit 共用遍历
  测试:
    过滤: test_redaction_traversal_single_source
    层级: 单元
  假设 检查 shadow-config 与 shadow-audit 的脱敏实现
  当 搜索递归键匹配遍历
  那么 两处均调用 `shadow-protocol` 的共享遍历函数而非各自维护

场景: 脱敏结果一致
  测试:
    过滤: test_redaction_output_consistent
    层级: 单元
  假设 同一敏感键集分别经 config 显示路径与 audit 导出路径
  当 比较脱敏结果
  那么 两处输出均为 `<redacted>` 且行为一致

## 排除范围

- shadow-ssh / shadow-rollout 的脱敏键集（已单源，仅验证不修改）
- 测试 helper 的重复（`stream_from_chunks` 等，另行清理）
