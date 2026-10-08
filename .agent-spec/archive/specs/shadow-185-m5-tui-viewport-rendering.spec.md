spec: task
name: "TUI 视口切片渲染（长会话流式 CPU 根治）"
inherits: project
tags: [tui, performance, rendering, done]
depends: [shadow-176-m4-tui-render-discipline]
estimate: 1d
---

## 意图

长会话（200 块封顶）流式输出期间，渲染每帧以 10Hz 对全部时间线块做全量文本
wrap/克隆（perf 实证：grapheme 迭代 28.7% + WordWrapper ~16% + malloc/free ~9%，
流式瞬时 ~25% 单核），历史越长每帧越贵。合约 176 修了唤醒频率（900 画/s → 10Hz），
但每帧成本仍是 O(全部历史块)；本合约把每帧渲染成本降到与历史长度无关：
逐块缓存换行行数、按累积高度只构建与视口相交的块（codex 同型架构，
`chatwidget/rendering.rs` 的 per-cell `rendered_height` 缓存 + 视口渲染）。

## 已定决策

- 逐块行数缓存：`TimelineBlock` 的每个变体（含 Tool 卡）持有自己的行数缓存
  （`Cell<Option<(u16 width, usize rows)>>`）；块内容不变且宽度不变时，
  高度求和路径零重新 wrap。缓存键为宽度（resize 全体失效属正确语义）。
  Tool 卡行族依赖 expanded/result/notices 状态，这些 mutation 站点同样失效
  对应卡（185 修订：评审发现 Tool 臂无缓存使 tool 重会话残留 O(历史) wrap）。
  验证场景：缓存命中时求和零重算 / 宽度变化使全部块缓存失效。
- 块级缓存的失效遵循 071 同源清单：`flush_text` 尾块、`apply_reasoning_delta`
  尾块、tool card 结果/展开/通知附加、bash exec 追加等 mutation 站点各自失效
  对应块（结构守卫 `test_block_cache_invalidated_on_all_mutation_sites` 表驱动钉住，
  断言各站点真实调用 `height.invalidate()`（单块失效），非仅全局失效）。
- 视口切片构建：`content_lines` 逐块累积高度，从底部（follow 钉底）或 scroll
  锚定，只对与视口相交的块调用既有行构建；视口上方块零构建零 wrap
  （`test_viewport_slice_builds_only_visible_blocks` 探针计数断言，探针构建范围
  与生产 `viewport_lines` 一致：从跨界块走到视口底，非仅首个相交块）。
  总行数求和走 `wrapped_height` 记忆值，不逐块重走（同帧同值不二算）。
- measure 与 render 共享一次构建：`measured_content_height` 只读块级缓存求和，
  `content_paragraph` 是每帧唯一的行构建点
  （`test_measure_uses_block_cache_not_full_build` 结构守卫）。
- `wrapped_height`/`max_scroll`/`follow` 的语义与数值不变（071/052/140 红线），
  渲染输出与全量构建逐字节一致（golden 对照场景钉住）。
- 渲染节律不动（176 既有 `render_policy` 测试保持原样即为本决策的持续验证面）：
  `render_policy`/ticker 100ms 属 176 域，本合约零触碰。

## 边界

### 允许修改
- crates/shadow-tui/src/render/mod.rs（`TimelineBlock` 变体缓存域、`wrapped_height`、
  `content_lines` 视口化、`measured_content_height`、mutation 失效站点、相关测试）
- crates/shadow-cli/tests/pty_e2e.rs（仅当需要加 CPU/渲染上界集成断言时）
- specs/shadow-185-m5-tui-viewport-rendering.spec.md（本合约自身）

### 禁止做
- 不改变任何渲染输出字节（视口内行、滚动位置、展开卡片、通知文本、
  光标位置与现状逐字节相同；既有 golden 帧断言全部保持通过）
- 不改变 `wrapped_height`/`max_scroll`/`follow` 的计算语义（071/052/140 合约红线；
  仅允许改变其求值成本）
- 不引入新的渲染节流/频率调整（176 的 `render_policy` 及其测试不动）
- 不给 `TimelineBlock` 引入内容截断或数量上限变化（`MAX_TIMELINE_BLOCKS=200` 不动）
- 不动 shadow-cli 事件循环的消费语义（interactive.rs 只允许因 API 改名的机械适配）

## 排除范围

- 光标闪烁（Round 2 独立诊断，另行合约）
- 启动速度优化（Round 3，参考 codex 启动优化）
- MCP 子进程 CPU（已实测排除：稳定 0.0%，且 top 不归入 shadow 主进程）
- webui/serve 面的渲染路径

## 完成条件

### Rule: block-height-cache — 逐块行数缓存与失效
场景: 缓存命中时求和零重算
  测试:
    过滤: test_block_height_cache_hit_no_rewrap
    层级: 单元
  假设 一个含 user/assistant/reasoning/tool/notice/bash_exec 各至少一块的 Model 已在某宽度下完成一次高度求值
  当 再次以同宽度求 `wrapped_height` 且无任何块 mutation
  那么 两次求值之间零次 wrap 计算（用与 071 同型的探针：`TimelineBlock` 行数缓存的 debug 句柄断言命中）

场景: 流式尾块增长只失效尾块
  测试:
    过滤: test_streaming_growth_invalidates_tail_block_only
    层级: 单元
  假设 200 块历史 + 尾部 assistant 块流式中（多次 text_delta flush）
  当 新增 delta 触发 flush_text
  那么 历史块（非尾部）的行数缓存全部保持命中
  并且 全局 wrapped_height 仅因尾块行数变化而变化

场景: mutation 站点清单完备（结构守卫）
  测试:
    过滤: test_block_cache_invalidated_on_all_mutation_sites
    层级: 单元
    替身: 无（表驱动断言直接驱动真实 Model）
  假设 渲染层存在既有的 mutation 失效站点清单（071 全局失效的同源清单）
  当 任何改变块内容的路径执行
  那么 对应块的行数缓存被失效（表驱动：tool result 落地/卡片展开/通知附加/
  bash exec 追加/reasoning 追加/assistant 流式追加，逐站点断言）

场景: 宽度变化使全部块缓存失效（失败路径）
  测试:
    过滤: test_resize_invalidates_block_cache
    层级: 单元
    替身: 无（直接驱动 Model 断言缓存状态）
  假设 某 Model 的全部块在宽度 100 下缓存了行数
  当 宽度变为 80（resize）
  那么 每个块的行数缓存失效并按新宽度重算
  并且 重算后的高度与一个全新的、从未缓存过的 Model 在宽度 80 下
    全量求值的结果相等（逐块行数逐一相等，非仅总和不小于）

### Rule: viewport-slice — 视口切片构建
场景: 视口切片只构建相交块
  测试:
    过滤: test_viewport_slice_builds_only_visible_blocks
    层级: 单元
  假设 200 块历史、视口高度 40 行、follow 钉底
  当 渲染一帧
  那么 构建的行总数不超过视口行数与一个跨界块的行数之和
  并且 视口上方块零行构建（探针计数断言）

场景: 渲染输出与全量构建逐字节一致
  测试:
    过滤: test_viewport_slice_matches_full_build_bytes
    层级: 单元
    替身: ratatui TestBackend golden 对照
  假设 同一 Model（多块、多类型、含展开卡片与 CJK wrap）在同宽度下
  当 分别用视口切片路径与旧式全量构建 + scroll 路径渲染
  那么 两者视口内输出行逐字节相同（golden 对照）

场景: measure 与 render 单帧单次构建
  测试:
    过滤: test_measure_uses_block_cache_not_full_build
    层级: 单元
  假设 任意 Model
  当 一帧渲染完成
  那么 measured_content_height 的求值只读块级缓存求和
  并且 全帧行构建调用次数为 1（结构守卫：measured_content_height 不再调用 content_lines）

### Rule: streaming-cpu-bound — 长会话流式 CPU 上界
场景: 长会话流式 CPU 显著下降（集成，pty_e2e）
  测试:
    过滤: test_long_session_streaming_cpu_bounded
    层级: 集成
    替身: mock SSE 网关（burst_gateway 同型）
  假设 200 块历史的会话在 mock 网关以 ~300 deltas/s 流式
  当 采样一段流式窗口的 /proc/<pid>/stat utime+stime 时钟节拍
    （字段序按 proc(5)：消费 state/ppid 后第 9/10 个字段为 utime/stime；
    度量必须是 CPU 节拍，不得混入缺页计数）
  那么 单核占用低于基线数字的一半（基线与修复后数字写入测试注释：
  修复前 ~9.5%（12s 窗口），修复后目标 <5%）
  并且 阈值按构建 profile 分档（release 基线标定；dev 构建放宽档位或
    标注 release-only，避免 dev 假失败）
  并且 网关帧序为发送序（head → deltas → tail → usage → finish，
    finish 最后到达作为被断言的不变量，防 Vec::pop 倒放回归）
  并且 测试使用的临时项目目录随测试结束清理（RAII guard，
    不以裸 PID 键残留会话数据）
