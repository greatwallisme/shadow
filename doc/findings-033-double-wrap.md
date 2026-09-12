# 调查报告：`<external-data>` 边界标记双层包裹缺陷（033 面）

日期：2026-09-12。性质：候选缺陷取证 **成立（CONFIRMED）**，含可执行探针证据。
来源：2026-09-05 实机截图（run 模式纯读图任务，工具结果区渲染 4 行 `<external-data>` 标记与真实输出交错、缩进不一）。

## 结论

**缺陷成立**。合约 033 的 sanitize 管线存在两层包裹叠加：工具内自包裹 + 编排器咽喉点再包裹，而咽喉点注释声称的「二次应用是 no-op（管线幂等）」为假。五个最常用工具面（read 文本分支、grep、bash、ssh、不可信 MCP）的每一条结果都被包上 **4 行** 边界标记（正常应为 2 行），模型面、ToolResult 事件面、TUI 渲染面、会话 JSONL/审计投影面全部携带该形态。

## 根因链

1. **工具内自包裹**（`crates/shadow-core/src/tooling/mod.rs` 的 `sanitize_external`，4 个调用点）：
   - read 文本分支 `tooling/mod.rs:617`、grep `:1130`、ssh `:1663`、bash `:1967`；
   - 不可信 MCP 在 `crates/shadow-mcp/src/tool.rs:179` 自行调 `sanitize_for_model_context`。
2. **编排器咽喉点再包裹**（`crates/shadow-core/src/tools/orchestrator.rs:387` Ok 臂 / `:425` Err 臂）：凡 `ToolDefinition.external_output = true` 的工具，其结果一律再过一次 `sanitize_for_model_context`。
3. **幂等主张为假**（探针实证，2026-09-12 直调 shadow-sanitize）：

   ```
   once:  "<external-data>\nhello\n<external-data>"                      （2 个 marker）
   twice: "<external-data>\n<external-data>\nhello\n<external-data>\n<external-data>"  （4 个 marker）
   idempotent: false
   ```

   `wrap_for_model_context`（`shadow-sanitize/src/lib.rs:54-73`）对已包裹文本无检测，直接再包一对。`orchestrator.rs:381-384` 注释「double application is a no-op because the canonical pipeline is idempotent」与实现相反。

## 双层包裹集合（矩阵取证）

| 工具 | 工具内包裹 | external_output | 咽喉点 | 结果 |
| --- | --- | --- | --- | --- |
| read（文本分支） | 是（:617） | true | 是 | **双层（4 marker）** |
| grep | 是（:1130） | true | 是 | **双层** |
| bash | 是（:1967） | true | 是 | **双层** |
| ssh | 是（:1663） | true | 是 | **双层** |
| MCP 不可信 | 是（tool.rs:179） | true（tool.rs:93） | 是 | **双层** |
| ls / glob | 否 | true | 是 | 单层（正常） |
| web_search / web_fetch | 否 | true | 是 | 单层（正常） |
| MCP 可信 / lua | 否 | true | 是 | 单层（正常） |
| edit / write / apply_patch / todo | 否 | false | 否 | 不包裹（正常） |

（`external_output` 值取自 `def()` 构造调用实参，`tooling/mod.rs:539-2921` 与 `shadow-lua/src/tool.rs:36`、`shadow-mcp/src/tool.rs:93`。）

## 为什么测试全绿

既有断言只钉 `starts_with(EXTERNAL_DATA_BOUNDARY)`（如 `tooling/mod.rs:7232/7293/7604`）——双层形态同样以 marker 开头，断言不可判别。全仓无任何 marker 计数断言（grep 实证零命中）。

## 影响面

- **模型面**：每条 bash/read/grep/ssh 结果多 2 行 marker（token 膨胀；确定性文本，无缓存键影响）。
- **TUI 渲染面**：ToolResult `Inline` 载荷即包裹后文本，marker 以 0 列渲染在带自身缩进的内容行之间——即截图所见「交错、缩进不一」。
- **落盘面**：会话 JSONL / 审计投影携带双层文本（历史会话是既成事实，修复不回写）。
- **防线语义**：标记本身是 033 对模型的防线（数据边界），双层不破坏防线但稀释其信号价值。

## 修复方向（2026-09-12 已定夺并落地：A）

用户定夺 **A（幂等化根治）**，当日落地：

- `shadow-sanitize/src/lib.rs`：新增 `is_data_block_wrapped` 守卫（首尾行均为边界标记，含 findings 前缀形态），`wrap_for_model_context` 对已包裹文本不再叠加标记；块内新发现的不可见字符仍剥离并以前缀上报（可观测不丢）。回归测试 `test_data_block_wrap_idempotent`（fixpoint 三断言 + 毒化块内剥离钉）。
- `crates/shadow-core/src/tooling/mod.rs`：新增 `test_chokepoint_reapplication_single_layer`（grep 工具内包裹 + 咽喉点再应用 → 恰 1 对标记、内容逐字保留；旧代码下该测试红）。
- `crates/shadow-core/src/tools/orchestrator.rs`：咽喉点注释修正（幂等由守卫保证，非 marker 行巧合；旧主张为假已记录）。
- spec 033 原地修订：幂等决策条 + 边界扩面（orchestrator 注释 / tooling 测试）+ 两新场景，lint 100%。
- 门禁：workspace **2301/0**、clippy workspace 0、fmt 净、rustdoc 与基线 stash 对照逐字相同、lifecycle `--code .` **033 = 9/9 零 skip**。
