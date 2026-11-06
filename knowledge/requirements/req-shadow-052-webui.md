---
kind: requirement
id: REQ-SHADOW-052-WEBUI
title: "项目锁浏览器面：并发进程横幅"
liveness: auto
status: accepted
tags: [concurrency, safety, webui]
---

## Problem

REQ-SHADOW-052 的浏览器面：`/meta` 的结构化字段必须变成读者看得见的一句话，且这句话由浏览器按
自己的语言表翻译——服务端不发送整句。父需求保留条款与溯源，本需求承载浏览器面验收场景。

## Requirements

[REQ-SHADOW-052-WEBUI] 页面 MUST 在 `/meta` 的 `project_lock` 非空时显示一个 `role="alert"` 横幅，
文案 MUST 含每个持有者的 pid / surface / mode；文案 MUST 由 i18n 表翻译，MUST NOT 拼接服务端句子。

[REQ-SHADOW-052-WEBUI] 无冲突时该元素 MUST 保持 `hidden` 且不携带陈旧文案；页面 MUST NOT 因此产生
控制台错误。

## Scenarios

Scenario: 有冲突时显示、无冲突时隐藏
  Given 一个 /meta 带两个冲突条目的 serve；一个无冲突的 serve
  When 分别打开首页
  Then 有冲突时出现 role="alert" 的横幅且文案含 pid / surface / mode；无冲突时该元素 hidden 且无控制台错误

## Dependencies

- REQ-SHADOW-052

## Source Trace

- specs/generated/shadow-webui.spec.md：Rule `project-lock-banner`
- crates/shadow-webui/assets/app.js（`applyProjectLock`）

## Open Questions

None.
