---
kind: requirement
id: REQ-SHADOW-054-CLI
title: "`@` 提及的提交期装配与两种模式的接线"
liveness: auto
status: accepted
tags: [cli, tui, completion, context]
---

## Problem

REQ-SHADOW-054 的 CLI 面：词法在 tui、读面在 core，中间这一层负责把读取结果渲染成模型文本，
并保证交互循环与 headless `run -p` 走同一套规则。应用候选时写进输入框的文本也在这里——它必须
是提交点能重新解析的形状，否则两个消费者各说各话。

## Requirements

[REQ-SHADOW-054-CLI] 补全应用 MUST 保留 `@`（否则提交点无从知道这是提及）；含空格的路径 MUST 以
反斜杠转义空格而不是加引号（引号会让同一行出现两种路径书写法，而提交点只认转义）；目录 MUST 以
尾斜杠保留，下钻语义不变。

[REQ-SHADOW-054-CLI] 展开 MUST 发生在**唯一回合入口**，交互循环的即时提交、队列排空与 rewake 链
共用它；headless `run -p` MUST 走同一套规则。扫描 MUST 针对操作者原话（技能体或命令模板里合法出现
的 `@` 不得被当作提及）。

[REQ-SHADOW-054-CLI] 渲染 MUST 是纯函数、IO 在它外面，使「同一行 + 同一批读取结果 → 同一字节」可被
单元测试钉住。块形状固定：文件 `<file path="…">`、目录 `<directory path="…" entries="N">`（超限带
`omitted`）、二进制 `<file … binary="true" bytes="N"/>`。目录块的条目名 MUST 按不可信输入转义（控制
字符与 `<`/`>`/`&`/`"`）：正文有 `sanitize_for_model_context` 兜底，列举没有，而名字来自仓库。

[REQ-SHADOW-054-CLI] 单次提交 MUST 有聚合字符预算（取工具结果的聚合预算常量），耗尽后 MUST 逐条点名
被跳过的路径；同一路径重复出现 MUST 只并入一次。图片附件 MUST 另有张数上限（10）：图片不计入字符
预算，但它随每一次后续请求重发，没有张数上限等于没有上限；超限的每张 MUST 逐条点名。

[REQ-SHADOW-054-CLI] 告警 MUST 按失败种类分别命名（缺失、无效图片、不可读、沙箱拒绝），MUST 保留提及
原文；裸词 MUST 静默；**目录 MUST NOT 告警**（它是补全菜单自己的产物）。

## Scenarios

Scenario: 提交一行提及产出确定文本
  Given 行 `@a.rs 解释一下`，`a.rs` 读取成功
  When 展开
  Then 模型文本 = 原行 + `<file path="a.rs">` 块；展示文本仍是原行；重复路径只并入一次

Scenario: 目录并入列举且与菜单同源
  Given 目录 `src/` 含两个文件、一个隐藏项与 `target/`，行里出现 `@src/`；另一个目录的条目名含换行与 `<>`
  When 展开
  Then 生成 `<directory path="src/" entries="2">` 块，条目与补全菜单一致，零告警；条目名里的控制字符与 `<>` 被转义

Scenario: 每种失败都有自己的名字
  Given 缺失 / 二进制 / 不可读三种提及，以及一个目录；一个裸词 `@handle`；聚合预算只够第一个文件
  When 展开
  Then 三种失败各一条不同告警；目录零告警；裸词零告警；预算耗尽后每个剩余路径各一条告警

Scenario: 图片附件有张数上限
  Given 一行带 12 张 PNG（上限 10）
  When 展开
  Then 只并入 10 张；其余每张逐条点名并跳过，且不留元信息行

## Dependencies

- REQ-SHADOW-054
- REQ-SHADOW-054-TUI
- REQ-SHADOW-054-CORE

## Source Trace

- specs/generated/shadow-cli.spec.md：Rule `cli-mention-expansion`、Rule `cli-completion`（应用文本）
- crates/shadow-cli/src/mention.rs、crates/shadow-cli/src/completion.rs、
  crates/shadow-cli/src/interactive/turn_feed.rs、crates/shadow-cli/src/run.rs

## Open Questions

None.
