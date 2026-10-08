spec: task
name: "shadow-170-m4-footer-cache-stat-label"
inherits: project
tags: [m4, review-fix, tui, footer, done]
depends:
  - shadow-131-m4-tui-visual-overhaul
estimate: 0.25d
---

## 意图

处置用户实测 finding（2026-08-25 findings.md「TUI界面新问题」第五条）：状态栏
`cache N%` 的单位是什么、可读性不及 input/output/ctx。排查结论：N 是
CacheDiagnostics 的稳态 prompt-cache 命中率（0-100 百分比，
interactive.rs refresh_stats 的 steady_state_hit_rate），但标签 "cache" 读作
「缓存用量」，与 `ctx N%`（窗口占用百分比）语义冲突，使用者无法分辨单位。

## 已定决策

- 标签改 `hit N%`：命中率语义显式（命中百分比），与 `↑N.k ↓N.k`（token 数）、
  `ctx N%`（窗口占比）三者单位各自明确；显示位置（STANDARD_BREAKPOINT 档）、
  降级顺序（窄带随其它统计一起丢弃）、配色（ok 绿）不变
<!-- lint-ack: decision-coverage — 由标签与档位场景覆盖 -->

## 边界

### 允许修改
- crates/shadow-tui/src/render/mod.rs（stats_spans 标签与关联断言）

### 禁止做
- 不改 cache_hit 的数据源与计算（150 的 provider 真值纪律不动）
- 不改统计降级顺序与硬底（model+ctx 恒显的 131 面不动）
- 不新增统计段（宽度预算不变）

## 完成条件

### Rule: hit-rate-label — 命中率标签可读

场景: 宽带呈现命中率（critical）
  标签: critical
  测试:
    过滤: test_status_pane_shows_hit_rate
    层级: 单元
  假设 稳态命中率 99%
  当 宽带 footer 渲染
  那么 呈现 `hit 99%` 且 60 列窄带随统计档一起丢弃

场景: 无命中率数据时不呈现段（空值失败路径）
  测试:
    过滤: test_render_footer_stats_model_ctx_always_visible
    层级: 单元
  假设 稳态窗口尚未形成（cache_hit 为 None）
  当 footer 渲染
  那么 无 `hit` 段输出（不呈现误导性 0%）且 model+ctx 硬底不受影响

## 排除范围

- 命中/未命中 token 数的展开显示（footer 宽度预算内另行定夺）
