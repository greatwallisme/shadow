---
kind: requirement
id: REQ-SHADOW-054-CORE
title: "`@` 提及的读面与提交入口"
liveness: auto
status: accepted
tags: [core, tools, context]
---

## Problem

REQ-SHADOW-054 的 core 面有两件事：把一个提及路径读成模型可用的材料；以及让一次提交同时携带
模型文本、操作者原文与图片。后者今天根本没有入口——三个提交函数各带一部分，所以「展开 + 图片
同时发生」只能丢掉其中一个。

## Requirements

[REQ-SHADOW-054-CORE] 读取 MUST 复用 `read` 工具同一套语义，不得自建第二份策略：同一路径边界
（沙箱/权限）、同一文本上限与二进制判定、同一图片处理（缩放/重编码/文件头校验）、同一消毒与
`<external-data>` 包裹。差异只有两条：非普通文件（FIFO/字符设备/块设备/套接字）MUST 拒绝而不是
阻塞读取；目录 MUST 列一层。

[REQ-SHADOW-054-CORE] 目录提及 MUST 并入该目录的一层列举，而不是按「非文件」拒绝：`@src/` 正是
补全应用目录候选后写入输入框的形状，拒绝它等于把操作者刚做的动作驳回。列举 MUST 与补全菜单同源
（同一份噪声过滤、同一份排序、目录带尾斜杠），MUST 一层不递归，MUST 有可见条数上限并报出未列出的
可见条目数。

[REQ-SHADOW-054-CORE] 单文件文本 MUST 受单条结果预算约束，超限 MUST 在字符边界截断并报出原始字符数；
二进制 MUST 只报字节数事实；图片 MUST 走既有图片载体，模型不接受图片时 MUST 在写入任何消息之前拒绝。
任何读取 MUST 在**读取之前**取 mtime（契约 225），且只有**完整**的正文才登记进新鲜度台账：把截断前缀
登记成整窗读取会让后续 `read` 答「未变更」（模型只拿到开头）且写入门比对整文件哈希后永久拒绝该文件。

[REQ-SHADOW-054-CORE] 提交入口 MUST 收敛为一个函数，同时携带模型文本、操作者展示文本、图片 parts 与
「是否为展开产物」：空文本且无图片 MUST 拒绝；有图片而模型不接受时 MUST 拒绝且**不注入任何消息**；
三个既有提交函数 MUST 成为它的薄委托，语义逐字不变。

## Scenarios

Scenario: 文本与图片各按 read 语义处理
  Given 一个普通文本文件、一个含 NUL 的二进制、一张合法 PNG、一张扩展名是图片但字节不是的文件
  When 读这些提及
  Then 文本经消毒并被 `<external-data>` 包裹；二进制只报字节数；图片给出图片 part 与元信息行；
    字节不符时类型化拒绝

Scenario: 目录并入一层列举
  Given 一个含普通文件、子目录、隐藏项与 `target/` 的目录
  When 读该提及
  Then 正常返回一层列举（噪声滤掉、排序、目录带尾斜杠、不递归），而不是拒绝

Scenario: 截断读取不污染新鲜度台账
  Given 一个超过单条结果预算的文本文件，且上下文带新鲜度台账
  When 读该提及
  Then 返回的正文被截断；台账里**没有**整窗读取记录（后续 `read` 不会答「未变更」）；完整读取则登记

Scenario: 提交入口同时携带三个面
  Given 一次带展开正文、操作者原文与一张图片的提交
  When 走提交入口
  Then 消息 store 里是一条 parts 面 user 消息；事件的 text/display_text/images 三者齐备；
    纯文本模型上的图片被拒且 store 里没有新增消息

## Dependencies

- REQ-SHADOW-054

## Source Trace

- specs/generated/shadow-core.spec.md：Rule `mention-content`、`prompt-submission-entry`
- crates/shadow-core/src/builtin/mention.rs、crates/shadow-core/src/builtin/listing.rs、
  crates/shadow-core/src/agent/events.rs（`submit_prompt_parts`）

## Open Questions

None.
