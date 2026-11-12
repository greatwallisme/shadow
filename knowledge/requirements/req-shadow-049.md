---
kind: requirement
id: REQ-SHADOW-049
title: "IDE 集成——shadow CLI 感知 VSCode 编辑器当前文件与选区"
liveness: auto
status: accepted
tags: [ide, integration]
---

## Problem

shadow 在终端运行，对用户正在编辑器里看什么文件、选中哪几行完全无感知。用户想让模型基于当前文件或选中代码回答问题时，必须手动复制路径或内容，打断心流。需要一个自动机制，让模型在用户下次发消息时自动获得当前文件路径和选区上下文。

## Requirements

### 锁文件与发现

[REQ-SHADOW-049-LOCK] VSCode 扩展 MUST 在激活时生成 128-bit 随机 token（32 字符小写 hex，CSPRNG），写锁文件到 `~/.shadow/ide/<port>.lock`。锁文件 MUST 包含 pid、workspaceFolders、ideName、transport、authToken 五个字段，JSON 格式。锁文件权限 MUST 是 0600，目录 `~/.shadow/ide/` 权限 MUST 是 0700。

[REQ-SHADOW-049-DISCOVER] shadow CLI MUST 在启动时扫描 `~/.shadow/ide/*.lock`，解析出端口和 authToken，跳过 pid 字段对应的进程已不存在的锁文件。与会话工作域（见 REQ-SHADOW-049-SCOPE）有交集的锁文件 MUST 全部尝试连接，任何一个活跃即视为 IDE 已连接；`workspaceFolders` 与会话工作域无交集的窗口 MUST NOT 被连接——那是别的项目，连上只会送来看不见的上下文。

### WebSocket 连接与认证

[REQ-SHADOW-049-WS] shadow CLI MUST 通过 `ws://127.0.0.1:<port>` 连接 IDE 扩展的 WebSocket server，握手时携带 HTTP 头 `x-shadow-ide-authorization: <authToken>`。扩展 MUST 校验 token，不匹配时 MUST 拒绝握手。传输 MUST 只绑 127.0.0.1，任何外部网络不可达。

[REQ-SHADOW-049-RECONNECT] WebSocket 断开时 shadow CLI MUST 清除缓存的选区信息，状态栏移除 IDE 标记，不中断会话。用户执行 `/ide` 时 MUST 重新尝试连接。

### selection_changed 通知

[REQ-SHADOW-049-NOTIFY] VSCode 扩展 MUST 在以下事件发生时发送 `selection_changed` JSON-RPC 通知：（a）活动编辑器切换（`onDidChangeActiveTextEditor`），（b）编辑器选区变化（`onDidChangeTextEditorSelection`）。通知 params MUST 包含 text、filePath、fileUrl、selection 四个字段；selection 包含 start/end/isEmpty 三个子字段。isEmpty 为 true 表示无选区、只有当前文件（text 为空串）。

[REQ-SHADOW-049-CACHE] shadow CLI 收到 selection_changed MUST 覆盖缓存中的最近一次选区。每次用户提交 prompt 时 MUST 读取当前缓存值注入上下文，不是收到通知时立即注入。

### prompt 上下文注入

[REQ-SHADOW-049-INJECT] 用户提交消息时，若缓存选区非空且其文件落在会话工作域内（REQ-SHADOW-049-SCOPE），shadow MUST 在用户消息前拼接 IDE 上下文块：当前文件绝对路径、选区行范围、选中文本（ fenced code block 包裹）。若只有当前文件无选区，只注入文件路径一行。若既无选区又无当前文件，或选区的文件在会话工作域之外，不注入任何内容。

### /ide 命令

[REQ-SHADOW-049-IDE-CMD] shadow MUST 提供 `/ide` 斜杠命令，三态行为：（a）无锁文件 → 提示安装扩展，给出 marketplace 或 VSIX 路径；（b）有锁文件但未连接 → 尝试连接，成功则显示当前文件/选区状态，失败则报出原因；（c）已连接 → 显示当前缓存选区信息，不自动断开。关闭通道用 `/ide off`，重新打开用 `/ide on`；`/ide` 的其余参数 MUST 报用法而不是按裸 `/ide` 处理。已连接但缓存的选区的文件落在会话工作域之外时，`/ide` MUST 明确报出「已连接，但当前选区属于别的项目」，而不是回显那个域外选区。

[REQ-SHADOW-049-STATUS] TUI 页脚 MUST NOT 显示 IDE 标记。IDE 连接状态与当前文件/选区 MUST 由输入栏 pill 承载（见 REQ-SHADOW-049-PILL）；`/ide` 是唯一的状态查询面。

### 安全约束

[REQ-SHADOW-049-AUTH] authToken MUST 来自 OS CSPRNG，禁止用伪随机数生成。锁文件 MUST NOT 被其他用户可读（0600/0700）。shadow CLI MUST NOT 在日志或诊断输出中打印 authToken 值。

[REQ-SHADOW-049-LOOPBACK] WebSocket server MUST 绑 127.0.0.1，绑 0.0.0.0 MUST 被拒绝。shadow CLI MUST NOT 尝试连接非 loopback 地址的锁文件。

## Child Requirements

- REQ-SHADOW-049-LOCK
- REQ-SHADOW-049-DISCOVER
- REQ-SHADOW-049-WS
- REQ-SHADOW-049-RECONNECT
- REQ-SHADOW-049-NOTIFY
- REQ-SHADOW-049-CACHE
- REQ-SHADOW-049-INJECT
- REQ-SHADOW-049-IDE-CMD
- REQ-SHADOW-049-STATUS
- REQ-SHADOW-049-PILL
- REQ-SHADOW-049-AUTH
- REQ-SHADOW-049-LOOPBACK
- REQ-SHADOW-049-SCOPE
