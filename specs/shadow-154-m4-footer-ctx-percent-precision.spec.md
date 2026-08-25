spec: task
name: "shadow-154-m4-footer-ctx-percent-precision"
inherits: project
tags: [m4, review-fix, tui]
depends:
  - shadow-131-m4-tui-visual-overhaul
  - shadow-144-m4-model-limits-configurable
estimate: 0.5d
---

## 意图

处置用户实测 finding（2026-08-24）：状态栏 ctx 数值一直显示为 0%。根因是
footer 的百分比计算 `ctx_used.saturating_mul(100).checked_div(ctx_window)`
为整数除法直接截断——144/147 落地后 deepseek 有效窗约 967K，任何低于窗口
1%（<9,670 token）的使用率全部截断成 "ctx 0%"；用户真实会话估算仅 9,536
token，恒显 0%。数据面（refresh_stats 的消息估算与窗口解析）本身有值，
问题纯在显示公式精度。本合约把 ctx 百分比改为带小数的舍入显示，使亚 1%
使用率可见、1M 窗口时代的读数恢复信号意义。

## 已定决策

- 单源纯函数：shadow-tui::render 新增 `format_ctx_percent(used: u64,
  window: u64) -> Option<String>`，footer stats_spans 是唯一生产消费者；
  禁止第二处百分比计算
- 显示规则（round-half-up）：使用率 <10% 显示一位小数（如 "1.0%"、
  "5.2%"），>=10% 显示整数（如 "52%"）；used>0 时结果下限 "0.1%"——
  正使用率永不因截断显示为 0%；used=0 显示 "ctx 0%"
- 边界语义：window=0 时返回 None（段落不渲染，沿用现行 checked_div None
  行为，无除零 panic）；used>window 封顶 "100%"
<!-- lint-ack: decision-coverage — 由除零保护与超窗口封顶两场景覆盖 -->
- 色阶阈值与显示解耦：warn/error 判定改用千分比整数
  `used.saturating_mul(1000)/window` 与 700/900 比较，判定精度高于显示
  舍入，边界不因四舍五入抖动；阈值数值本身不变
- 数据面不动：refresh_stats 的 estimate_tokens_messages（098 CJK 加权）
  与 effective_window 解析（144/147）零改动

## 边界

### 允许修改
- crates/shadow-tui/src/render/mod.rs

### 禁止做
- 不改动 refresh_stats / UiStats 数据装配（interactive.rs 零修改）
- 不改 fmt_tokens 的 k 制规则与 ↑/↓ token 流显示（150 面）
- 不以配置键或环境变量切换百分比制式（单一显示规则，无开关）
- 不在 footer 之外新增 ctx 百分比消费点（WebUI/server 不做镜像）

## 排除范围

- WebUI/server 侧上下文占用呈现
- 压缩触发阈值口径（autocompact_threshold 不动）
- 回合进行中的 footer 实时刷新——run future 以 &mut AgentLoop 跨 select 臂
  固定借用（149 架构不变量），ticker 臂无法读取消息估算；同帧刷新需执行器
  借用重构，另行立项。本合约交付后回合边界处的读数即时性与精度已恢复
- token 估算器精度改进（098 面不重开）

## 完成条件

### Rule: percent-precision — 亚 1% 可见与舍入显示

场景: 真实形状亚 1% 使用率不再为零（critical）
  标签: critical
  测试:
    过滤: test_ctx_percent_sub_one_percent_visible
    层级: 单元
  当 format_ctx_percent(9_536, 967_000) 计算（用户实测会话形状）
  那么 返回 1.0% 而非显示为零

场景: 一位小数区中值
  测试:
    过滤: test_ctx_percent_decimal_band
    层级: 单元
  当 format_ctx_percent(50_000, 967_000) 计算
  那么 返回 5.2%（5.17% 四舍五入一位小数）

场景: 整数区四舍五入
  测试:
    过滤: test_ctx_percent_integer_band
    层级: 单元
  当 format_ctx_percent(500_000, 967_000) 计算
  那么 返回 52%（51.7% 四舍五入取整）

场景: 精确百分之一边界
  测试:
    过滤: test_ctx_percent_exact_one_percent_boundary
    层级: 单元
  当 format_ctx_percent(9_670, 967_000) 计算
  那么 返回 1.0%（恰在一位小数带的上边界仍稳定显示）

场景: 零使用率为真零
  测试:
    过滤: test_ctx_percent_zero_usage_is_zero
    层级: 单元
  当 format_ctx_percent(0, 967_000) 计算
  那么 返回 0%

场景: 正使用率下限保护
  测试:
    过滤: test_ctx_percent_tiny_usage_floor
    层级: 单元
  当 format_ctx_percent(500, 967_000) 计算（0.05%，不足一个千分之一档）
  那么 返回 0.1%（下限封底，正使用率绝不显示为零）

### Rule: percent-edge — 除零/越界与守卫

场景: 零窗口无 panic 且段落不渲染（critical）
  标签: critical
  测试:
    过滤: test_ctx_percent_zero_window_no_panic
    层级: 单元
  当 以 window=0 构造 UiStats 并在 120/60/30 列三宽度渲染
  那么 ctx 段落缺席、返回 None、全程无 panic

场景: 超窗口封顶百分之百
  测试:
    过滤: test_ctx_percent_over_window_caps_at_100
    层级: 单元
  当 format_ctx_percent(1_100_000, 967_000) 计算（压缩前瞬态越窗）
  那么 返回 100%

场景: footer 渲染集成真实形状
  测试:
    过滤: test_footer_renders_decimal_ctx_real_shape
    层级: 单元
  假设 UiStats { ctx_used: 9_536, ctx_window: 967_000 } 注入 Model
  当 render_lines 渲染 footer
  那么 footer 含 ctx 1.0% 读数（防公式回归的渲染面断言）

场景: 百分比单源结构守卫
  测试:
    过滤: test_no_second_ctx_division_structural
    层级: 守卫
  假设 crates/shadow-tui/src/render/mod.rs 生产段源码
  当 扫描百分比计算形态
  那么 不存在对 ctx_window 的第二处直接除法（stats_spans 经
  format_ctx_percent 取值，色阶经千分比整数比较）

场景: 色阶千分比阈值边界
  测试:
    过滤: test_ctx_color_thresholds_permille
    层级: 单元
  当 分别以千分比 699/701/899/901 四档构造 stats 渲染
  那么 无色/warn/warn/error 与旧阈值语义一致且不受显示舍入影响
