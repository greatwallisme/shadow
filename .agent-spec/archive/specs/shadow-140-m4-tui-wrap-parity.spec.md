spec: task
name: "shadow-140-m4-tui-wrap-parity"
inherits: project
tags: [m4, fix, tui, correctness, done]
depends:
  - shadow-131-m4-tui-visual-overhaul
  - shadow-137-m4-reasoning-persistence
estimate: 0.5d
---

## 意图

137 评审五条发现批量闭环。核心一条经探针实证（临时集成测试，已删）：`wrapped_height`
行数估算用 `ceil(格元/宽)` 硬换行，与 `content_paragraph` 实际渲染的 ratatui 0.29
`WordWrapper { trim: false }` 词边界换行不同源——宽 60 语料估算 61 行 vs 实际渲染
100 行，auto-follow 与手动滚动同被钳在 max_scroll=51，长思考流尾部约 43 行永久不可达；
多行 User 文本把 `\n` 当 1 格计数、Notice 估算漏掉 `· ` 前缀属同族偏差。其余四条：
Reasoning 臂每次 delta 全量重建行文本（O(n²)、无缓存复用，姊妹 Assistant 臂有
OnceLock 缓存）、结构守卫 `test_render_cache_invalidated_on_all_mutation_sites`
站点清单缺新增的 `apply_reasoning_delta`、core 发射点注释残留已被决策变更废除的
「it is never rendered」、137 已定决策的变体形状表述（`{ source, rendered }` +
「Model 私有单标志」）与实现（三字段变体 + 块级 closed 标志）漂移。

## 已定决策

<!-- lint-ack: decision-coverage — 文档同步两项（core 注释、137 表述校正）为注释/规格文本级变更，无行为可测，不设场景 -->

- **换行计数单源（估算侧对齐渲染侧）**：新增 `word_wrap_rows`（按 `&str` 段迭代器
  接口，段拼接视为一条逻辑行），逐字符忠实复刻 ratatui 0.29
  `WordWrapper { trim: false }` 状态机——词边界断行、断行时丢弃待写空白（源码
  `pop_front` 语义）、零宽字符不计入溢出判定、全空白行与空行各计一行。四臂全部改用：
  User 按 `\n` 切行并计入 `› `/续行缩进前缀，Assistant 计入 markdown 渲染行各 span
  拼接流，Notice 计入 `·/⚠/✖ ` 前缀，Reasoning 计入 `reasoning_row_texts` 行。
  **不改渲染路径**：Paragraph `Wrap { trim: false }` 原样，观感零变化，仅滚动界由
  系统性偏小变为精确。选估算侧对齐而非渲染侧 `wrap_cells` 硬换行预切——后者把词边界
  换行改成逐格截断（观感变更、波及 golden 帧），违背「观感必须自动化测试钉死」纪律
- **e2e 奇偶守卫**：TestBackend 高窗（滚动为 0）渲染四族块混合语料（英文散文/CJK/
  超长 token/多行用户输入/markdown 列表/info+warn 通知），断言内容区最后非空行位置
  == `header+sep+wrapped_height-1`。ratatui 升级若改变换行语义，该守卫先红（守卫钉
  语义形状，防两套实现漂移）
- **Reasoning 缓存同构**：变体缓存从 `OnceLock<Vec<Line<'static>>>` 改为
  `OnceLock<Vec<String>>`（`reasoning_row_texts` 单源行文本）：`wrapped_height` 与
  `content_lines` 共享同一次种子，追加仍 `take()`——流式期间每 delta 至多重算一次
  而非每次全量重建，O(n²) 消除；样式在绘制时施加（每帧克隆 String 的成本与原实现
  克隆 styled Line 持平）。**不加尺寸上限**：思考文本本就进入模型上下文、受窗口约束
<!-- lint-ack: observable-decision-coverage — 缓存同构的可观察行为即「流式增量与一次性等效」，由 Rule reasoning-cache 的 test_reasoning_streaming_height_matches_single_shot 场景覆盖；linter 关键字关联未命中该跨 Rule 引用 -->
- **守卫站点补全**：结构守卫站点清单加入 `fn apply_reasoning_delta`，使「所有内容
  变异路径必失效 wrapped_height 缓存」的不变量重新覆盖最热路径
- **文档同步收尾**：core 发射点注释改为「持久化为事件供 resume 重建 replay 字段，
  且 TUI 以 dim 时间线块渲染（140 前的 137 决策变更）；永不并入可见正文」；137 已定
  决策变体形状补 `closed` 字段、「Model 私有单标志」改为块级 closed 标志的准确机制
  表述（仅 back 块可追加；任何非 reasoning 事件置 closed）

## 边界

### 允许修改
- crates/shadow-tui/src/render/mod.rs（`word_wrap_rows`、四臂估算、Reasoning 变体
  缓存类型与绘制映射、守卫站点清单、相关测试）
- crates/shadow-core/src/agent/mod.rs（仅 ReasoningDelta 发射点注释）
- specs/shadow-140-*.spec.md（本合约自身）、specs/shadow-137-*.spec.md（已定决策
  表述校正，行为语义零变化）

### 禁止做
- 不允许改变渲染路径的换行算法与观感（Paragraph `Wrap { trim: false }` 不动，
  既有 golden 帧断言逐字节不变）
- 不允许给 reasoning/assistant source 引入截断上限或改变 TextBuffer 上限语义
- 不允许动事件词汇/wire 形状/audit/server/webui 对 `reasoning_delta` 的既有行为
- 不允许动 135/136 的 effort 接线与能力位门控语义
- 不允许用 unwrap()/todo!()

## 完成条件

### Rule: wrap-parity — 估算与渲染同源
场景: 四族块混合语料奇偶一致（critical）
  标签: critical
  测试:
    过滤: test_wrapped_height_matches_rendered_rows_all_blocks
    层级: 单元
  假设 模型含英文散文/CJK/超长 token 的 Reasoning、多行英文散文的 Assistant markdown、
  多行 User 输入与 info/warn Notice
  当 以 TestBackend 高窗渲染一帧（滚动为 0）
  那么 内容区最后非空行位置 == header+sep+wrapped_height-1

场景: 多行用户输入逐行计数
  测试:
    过滤: test_user_multiline_wrapped_height_per_line
    层级: 单元
  假设 User 块含 100 条短行（每行远窄于窗宽）
  当 读取 wrapped_height
  那么 高度恰为 100（旧行为按字符数 ceil 远小于此）

### Rule: reasoning-cache — 流式增量成本
场景: 多 delta 流式高度与一次性等效
  测试:
    过滤: test_reasoning_streaming_height_matches_single_shot
    层级: 单元
  假设 模型 A 逐条 apply 三段 reasoning delta（行文本缓存随每次追加 take 后由
  wrapped_height 与渲染共享重建），模型 B 一次性 apply 等价拼接文本
  当 比较两者 wrapped_height
  那么 逐字节相等（缓存 take/重建不产生陈旧或重复计数）

场景: 守卫覆盖 reasoning 变异站点
  测试:
    过滤: test_render_cache_invalidated_on_all_mutation_sites
    层级: 单元
  假设 结构守卫扫描非测试源码的变异站点清单
  当 清单含 `fn apply_reasoning_delta`
  那么 该函数体必须调用 invalidate_wrapped_height（既有守卫语义扩展到新站点）
