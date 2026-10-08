spec: task
name: "shadow-096-m3-anthropic-tools-wire-translation"
inherits: project
tags: [m3, review-fix, provider, anthropic, class-level, done]
depends: [shadow-095-m3-idle-message-single-source-and-retry-loop-hygiene]
estimate: 2d
---

## 意图

处置 M3 六轮评审确认的最高危类级缺陷：**anthropic 适配器把 core 生成的
OpenAI 形状工具表逐字透传到 Messages API 的 `tools` 数组**，导致所有携带工具的
生产 Anthropic 请求必以 400 失败。

`ToolRegistry::schema()`（tools/mod.rs:292-306）产出 OpenAI 兼容形状：

```json
[{ "type": "function",
   "function": { "name": ..., "description": ..., "parameters": ... } }]
```

`AgentLoop::build_request`（agent/mod.rs:929）把该数组原样放入 `request.tools`；
anthropic `build_body`（mod.rs:423-434）`tool_table.push(tool.clone())` **无任何形状
转换**直接透传。Messages API 的 `tools` 要求 `{ name, description, input_schema }`
——顶层 `name` 缺失、出现非法的 `type`/`function` 包装键，必返回
`invalid_request_error`。warm_up 同样 400（回退后真实请求再 400）。

**掩盖原因（测试形状 ≠ 生产形状）**：anthropic 测试夹具（tests.rs:41-46）手写
`{"name","description","input_schema"}` 的 Anthropic 形状喂入 `build_body`，从不
喂 core 真实产出的 OpenAI 形状，因此测试从没走到生产 wire 形状——缺陷在测试
绿、生产 400 下完全不可见。本合约把「工具表必须翻译为 Anthropic wire 形状 +
测试必须用生产形状夹具 + 禁止逐字透传」固化为类级不变量。

## 已定决策

- **工具表翻译单源函数**：anthropic `mod.rs` 新增
  `fn translate_tools(tools: &[Value]) -> Vec<Value>`，把每条
  `{ "type": "function", "function": { "name", "description", "parameters" } }`
  翻译为 `{ "name", "description", "input_schema" }`：
  - `name` 取 `function.name`（缺失视为非法输入 → 返回空表并弃用该工具，绝不透传）
  - `description` 取 `function.description`
  - `input_schema` 取 `function.parameters`
  - 保留 Anthropic 已形工具透传（调用方已给 `{name,input_schema}` 时不二次包装）
  - 翻译发生在 `body["tools"]` 赋值处，替代当前的 `tool_table.push(tool.clone())`
  - `map_messages` 之外的工具 marker（`apply_cache_control` 于最后一个工具块）在
    翻译**之后**施加，落点在 Anthropic 形状的工具对象上
    （钉定场景：`test_translate_tools_production_shape`、`test_wire_tools_no_function_wrapper`、
    `test_end_to_end_anthropic_wire_tools`、`test_skip_cache_write_tools_translated_marker`）
<!-- lint-ack: observable-decision-coverage — 该可观测行为由场景「skip_cache_write 变体工具 marker 落在翻译后形状（critical）」（test_skip_cache_write_tools_translated_marker）显式钉定，matcher 未关联行文同义表述 -->
- **测试夹具改为生产形状**：anthropic `tests.rs` 的 `request()` 工具夹具改为
  喂入 core 真实产出的 OpenAI 形状 `{type,function:{...}}`，使测试覆盖生产 wire
  路径；新增断言：`build_body`/`build_body+skip_cache_write` 输出的 `body["tools"]`
  **不存在** `"type":"function"` 包装键、每条含顶层 `name` 与 `input_schema`。
- **端到端接线守卫**：新增测试从 `ToolRegistry` 构建真实 OpenAI 形状工具表 →
  `build_request` 形状 → anthropic `build_body` → 断言输出为合法 Messages API 工具
  形状（缺 name 即守卫失败）。这封闭「测试夹具用手写形状掩盖缺陷」的复发面。
- **warm_up 复用同一翻译**：warm_up 经 `build_body` 构造 body，翻译函数一处生效，
  不另写第二套转换（避免两处漂移）。
- **失败的翻译输入**：对缺少 `name`/`function` 的畸形工具条目，不 panic、不透传，
  跳过该条目（等价于该工具未注册）——反射「未知工具」的宽容降级，而非崩溃。
- 零回归纪律：028 既有场景原样通过——`test_tools_breakpoint_on_last_tool`、
  `test_normal_request_marker_last`、`test_skip_cache_write_no_message_marker`[096 修订 2026-09-11 随 190：两测试名随 marker 根治更名]、
  `test_static_core_cache_control`、`test_max_tokens_zero_warmup_body`、
  `test_anthropic_warm_up_invoked_production`、`test_warmup_passes_strict_endpoint`。
  这些场景若断言工具表元素数/内容，须与翻译后语义一致。
<!-- lint-ack: decision-coverage — 零回归条引用的测试多属 028 合约自身场景面（由 028 lifecycle 守护）；本合约本地钉定为 028 工具场景零回归（test_tools_breakpoint_on_last_tool） -->

## 边界

<!-- lint-ack: decision-coverage — 翻译单源决策由 tools-translation-single-source 场景覆盖（生产形状侧 + wire 形状侧同一函数）；测试夹具改生产形状决策由
production-shape-fixture 场景覆盖；端到端接线决策由 end-to-end-wire-shape 场景
覆盖；决策关键词为技术中文表述未被 matcher 识别；零回归纪律由各 Rule 的零回归
场景覆盖 -->

### 允许修改
- crates/shadow-provider/src/anthropic/mod.rs（translate_tools 函数 + build_body
  消费 + 工具 marker 施加时序）
- crates/shadow-provider/src/anthropic/tests.rs（request() 夹具改生产形状 + 新断言
  + 端到端接线守卫测试）
- crates/shadow-provider/src/lib.rs 或能力模型若需暴露工具形状抽象（仅当复用需要）

### 禁止做
- 不允许把 OpenAI 形状 `{type,function}` 逐字透传到 `body["tools"]`（本合约要消除
  的核心缺陷——透传即半完成形态）
- 不允许 test 夹具仍用手写 Anthropic 形状（必须用 core 生产形状，否则缺陷再被掩盖）
- 不允许在 `translate_tools` 之外另建第二套工具转换（warm_up 与真实请求必须复用同
  一函数，两套即漂移）
- 不允许用 `unwrap`/`expect` 处理畸形工具条目（须跳过降级，不 panic）
- 不改 Messages API 工具语义（`name` 必填、`input_schema` 必填、不引入
  `function` 包装）
- 不改 `map_messages` 的消息翻译逻辑（本合约只负责工具 wire 形状）
- 不新增依赖

## 完成条件

### Rule: tools-translation-single-source — 工具表翻译单源且产物合法

场景: 生产形状工具表翻译为 Anthropic wire 形状（critical）
  标签: critical
  测试:
    过滤: test_translate_tools_production_shape
    层级: 单元
  假设 core `ToolRegistry::schema()` 产出的 OpenAI 形状数组
    每条含 type/function.name/function.description/function.parameters
  当 translate_tools 处理该数组
  那么 输出每条为 `{ name, description, input_schema }`
  并且 output_schema == 输入的 function.parameters
  并且 输出不含 "type":"function" 包装键

场景: skip_cache_write 变体工具 marker 落在翻译后形状（critical）
  测试:
    过滤: test_skip_cache_write_tools_translated_marker
    层级: 单元
  假设 CacheControlOptions { skip_cache_write: true }
  当 build_body 处理生产形状工具表
  那么 body["tools"] 为翻译后形状且最后一个工具带 cache_control
  并且 该工具仍是 Anthropic 形状（含顶层 name 与 input_schema）

场景: 畸形工具条目跳过降级不 panic
  测试:
    过滤: test_malformed_tool_entry_skipped
    层级: 单元
  假设 工具表中某条缺 function 或 function.name 为空
  当 translate_tools 处理
  那么 该条被跳过（不 panic、不透传）
  并且 其余合法条目正常翻译

### Rule: production-shape-fixture — 测试夹具用生产形状，掩盖面封闭

场景: request() 夹具改为 core 生产形状（critical）
  标签: critical
  测试:
    过滤: test_request_fixture_is_production_shape
    层级: 单元
  当 审查 anthropic tests.rs 的 request() 工具夹具
  那么 该夹具为 OpenAI 形状 `{ "type":"function", "function":{ ... } }`
  （与 ToolRegistry::schema 产物同形）
  并且 不存在手写 Anthropic 形状顶层 `input_schema` 的夹具

场景: 断言 wire 无 function 包装键（critical）
  标签: critical
  测试:
    过滤: test_wire_tools_no_function_wrapper
    层级: 单元
  假设 生产形状工具表
  当 build_body 输出 body["tools"]
  那么 body.to_string() 不含 `"type":"function"`
  并且 每条含顶层 "name" 与 "input_schema" 键

### Rule: end-to-end-wire-shape — 工具 wire 端到端守卫

场景: ToolRegistry → build_request → build_body 全链合法（critical）
  标签: critical
  测试:
    过滤: test_end_to_end_anthropic_wire_tools
    层级: 集成
  假设 一个含 read/edit/bash 的内置 ToolRegistry（生产注册）
  当 以该 registry 构建 request（其 tools 为 core 生产形状）并经 anthropic build_body
  那么 body["tools"] 每条为 Anthropic 形状且不含 function 包装
  并且 所有工具名可被 Messages API 工具校验通过（name 非空、input_schema 为对象）

场景: 028 工具场景零回归
  测试:
    过滤: test_tools_breakpoint_on_last_tool
    层级: 单元
  当 028 既有工具 marker 场景执行
  那么 工具 marker 位置与形状断言原样通过（夹具改生产形状后语义不变）
