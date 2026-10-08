spec: task
name: "shadow-020-cache-diagnostics"
inherits: project
tags: [m2, cache, diagnostics, done]
depends: [shadow-005-cache-discipline]
estimate: 4d
satisfies: [REQ-SHADOW-006, REQ-SHADOW-008]
---
## 意图

把「稳态缓存命中率 ≥ 99%」变成可测、可诊断、可回归的工程指标：逐轮诊断 + 破缓存告警归因 +
CI 守卫（录制转录 + mock provider 断言）。

## 已定决策

- 稳态命中率 = 缓存读 token / 输入总 token，按会话滚动窗口计，剔除首请求与压缩后首请求
- 逐轮诊断：每轮记录缓存读写；破缓存告警当命中跌 >5% 且绝对跌 ≥ 2000 tok，归因到 系统提示变 / 工具变 / 模型变 / 门闩翻转 / TTL 过期 / idle 间隙 / 服务端
- 可观测：`/status`、opt-in 遥测（[020 修订 2026-09-12 随 190] 可观测面定稿：`/status` 为 host 拦截的底部模态诊断面板，逐行渲染 `status_text` 稳态命中率与最近告警归因；破缓存告警经 `CacheBreakAlert` 事件到达 TUI/rpc/serve 全部订阅面并持久化进会话 JSONL；resume 经 TurnUsage additive 字段精确重建诊断窗口（按会话盘上原始版本 v13 门控）；`--debug` 面移注 shadow-191；opt-in 遥测仍属 PRD §12.6 独立面）
- CI 守卫：录制转录 + mock provider，断言 (i) 请求构造符合该 provider 缓存规范 (ii) 跨轮 wire 前缀字节一致 (iii) 稳态命中率 ≥ 99%
  （[020 修订 2026-10-06 批4b DIAG-2 接线落定；同日评审 F9 措辞归真] `run_ci_guard`
  的接线面 = 仓内 e2e 判别测试 `test_ci_guard_wired_to_real_transcript`：真三回合
  会话经专用捕获 provider（`TranscriptCaptureProvider`，逐轮序列化请求冻结前缀
  system + tools 字节）与逐轮 usage 灌 `CiFixture`，守卫对真字节放行、对漂移字节
  拒绝；录制转录 fixture 与 `.github` workflow 门禁自动化归 spec 库迁移 M5，不随
  本约承诺）

## 边界

### 允许修改
- crates/shadow-core/src/diagnostics/**

### 禁止做
- 不把未验证的缓存命中率当作通过
- 不掩盖破缓存告警（合法降幅经 `notifyCompaction` 归因）
- 不在 CI 守卫中放宽命中率阈值

## 完成条件

### Rule: hit-rate — 命中率度量

场景: 稳态命中率 ≥ 99%（critical）
  标签: critical
  测试:
    过滤: test_steady_state_hit_rate
    层级: 集成
  假设 活动会话 + mock provider + fixture 转录，无超时 idle 间隙
  当 按会话滚动窗口计算
  那么 稳态命中率大于等于 0.99

场景: 剔除首请求与压缩后首请求
  测试:
    过滤: test_first_requests_excluded
    层级: 单元
  假设 会话含首请求、压缩后首请求与稳态请求
  当 计算命中率
  那么 前两者不计入稳态窗口

### Rule: diagnostics — 诊断

场景: 破缓存告警归因
  测试:
    过滤: test_cache_break_detection
    层级: 单元
  假设 命中率跌 >5% 且绝对跌 ≥ 2000 tok
  当 诊断
  那么 发出告警且归因到系统提示变 / 工具变 / 模型变 / 门闩翻转 / TTL 过期 / idle 间隙 / 服务端之一

场景: /status 显示命中率
  测试:
    过滤: test_status_shows_hit_rate
    层级: 单元
  假设 会话进行中
  当 执行 `/status`
  那么 输出含缓存命中率与诊断信息（interactive 面为底部模态面板逐行渲染 `status_text`，面板开合/占位/路由行为族钉于 190 场景）

### Rule: ci-guard — CI 守卫

场景: wire 前缀字节一致断言
  测试:
    过滤: test_ci_wire_prefix_consistency
    层级: 集成
  假设 录制转录 + mock provider
  当 运行缓存 CI 守卫
  那么 跨轮 wire 前缀字节一致断言通过

场景: 命中率低于阈值失败
  测试:
    过滤: test_hit_rate_below_threshold_fails
    层级: 集成
  假设 fixture 命中率低于 99%
  当 运行缓存 CI 守卫
  那么 守卫失败且退出码非 0

## 排除范围

- 前缀稳定纪律本身（合约 005）
- 压缩实现（合约 027）
