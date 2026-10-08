spec: task
name: "shadow-177-m4-tui-command-text-rendering"
inherits: project
tags: [m4, review-fix, cli, tui, done]
depends:
  - shadow-131-m4-tui-visual-overhaul
  - shadow-151-m4-tui-tool-card-row-single-source
  - shadow-167-m4-tui-markdown-table-rendering
estimate: 1d
---

## 意图

修复 shadow6.png 实锤的「命令文本墙」：多行命令（heredoc 等）被整串塞进单个渲染
行，ratatui 丢弃 Span 内换行后由 Paragraph 通栏折行成密集文本墙——行结构全丢
（draw_approval_overlay 的既有注释自证该机制，但卡头与裁决留痕两处未做同样的逐行
拆分）。本合约把「命令文本进入渲染行」的三个嵌入点做类级修复：工具卡头摘要、审批裁决留痕
notice、`!` 直跑块命令行——统一为「首行 + 省略计数」摘要纪律；展开卡命令与结果
补行数帽。呈现选型已经用户 2026-08-31 定夺（AskUserQuestion 四项），机制对齐三家
参考实证（codex 决策回执 = 首行 + " ..." + 80 grapheme；CC 摘要 = 2 行/160 字符；
审批时全文、回执才截断是三家共同取向）。

## 已定决策

- 三嵌入点类级界定（同一缺陷家族：命令文本未单行化就进渲染行）：①工具卡头
  `tool_arg_summary` 的 bash 臂；②`✔ approved` / `✔ approved (session)` /
  `✘ denied` 裁决留痕 notice（interactive.rs）；③`bash_exec_row_texts` 的
  `$ {command}` 行。三处统一改「首行 + `… (+N 行)`」摘要（N = 额外源行数，
  逻辑行计数，与 tier_rows 既有 `(+N 行)` 形态同族）；单行命令原样保留不加帽
  （2026-09-01 原地修订：卡头摘要自此嵌入 `● Bash(<摘要>)` 显示名形态——
  `tool_display_name` 映射 + 括号包裹，见 151 修订段；本合约的摘要单源
  `command_digest` 不变，三嵌入点纪律不破）
<!-- lint-ack: decision-coverage — 由多行命令卡头摘要/裁决留痕摘要/bash_exec 续行帽三组场景覆盖 -->
- 展开卡（Ctrl-O）bash 命令行族：以原始命令逐行呈现（两格缩进），替换现状
  JSON pretty 里的转义单行串；帽 20 行，超帽头尾各半保留 + `… (+N 行)` 省略行
  （用户定夺 preview 锁定形态）；其余工具的参数 JSON pretty 展示不变
<!-- lint-ack: observable-decision-coverage — 由 test_expanded_command_rows_rendered_line_per_source_line 与 test_tool_card_expanded_command_rows_cap_head_tail 两场景覆盖其可观测面（逐行独立+帽），启发式未关联词面 -->
<!-- lint-ack: output-mode-coverage — 本合约无文件输出面：spill 落盘界属 shadow-core（边界明确排除），渲染层只读 full_text -->
- 展开卡结果文本行帽 200：超帽头尾各 100 行保留 + `… (+N 行)` 省略行（用户定夺
  preview 锁定）；diff 行族与 spilled 路径不受此帽（diff 自身有界、spilled 已是
  单行路径）
<!-- lint-ack: decision-coverage — 由展开卡结果行帽场景覆盖 -->
- 行数估算镜像单源：删除 `tool_card_row_count`（空串平行实现），`wrapped_height`
  直接以 `tool_card_row_texts` 真实文本逐行 wrap 估算——顺带消除「两格前缀不进
  估算」的既有 estimator/renderer 分歧源（140/151 单源纪律的补全）
<!-- lint-ack: decision-coverage — 由估算与渲染行数一致场景覆盖 -->
- 审批弹窗（draw_approval_overlay）维持全文逐行呈现，不加行数帽：codex
  approval_overlay.rs 与 claude-code BashPermissionRequest（verbose: true 注释
  "always show the full command"）均为审批时全文，回执才截断；且 169 已完成
  逐行化，本合约不改
<!-- lint-ack: decision-coverage — 排除性决策（不改既有面），无行为场景可绑；由边界禁止做条款约束 -->
- 状态栏 ctx 时效问题归合约 176（渲染调度），本合约不碰 stats 注入路径
<!-- lint-ack: decision-coverage — 排除性决策（176 范围），无行为场景可绑；由排除范围条款约束 -->

## 边界

### 允许修改
- crates/shadow-tui/src/render/mod.rs（tool_arg_summary、tool_card_row_texts、
  bash_exec_row_texts、command 摘要/行族纯函数、wrapped_height 镜像、同文件测试）
- crates/shadow-cli/src/interactive.rs（裁决留痕 notice 的命令文本摘要化一处）
- specs/shadow-177-m4-tui-command-text-rendering.spec.md（本合约）

### 禁止做
- 不改 draw_approval_overlay（审批弹窗全文纪律，见已定决策）
- 不改 markdown.rs（markdown 渲染属 131/167/175 线，本合约只管命令文本）
- 不改 stats 注入与 footer 计算（176 范围）
- 不改 shadow-core 工具结果 spill 界（50K 单源在 core，TUI 只管呈现）
- 不引入新依赖

## 排除范围

- 状态栏 ctx 时效（176）
- markdown 渲染质量（131/167 线）
- ssh 工具卡参数呈现（ssh 摘要取 action 键，无双行命令问题，不动）
- 卡头摘要的字符帽（首行长度由渲染层 wrap 承载，codex/CC 字符帽不引入，
  preview 定夺形态未含字符帽）

## 完成条件

### Rule: command-digest — 命令摘要单行化

场景: 多行命令卡头摘要首行加省略
  测试:
    过滤: test_tool_card_head_multiline_command_first_line_with_elision
    层级: 单元
  假设 bash 工具卡携带含 10 个源行的 command
  当 渲染折叠卡头行
  那么 卡头含命令首行与「… (+9 行)」且不含第二行内容

场景: 裁决留痕摘要化（approved）
  测试:
    包: shadow-cli
    过滤: test_approval_verdict_notice_first_line_digest
    层级: 单元
  假设 审批对话框 text 含 10 个源行
  当 y 批准后落裁决 notice
  那么 notice 含「✔ approved: bash」与首行及「… (+9 行)」且不含第二行内容

场景: 裁决留痕摘要化（denied）
  测试:
    过滤: test_denied_notice_first_line_digest
    层级: 单元
  假设 审批对话框 text 含 3 个源行
  当 n 拒绝后落裁决 notice
  那么 notice 含「✘ denied: bash」与首行及「… (+2 行)」

场景: 单行命令原样保留
  测试:
    过滤: test_tool_card_head_single_line_command_untouched
    层级: 单元
  假设 bash 工具卡 command 仅一行
  当 渲染卡头
  那么 摘要为完整命令且无省略标记

场景: 尾随换行不产生幻影省略（失败路径）
  测试:
    过滤: test_command_digest_trailing_newline_no_phantom_elision
    层级: 单元
  假设 command 为「ls\n」（尾随换行）
  当 生成摘要
  那么 摘要为「ls」且无省略标记

场景: 空命令不 panic（失败路径）
  测试:
    过滤: test_command_digest_empty_command
    层级: 单元
  假设 command 为空串
  当 生成摘要并渲染卡头
  那么 摘要为空串且渲染不 panic

### Rule: expanded-cap — 展开卡行数帽

场景: 展开卡命令行帽头尾保留
  测试:
    过滤: test_tool_card_expanded_command_rows_cap_head_tail
    层级: 单元
  假设 bash 工具卡展开且 command 含 60 个源行
  当 渲染展开卡
  那么 命令行族为头 10 行 + 省略行「… (+40 行)」+ 尾 10 行且逐行独立（无单行拼接）

场景: 展开卡结果行帽 200
  测试:
    过滤: test_tool_card_expanded_result_rows_cap_200
    层级: 单元
  假设 工具卡展开且结果 full_text 含 500 行
  当 渲染展开卡
  那么 结果行族为头 100 行 + 省略行 + 尾 100 行

场景: 展开卡短结果全文渲染
  测试:
    过滤: test_tool_card_expanded_short_result_whole
    层级: 单元
  假设 工具卡展开且结果 full_text 含 30 行
  当 渲染展开卡
  那么 30 行全部逐行渲染且无省略行

场景: diff 结果不受文本帽约束
  测试:
    过滤: test_tool_card_expanded_diff_rows_not_capped
    层级: 单元
  假设 工具卡展开且结果含 250 行 unified diff
  当 渲染展开卡
  那么 diff 行族全部渲染且无「… (+」省略行

### Rule: bash-exec-cap — 直跑块命令行族

场景: 直跑块多行命令逐行加帽
  测试:
    过滤: test_bash_exec_multiline_command_rows_capped
    层级: 单元
  假设 `!` 直跑块 command 含 40 个源行
  当 渲染该块
  那么 命令行族为「$ 首行」+ 续行头尾保留（帽 20）且逐行独立

场景: 直跑块单行命令形态不变
  测试:
    过滤: test_bash_exec_single_line_command_unchanged
    层级: 单元
  假设 `!` 直跑块 command 仅一行
  当 渲染该块
  那么 首行为「$ command」且无续行与省略

### Rule: estimator-parity — 估算与渲染同源

场景: 卡片行估算与渲染行数一致（critical）
  标签: critical
  测试:
    过滤: test_estimator_matches_rendered_card_rows
    层级: 单元
  假设 时间线含折叠与展开的多行命令 bash 卡（含 CJK 宽字符行）
  当 wrapped_height 估算与 TestBackend 实际渲染逐块对比
  那么 估算行数与渲染行数一致（无平行实现分歧）

场景: 展开卡命令行无粘行（critical）
  标签: critical
  测试:
    过滤: test_expanded_command_rows_rendered_line_per_source_line
    层级: 单元
  假设 bash 工具卡展开且 command 含 3 个源行
  当 TestBackend 渲染
  那么 每个源行占独立渲染行（heredoc 行结构可见，非通栏文本墙）
