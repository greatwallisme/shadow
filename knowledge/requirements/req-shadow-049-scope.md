---
kind: requirement
id: REQ-SHADOW-049-SCOPE
title: "IDE 选区归属于会话工作域"
liveness: auto
status: accepted
tags: [ide, integration]
---

## Problem

`~/.shadow/ide/` 是**全机共享**的锁目录：每个 VSCode 窗口一份锁文件，与任何 shadow 会话都无关。
启动即扫描并连接全部窗口的做法，使「项目 A 的 shadow」与「项目 B 的 VSCode 窗口」之间没有任何
判据。于是操作者在 B 窗口里选中代码时，A 会话的输入栏 pill、时间线摘要与模型上下文里出现的是
另一个项目的文件。

这不是可用性问题而是正确性问题：注入的 `<ide-context>` 块被模型当作「当前正在看的代码」，
一个来自别的仓库的选区会让模型基于错误的文件回答，而操作者看不出任何异常。

## Requirements

[REQ-SHADOW-049-SCOPE] shadow CLI MUST 把 IDE 选区限定在会话工作域内。工作域 MUST 是当前工作目录
（`/cd` 之后即为新目录）与 `--add-dir` / `/add-dir` 追加目录的并集，MUST NOT 由 VSCode 窗口的
`workspaceFolders` 定义。选区的 `filePath` MUST 落在此并集之内（含目录自身），否则 MUST NOT 进入：

- 输入栏 pill（hover 提示同源）
- 时间线摘要
- 提交时的 `<ide-context>` 注入块
- `/ide` 状态回显

归属判定 MUST 在每个读点按**当前**工作域求值，MUST NOT 在收到通知时一次性丢弃：工作域是活的，
`/cd` 之后此前被拒的快照必须重新参与判定。归属判定 MUST 用词法规范化后的路径包含关系（不解析
符号链接、不要求文件存在），与 `shadow_protocol::pathing::path_within` 同一判据。

连接侧另外有一条预筛：锁文件的 `workspaceFolders` 与会话工作域**无交集**的窗口 MUST NOT 被连接。
预筛只减少无谓连接，MUST NOT 代替上述读点判定——一个窗口同时打开两个仓库时，它的
`workspaceFolders` 与两个会话都有交集，路径判定才是唯一保证。

## Scenarios

Scenario: 域外选区不进入任何消费面
  Given 会话工作域是 `/work/a`
  When IDE 缓存收到 `filePath` 为 `/work/b/src/lib.rs` 的选区
  Then pill、时间线摘要与提交注入块都不含该选区；`/ide` 状态回显也不报告它

Scenario: 工作域内的选区照常进入
  Given 会话工作域是 `/work/a`
  When IDE 缓存收到 `filePath` 为 `/work/a/src/main.rs` 的选区
  Then pill、时间线摘要与提交注入块都照常使用该选区

Scenario: `/cd` 之后重新判定
  Given 缓存里有一条 `/work/b/src/lib.rs` 的选区，被当前工作域拒绝
  When 会话 `/cd /work/b`
  Then 同一份缓存值重新成为当前选区（无需等待编辑器再推一次）

Scenario: `/add-dir` 扩展工作域
  Given 会话 cwd 是 `/work/a`，且 `/add-dir /work/b`
  When 缓存收到 `filePath` 为 `/work/b/src/lib.rs` 的选区
  Then 该选区照常进入各消费面

Scenario: 无交集的窗口不连接
  Given 会话工作域是 `/work/a`
  When 扫描到两个锁文件，`workspaceFolders` 分别是 `/work/a` 与 `/work/b`
  Then 只为 `/work/a` 那一个建立连接

## Dependencies

- REQ-SHADOW-049
- REQ-SHADOW-049-DISCOVER
- REQ-SHADOW-049-CACHE
- REQ-SHADOW-049-INJECT

## Source Trace

- 2026-11-11 operator 报告：两个 VSCode 窗口分别开项目 A 与 B，B 窗口的选区污染 A 会话
- 2026-11-11 operator 裁决：按**文件路径**落在会话工作域判定，不用窗口级判定
- specs/generated/shadow-ide.spec.md：Rule `ide-scope`
- specs/generated/shadow-cli.spec.md：Rule `cli-ide-command`

## Open Questions

None.
