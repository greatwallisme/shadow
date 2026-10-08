spec: task
name: "shadow-024-feature-flags"
inherits: project
tags: [m2, feature-flags, gating, done]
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
- flag 翻转属「会话内可变旗标」，遵循门闩纪律（§7.1）：旗标值走旁路表，
  永不进入系统提示或前缀拼装路径，翻转不改请求字节
- `[flags]` 未知键在 config 门硬失败（typo 纪律，008 侧）；旗标下线后用户须自行
  移除配置键，不得静默改行为
- 翻转归因台账保留最近 256 条（环形上界）
  （[2026-10-05 批3修订 NF-5] `set` 的值提交与台账 push 共享同一临界区：并发同旗标
  翻转不再产生 from==to 幻影项与台账倒序；判别测试=4 线程×50 轮同旗标翻转，
  台账逐项链接且尾项==现值）
- 接线台账带生效层级（221 修订）：零消费者标注 `not yet wired`；装配期生效
  旗标注 `next session`（翻转下次会话落地），不夸大会话内效果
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
  当 编译二进制产物（测试构建）
  那么 对应功能代码被消除且不在编译产物中

场景: 翻转归因环形上界
  测试:
    过滤: test_changes_capped_ring
    层级: 单元
  假设 连续切换超过 256 次
  当 读取翻转归因台账
  那么 只保留最近 256 条且次序最旧在前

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
    过滤: test_experimental_output_faces
    层级: 单元
  假设 运行中的会话
  当 执行 `/experimental`
  那么 列出 flags 与接线标注（含 `not yet wired` / `next session`）且可切换
    开关并即时落旗标状态

场景: flag 翻转不改请求字节
  测试:
    过滤: test_flag_flip_preserves_request_bytes
    层级: 单元
  假设 会话内经命令面翻转一个 flag
  当 抓取翻转后下一回合的请求字节
  那么 与不翻转的对照逐字节相同且变更归因可诊断

场景: 配置未知旗标名硬失败
  测试:
    过滤: test_flags_from_config_overrides_and_rejects_unknown
    层级: 单元
  假设 shadow.toml 的 [flags] 表含目录外键名
  当 启动解析配置
  那么 启动失败并点名键名与目录全集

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
