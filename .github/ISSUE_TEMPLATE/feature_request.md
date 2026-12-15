---
name: 功能提案
about: 提议新功能、新命令、新工具或行为增强
labels:
  - enhancement
---

<!-- 提交前请先检索已有 issue，避免重复。
     提案被接受后需按 doc/manual/contributing.md 的合约流程落地：
     REQ 文档 -> 活合约场景 -> 七步验证。本模版的「落点判断」就是为了提前对齐这些约束。 -->

## 动机与场景

<!-- 什么场景下需要它？没有它你现在怎么绕？给出真实使用场景而非抽象描述。 -->

## 提案内容

<!-- 期望的行为与交互。涉及 CLI 的话给出命令 / flags 形态；涉及 TUI 给出交互草图或文字描述。 -->

## 落点判断（尽量填，不确定可留空讨论）

- 预计影响 crate：
- 是否触碰冻结表面（Cli / Sdk / Session / Config / Permission / Mcp）：
- 是否触碰缓存前缀（system prompt 拼装 / 工具表 / 指令注入次序 / FlagState）：
- 三平台差异风险（linux / macOS / windows）：
- 对会话 JSONL schema 的影响（是否需要 `CURRENT_SESSION_VERSION` 迁移）：

## 备选方案

<!-- 你考虑过的其他做法，以及为什么倾向本提案。 -->

## 验收设想

<!-- 这个功能怎么算完成？列出可判定的行为（能被具名测试验证的那种）。 -->
