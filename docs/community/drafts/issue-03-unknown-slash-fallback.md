# 未知斜杠命令的错误提示缺少最近命令与回落指引

## 环境信息

- shadow 版本 / commit：master `85e97d5e`
- 涉及 crate：shadow-commands、shadow-cli（interactive/routes）

## 问题描述

输入未注册的 `/` 开头内容（如 `/root`、`/etc/hosts`）只得到裸错误 `unknown command \`/root\``，没有下一步指引。`/` 开头一律按命令处理是既有设计（兜底斜杠臂 `crates/shadow-cli/src/interactive/submit.rs:667-669` → `interactive/routes.rs:885` 逐层未命中 → `shadow-commands/src/commands.rs:403-407` `UnknownCommand`，文案 `commands.rs:20` → 渲染 `routes.rs:985-987`），本 issue 不改变该语义，只改进错误信息的可行动性。

## 现状判据

运行时文案的标准是「用户能否据此判断或行动」（contributing.md 第 2 节）。当前文案既不能判断（不知道是拼错了还是不存在），也不能行动（不知道该改命令还是改输入方式）。

## 改进方案

`UnknownCommand` 的错误文案增强为三段：

1. 未注册命令名；
2. 编辑距离 ≤ 2 的最接近已注册命令（如 `/root` → 提示 `/rewind`、`/reload`）；
3. 回落指引：「若要作为普通消息发送，请去掉开头的 `/`」。

实现落点：`shadow-commands` 的 `UnknownCommand` 错误携带候选列表（dispatcher 表就在同 crate），文案组装在 `routes.rs` 错误渲染处（`routes.rs:985-987`）。不改任何命令语义、不触碰缓存前缀。

## 验收设想

1. `/root` 报错包含候选命令与回落指引（具名测试断言文案包含两者）。
2. 无近邻命令时报错只含未注册名与回落指引（不出现空候选列表）。
