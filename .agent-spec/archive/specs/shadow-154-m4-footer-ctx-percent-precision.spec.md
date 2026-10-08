spec: task
name: "shadow-154-m4-footer-ctx-percent-precision"
inherits: project
tags: [m4, review-fix, tui, done]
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

2026-08-25 复审（/code-review max）证实三处首版缺口并由本合约原地吸收：
极窄终端下十进制段加宽使「model+ctx 永不丢弃」硬地板超出可用宽度、尾部
`%` 被 ratatui 裁剪（宽 20 可复现）；色阶用向下取整千分比比较 700/900，
「严格大于」语义在 (90.0%,90.1%) 区间被截断吞掉；结构守卫仅封
`.checked_div(model.stats.ctx_window)` 单一字面量、裸除法改写可静默绕过。

2026-09-10 用户变更（原地修订）：ctx 显示精度由「<10% 一位小数 / ≥10% 整数」
的分段制改为全带一位小数（如 "55.0%"、"100.0%"）。用户报告 ≥10% 带的整数
显示吞掉亚百分点移动——967K 窗口下整数带需 ~9.7K token 才动一格，读数
观感迟滞；全带 tenths 消除分段跳变。恰满窗随全带规则显示 "100.0%"（用户
定夺），131 硬地板最宽形态 17→19 列由 footer_line 动态计价自然容纳（地板
算术是「测量而非假设」）。窄带紧凑形态不变（用户定夺：宽度分档测试与
131 硬地板预算零改动）。

## 已定决策

- 单源纯函数：shadow-tui::render 新增 `format_ctx_percent(used: u64,
  window: u64) -> Option<String>`，footer stats_spans 是唯一生产消费者；
  禁止第二处百分比计算
- 显示规则（round-half-up，2026-09-10 用户变更全带一位小数）：全部使用率
  带均显示一位小数（"1.0%"、"5.2%"、"55.0%"、"100.0%"）；used>0 时结果
  下限 "0.1%"——正使用率永不因截断显示为 0%；used=0 显示 "ctx 0%"
  （真零与正使用量在视觉上区分，整数 "0%" 保留）
- 边界语义：window=0 时返回 None（段落不渲染，沿用现行 checked_div None
  行为，无除零 panic）；used>window 封顶 "100.0%"；带边钉死——9.999% 按
  一位小数舍入显示 "10.0%"，属数学上正确的舍入结果，钉为预期行为非缺陷
  （测试固定；原 t∈[9950,9999] 分段边界随分段制一并消失，场景保留验证
  连续 tenths 公式的舍入正确性）
<!-- lint-ack: decision-coverage — 由除零保护、超窗口封顶与带边钉死三场景覆盖 -->
- 色阶阈值与显示解耦且严格大于无损：warn/error 判定改用向上取整千分比
  `used.saturating_mul(1000).div_ceil(window)` 封顶 1000 后与 700/900 严格
  比较——ceil 使「真比率 >90% 才 error、>70% 才 warn」在整数域无损表达：
  (90.0%,90.1%) 不再被向下截断吞掉而漏 error；恰 90.0% 落 warn（其值确实
  大于 70%）、恰 70.0% 无色，与阈值语义一致
- 窄带降级保硬地板（2026-09-10 用户定夺维持不变）：width <
  NARROW_BREAKPOINT 时 ctx 标签退化为紧凑形态——亚 1% 正使用率显 "<1%"
  （下限语义保留、不复活 0% 谎报），其余四舍五入取整（"5%"、"52%"、
  "100%"）——同时提示语与统计区之间的固定三空格间隔在窄带一并收窄为单
  空格（与既有段间单空格哲学一致）；两措合并使硬地板最大宽度低于 131
  契约旧形状，极窄终端尾部 `%` 不再被裁剪；width >= NARROW_BREAKPOINT
  维持完整十进制规则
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

场景: 整数区一位小数（2026-09-10 全带 tenths 修订）
  测试:
    过滤: test_ctx_percent_integer_band
    层级: 单元
  当 format_ctx_percent(500_000, 967_000) 计算
  那么 返回 51.7%（51.708% 四舍五入一位小数）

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

场景: 带边 10.0% 钉死
  测试:
    过滤: test_ctx_percent_band_edge_ten_point_zero
    层级: 单元
  当 format_ctx_percent(9_999, 100_000) 计算（9.999%）
  那么 返回 10.0%（连续 tenths 公式的舍入正确性在原分段带边处钉死）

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
  那么 返回 100.0%（全带 tenths 制式下的封顶形态）

场景: footer 渲染集成真实形状
  测试:
    过滤: test_footer_renders_decimal_ctx_real_shape
    层级: 单元
  假设 UiStats { ctx_used: 9_536, ctx_window: 967_000 } 注入 Model
  当 render_lines 渲染 footer
  那么 footer 含 ctx 1.0% 读数（防公式回归的渲染面断言）

场景: 极窄终端标签降级不裁百分号（critical）
  标签: critical
  测试:
    过滤: test_ctx_percent_sub_one_percent_visible
    层级: 单元
  当 以宽 20 列与 30 列分别渲染 sub-1%、sub-10% 与越窗三档 usage
  那么 窄带标签退化为整数百分比或小于 1% 的下限标记、行尾百分号完整可见
  且无裁剪，亚 1% 正使用率不显示为 0%

场景: 百分比单源结构守卫
  测试:
    过滤: test_no_second_ctx_division_structural
    层级: 守卫
  假设 crates/shadow-tui/src/render/mod.rs 生产段源码
  当 扫描百分比计算形态
  那么 不存在对 ctx_window 的第二处除法形态——checked_div 字面量、裸除法
  `/ model.stats.ctx_window`、乘百截断 `* 100` 组合均在禁用清单内
  （stats_spans 经 format_ctx_percent 取值，色阶经 ceil 千分比比较）

场景: 色阶千分比阈值边界
  测试:
    过滤: test_ctx_color_thresholds_permille
    层级: 单元
  当 分别以 usage 69_900/70_000/70_100/89_900/90_000/90_100 六档构造
  stats 于 window=100_000 下渲染
  那么 无色/无色/warn/warn/warn/error——恰 70.0% 无色、恰 90.0% 落 warn、
  (90.0%,90.1%) 区间即 error 且不受显示舍入影响
