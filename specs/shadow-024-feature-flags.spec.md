spec: task
name: "shadow-024-feature-flags"
inherits: project
tags: [m2, feature-flags, gating]
depends: [shadow-008-config-layer, shadow-005-cache-discipline]
estimate: 3d
satisfies: [REQ-SHADOW-026]
---
## 意图

实现内建 feature flag 系统，管理未发布/实验功能：构建期死代码消除 + 运行期开关两级门控，
可经 `/experimental` 浏览与开关，且 flag 翻转遵循门闩纪律不破缓存。

## 已定决策

- 两级门控：构建期死代码消除 + 运行期开关
- flag 清单、默认值与过期机制
- `/experimental` 命令浏览与开关 flag
- flag 翻转属「会话内可变旗标」，遵循门闩纪律（§7.1），不影响缓存键
- 与配置分层（§9.1）与热加载（§9.3）联动
<!-- lint-ack: decision-coverage — 与配置分层、热加载的联动由合约 008 与 019 覆盖，本合约仅声明参与 -->

## 边界

### 允许修改
- crates/shadow-flags/**

### 禁止做
- 不把已过期 flag 保留为运行期分支
- 不绕过运行期开关直接执行被禁功能
- 不因 flag 翻转改变缓存键

## 完成条件

### Rule: flag-lifecycle — 生命周期

场景: 运行期开关（critical）
  标签: critical
  测试:
    过滤: test_runtime_flag_toggle
    层级: 单元
  假设 一个默认关闭的 flag
  当 运行期开启
  那么 功能路径可执行；关闭后不可执行

场景: 构建期死代码消除
  测试:
    过滤: test_build_time_dead_code_elimination
    层级: 集成
  假设 构建期 flag 为关闭
  当 编译 release 二进制
  那么 对应功能代码被消除且不在产物中

场景: 过期 flag 移除
  测试:
    过滤: test_expired_flag_removed
    层级: 单元
  假设 一个超过过期日期的 flag
  当 检查 flag 清单
  那么 该 flag 不再可开关且运行期忽略

### Rule: flag-gate — 门控

场景: /experimental 浏览与开关
  测试:
    过滤: test_experimental_command
    层级: 集成
  假设 运行中的会话
  当 执行 `/experimental`
  那么 列出 flags 且可切换开关并即时生效

场景: flag 翻转门闩纪律
  测试:
    过滤: test_flag_flip_latch
    层级: 单元
  假设 会话内翻转一个 flag
  当 检查请求字节
  那么 缓存键不受影响且变更归因可诊断

场景: 无效 flag 拒绝
  测试:
    过滤: test_invalid_flag_rejected
    层级: 单元
  假设 设置一个不存在的 flag 名
  当 运行期开关
  那么 返回无效 flag 错误

## 排除范围

- 配置热加载整体（合约 019）
- 门闩纪律实现（合约 005）
