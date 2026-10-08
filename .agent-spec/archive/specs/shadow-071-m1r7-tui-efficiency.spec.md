spec: task
name: "shadow-071-m1r7-tui-efficiency"
inherits: project
tags: [m1, review-fix, efficiency, done]
depends: [shadow-010-tui-framework, shadow-050-m1r4-tui-wiring]
estimate: 1d
---
## 意图

处置 M1 第七轮评审 2 项 shadow-tui 渲染效率存量（CONFIRMED）。(1) `wrapped_height`（render/mod.rs:516-524）
每次调用对全部缓冲行（至多 5000 条）+ 200 条通知重算 `chars().count()`，经 `content_paragraph` → `max_scroll`
（:661/663）在每次按键 / select 唤醒的绘制中被调用——长会话满缓冲时每帧 O(总缓冲字符数)（~500K chars/击键）重扫，
输入延迟随会话长度增长；(2) `tool_lines`（:697）每帧对每个展开卡片 `serde_json::to_string_pretty` 重序列化
参数，`content_paragraph`（:678）每帧对每条通知 `format!` 新建 String——输出与上一帧逐字节相同，纯按键路径
分配/序列化抖动。本合约把这三处缓存化，渲染输出逐帧不变。

## 已定决策

- `Model` 缓存 `wrapped_height`：按当前 `content_width` 缓存计算值，在 `push_delta` / 通知增删 / eviction /
  resize（`content_width` 变化）时失效；`wrapped_height()` 命中缓存返回，未命中才重算
- `ToolCard` 在 `toggle_tool` 展开切换时缓存 pretty-printed 参数行（一次 `to_string_pretty` 存入卡片），
  `tool_lines` 读取缓存行，不再每帧序列化
- `Notice` 存储预渲染行（构造时一次 `format!` 或等价），渲染直接取用，不再每帧构造 String
- 所有缓存仅加速；渲染输出（含滚动、展开、通知显示）逐字节不变

## 边界

### 允许修改
- crates/shadow-tui/src/render/mod.rs（Model / ToolCard / Notice 的缓存域与失效点及其测试）

### 禁止做
- 不改变任何渲染输出字节（宽度、滚动位置、展开卡片、通知文本均不变）
- 不改变 `Model` 的事件应用语义（push_delta / toggle_tool / resize 行为不变）
- 不改变 `content_width` 与 `max_scroll` 的计算语义（仅缓存其结果）
- 不把缓存逻辑写入事件消费路径之外（失效必须覆盖所有改变内容的入口）

## 完成条件

### Rule: render-cache-class — 渲染缓存化且失效完备（类级）

本规则把「渲染热路径（wrapped_height / 展开卡片参数 / 通知行）缓存化，且每个改变内容的入口都触发失效」
作为**一个类**约束：新增内容变更入口未接失效即违反；输出逐字节不变。

场景: 内容变更入口全部触发缓存失效（critical，结构守卫）
  标签: critical
  测试:
    过滤: test_render_cache_invalidated_on_all_mutation_sites
    层级: 单元
  当 扫描 Model 的全部内容变更入口（push_delta / 通知增删 / eviction / resize）
  那么 每个入口都会使 wrapped_height 缓存失效（无遗漏变更入口未接失效）

场景: 内容未变时连续渲染复用缓存（结构约束）
  测试:
    过滤: test_unchanged_render_reuses_cache
    层级: 单元
  当 内容未变的 Model 连续两次渲染（可观察重算调用计数）
  那么 第二次渲染不重算 wrapped_height / 不重序列化展开卡片参数（缓存命中）

### Rule: wrapped-height-cached-and-correct — wrapped_height 缓存且正确

场景: 内容变更后缓存失效、高度反映新内容（critical）
  标签: critical
  测试:
    过滤: test_wrapped_height_updates_after_push_delta
    层级: 单元
  假设 一个 Model 已缓冲若干文本并调用过 wrapped_height（已缓存）
  当 push_delta 追加多行后再调用 wrapped_height
  那么 返回值反映追加后的总高度（缓存已失效重算），非陈旧缓存值

场景: resize 后高度重算
  测试:
    过滤: test_wrapped_height_recomputes_on_resize
    层级: 单元
  假设 一个 Model 在窄宽度下已缓存 wrapped_height
  当 content_width 变化（resize）后再调用 wrapped_height
  那么 返回值按新宽度重算（换行行数变化被反映）

### Rule: tool-card-args-cached — 展开卡片参数缓存

场景: 展开卡片参数行缓存且不陈旧
  测试:
    过滤: test_tool_card_args_cached_and_not_stale
    层级: 单元
  假设 一张含参数对象的 ToolCard
  当 toggle_tool 展开后连续两次渲染 tool_lines
  那么 两次渲染行一致，且与 `serde_json::to_string_pretty(arguments)` 逐行一致（缓存输出 = 全量序列化输出）

### Rule: render-output-equivalent — 渲染输出不回归

场景: 多帧渲染输出与未缓存基线一致（回归）
  测试:
    过滤: test_render_output_equivalent_across_frames
    层级: 单元
  假设 一个含文本、展开卡片与通知的 Model
  当 连续绘制多帧
  那么 每帧渲染输出与未缓存语义基线逐字节一致（无残留、无陈旧内容）

### Rule: unknown-card-cache-safety — 未知卡片操作不污染缓存

场景: 对未知 call_id 展开/折叠不污染缓存（错误路径）
  测试:
    过滤: test_toggle_unknown_card_does_not_poison_cache
    层级: 单元
  假设 一个已缓存 wrapped_height 与若干卡片参数的 Model
  当 对不存在的 call_id 调用 toggle_tool
  那么 操作安全无副作用（不 panic、不新增卡片、不篡改既有缓存），后续 wrapped_height 与 tool_lines 输出不变

## 排除范围

- TUI 输入事件循环 / select 结构（合约 050 覆盖）
- 会话渲染的事件折叠与滚动语义（合约 010/050 覆盖）
- CLI 层 resume 读取效率（合约 070 覆盖）
