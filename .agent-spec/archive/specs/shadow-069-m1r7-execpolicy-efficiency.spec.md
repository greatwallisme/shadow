spec: task
name: "shadow-069-m1r7-execpolicy-efficiency"
inherits: project
tags: [m1, review-fix, efficiency, done]
depends: [shadow-007-permission-model, shadow-061-m1r6-permission-security]
estimate: 1d
---
## 意图

处置 M1 第七轮评审发现的 execpolicy 重复拆词（CONFIRMED）。`evaluate_raw`（model.rs:200）对同一命令至多
执行 3 次 `split_segments`（O(n) 字节扫描 + Vec 分配）：`deny_anywhere`（:262）、`is_chained_destructive`
→ `contains_control_operator`（:362/:371）、`is_safe`（:288）。每次 bash 工具调用付 2 次完整 gate 求值 × 3 次
分段 ≈ 6 次 O(命令长度) 扫描 + ~6 次 Vec 分配 + ~23 次正则 probe，全部为同一命令字符串的重复计算。本合约
把拆词收敛为**每命令一次**：`evaluate_raw` 计算一次段集合，把段与段数传给各判定路径，分类决策逐字节不变。

## 已定决策

- `evaluate_raw` 入口计算一次 `segments = split_segments(command)`，把段切片/段数传给 `deny_anywhere`、
  `is_chained_destructive`（`contains_control_operator` 复用已算段数）、`is_safe` 的对应内部判定；内部路径不再
  二次调用 `split_segments`
- 纯重构：Allow/Ask/Deny 决策与修复前逐命令一致（含 061/063 全部命令替换/进程替换语义）；`split_segments` 本体
  语义不变，仍为唯一拆词实现；`is_safe` / `is_chained_destructive` / `deny_anywhere` 的公开语义不变
  （内部复用已拆段，公开入口不新增/不删除）

## 边界

### 允许修改
- crates/shadow-execpolicy/src/model.rs（evaluate_raw 及各判定的拆词接线与测试）

### 禁止做
- 不改变任何分类/决策结果（每命令的 Allow/Ask/Deny 与修复前一致）
- 不改变 `split_segments` 的拆分语义（含 061/063 的引号/命令替换/进程替换处理）
- 不新增/删除 `SAFE_PATTERNS` / `DANGEROUS_PATTERNS` / `NETWORK_PATTERNS` 条目
- 不把拆词结果缓存跨命令共享（每条命令独立评估，无状态泄漏）

## 完成条件

### Rule: single-split-per-evaluate — 每命令单次拆词且决策等价（类级）

本规则把「evaluate_raw 每次评估恰拆词一次、判定路径复用已拆段」作为**一个类**约束：任何判定路径
（deny_anywhere / is_chained_destructive / is_safe）不得自行二次调用 `split_segments`；新增判定路径未复用
已拆段即违反。

场景: 判定路径不自行二次拆词（critical，结构守卫）
  标签: critical
  测试:
    过滤: test_judgement_paths_do_not_resplit
    层级: 单元
  当 扫描 deny_anywhere / is_chained_destructive / is_safe 的实现
  那么 三个判定路径内部不调用 `split_segments`（段由 evaluate_raw 单次计算传入）

场景: 链式命令经单次拆词仍正确拒绝（critical）
  标签: critical
  测试:
    过滤: test_chained_command_single_split_equivalent
    层级: 单元
  假设 默认 Ask 策略
  当 evaluate("git status; rm -rf .") 与 evaluate("echo $(rm -rf /)") 与 evaluate("grep foo <(rm -rf /)")
  那么 三条命令决策均非 Allow（链式/命令替换/进程替换在单次拆词路径下仍被拒绝）

场景: 安全命令单次拆词仍 Allow
  测试:
    过滤: test_safe_command_single_split_equivalent
    层级: 单元
  当 evaluate("git status") 与 evaluate("ls -la") 与 evaluate("grep ';' /etc/passwd")
  那么 分类为 `Safe` 且决策为 Allow

场景: 拆词次数收敛为每次评估一次（结构约束）
  测试:
    过滤: test_evaluate_raw_splits_once
    层级: 单元
  当 对同一命令执行 evaluate_raw 并观察内部拆词调用
  那么 `split_segments` 在该次评估内恰被调用一次（以测试可观察的调用计数或等价结构断言验证）

## 排除范围

- `split_segments` 自身的拆分算法语义（合约 052/061/063 覆盖）
- 规则文件加载与匹配（合约 007/035/042 覆盖）
- 命令长度与正则编译开销的常数级微优化（不在本合约）
