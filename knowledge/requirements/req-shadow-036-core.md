---
kind: requirement
id: REQ-SHADOW-036-CORE
title: "shell cwd 重置告知面 core 模型面与事件面"
liveness: auto
status: accepted
tags: [functional, tools, prompt, protocol]
---

## Problem

shell cwd 重置告知面（REQ-SHADOW-036）按 capability 归属拆分的 shadow-core 面：模型可见的结果尾消息、系统提示词预防句，以及供 TUI/WebUI 消费的结构化 `tool_result.notice` 事件字段（wire v29 纯增量）。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-036-CORE] bash 工具执行后，若 shell 最终目录不等于起跑目录，MUST 在工具结果尾部（数据边界信封之外）追加 `Shell cwd was reset to <会话目录>` 消息；最终目录等于起跑目录时 MUST NOT 追加。

[REQ-SHADOW-036-CORE] cwd 移动检测 MUST 以运行时实测为准（shell 内建捕获最终 `$PWD`），不得依赖命令文本解析；捕获不可得（命令以 `exec` 替换 shell、命令自装 `EXIT` trap、输出截断吃掉 sentinel）时 MUST 静默降级为无消息。2026-10-10 评审修订：sentinel 以 `EXIT` trap 承载（stderr 尾写 + 换行终结），`exit N` 路径不再降级而是照常告知，且命令自装的 `EXIT` trap 输出不构成误报。

[REQ-SHADOW-036-CORE] sentinel 机制 MUST NOT 改写命令的退出状态：失败命令（含 `exit N` 形式）的成败面与 sentinel 是否运行无关。2026-10-10 评审修订新增（原尾行式 sentinel 以恒零的 printf 覆盖 shell 退出码）。

[REQ-SHADOW-036-CORE] 系统提示词 MUST 声明 bash 调用之间 cwd 不持久、模型应使用绝对路径。

[REQ-SHADOW-036-CORE] 同一次触发重置的调用 MUST 在对应 `tool_result` 事件携带结构化 `notice`（`kind: "cwd_reset"` + 重置目标目录）；无重置的调用与 hook 拒绝的结果 MUST NOT 携带该字段。wire v29 纯增量：serde default 缺省，旧版本会话文件反序列化不受影响。

## Scenarios

Scenario: cd 未驻留出消息
  Given 会话 cwd 为工作根
  When bash 执行 `cd <子目录> && pwd`
  Then 结果尾部出现 "Shell cwd was reset to <工作根>"

Scenario: 驻留原地零消息
  Given 会话 cwd 为工作根
  When bash 执行 `pwd`
  Then 结果不含重置消息

Scenario: 消息在信封外
  Given bash 执行了一条 cd 未驻留命令
  When 输出进入模型上下文
  Then 重置消息位于外部数据边界信封之后

Scenario: sentinel 缺失静默降级
  When bash 命令以 exec 将 shell 替换（EXIT trap 不再运行）
  Then 无消息且无残留 sentinel 字节

Scenario: 失败命令退出码保全
  When bash 命令最后一条语句非零退出（非 exit 形式）
  Then 结果为失败（sentinel 不改写退出状态）

Scenario: 退出状态值保全
  When bash 命令以 `exit 7` 终止
  Then 结果为失败（trap 不改写命令自选的退出码）

Scenario: exit 终止仍告知
  Given bash 命令 cd 未驻留后以 exit 终止 shell
  When 结果组装
  Then 重置消息照常收尾且结果为成功

Scenario: stderr 输出不吞告知
  Given bash 命令 cd 未驻留且向 stderr 写入
  When 结果组装
  Then 重置消息仍收尾、无 sentinel 残留且成败面真实

Scenario: 驻留原地时 EXIT trap 输出不误报
  Given 命令未移动 shell 且注册了无换行输出的 EXIT trap
  When 结果组装
  Then 无重置消息且命令自身输出字节保真

Scenario: 回显模式无 sentinel 残留
  Given 命令开启 shell xtrace 且 cd 未驻留
  When 结果组装
  Then 重置消息照常追加且回显的 sentinel 字节被剥净

Scenario: symlink 别名不算移动
  Given 会话目录经 symlink 别名可达（逻辑 PWD 同 inode 异拼写）
  When 移动判定执行
  Then 别名目录不判为移动、真实异目录判为移动

Scenario: 系统提示词预防句
  When compose_system_prompt 装配
  Then 提示词含 cwd 不持久与绝对路径指引句

Scenario: 事件携带结构化 notice
  Given bash 执行 cd 未驻留命令
  When 回合发射 tool_result 事件
  Then 事件含 notice 字段 kind=cwd_reset 且 dir 为会话目录

Scenario: 无重置事件无 notice
  Given bash 执行驻留原地命令
  When 回合发射 tool_result 事件
  Then 事件不含 notice 字段

Scenario: hook 拒绝结果无 notice
  Given 一条被 hook 拒绝的工具调用
  When 拒绝的 tool_result 事件发射
  Then 事件不含 notice 字段

## Dependencies

- REQ-SHADOW-036

## Source Trace

- 父需求 REQ-SHADOW-036 分层拆分（2026-10-10，plan gate multiple-specs 治理，033 先例）
- specs/capabilities/shadow-core.spec.md: bash-cwd-reset-notice / bash-cwd-reset-notice-event / prompt-cwd-reset-note

## Open Questions

None.
