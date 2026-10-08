spec: capability
name: "shadow-flags"
tags: [capability]
satisfies: [REQ-SHADOW-026]
---

## 意图

特性开关的长寿命行为真相库（M2 手工迁移，由 001-034 能力规则逐字搬运积累）。

## 完成条件

<!-- 来源: shadow-024-feature-flags -->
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

<!-- 来源: shadow-024-feature-flags -->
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
