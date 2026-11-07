---
kind: requirement
id: REQ-SHADOW-051
title: "serve 后台运行（--detach）"
liveness: auto
status: accepted
tags: [cli, serve, lifecycle]
---

## Problem

`shadow serve` 是前台进程：SSH 会话一断，控制终端消失，进程收到 SIGHUP 直接退出。操作者要么一直
挂着 SSH，要么自己套 tmux/nohup/systemd。前者不可用，后者要求用户知道正确姿势，且启动横幅里的
一次性 token 与 URL 往往随父 shell 一起丢掉。

## Requirements

[REQ-SHADOW-051] `shadow serve --detach` MUST 把 serve 进程从控制终端分离后继续运行；父进程 MUST 在
退出前把子进程真正监听的地址与 token 合并成一行可复制 URL 打到 stdout。

[REQ-SHADOW-051-HANGUP] 分离后的 serve MUST NOT 因父 shell / SSH 会话关闭而退出；Unix 上 MUST 用
`setsid` 脱离控制终端并显式忽略 SIGHUP（`setsid` 只避开终端产生的挂断，会话管理器或 `kill -HUP` 仍能
投递该信号），Windows 上 MUST 用独立进程组 + DETACHED_PROCESS 创建。

[REQ-SHADOW-051-LOG] 子进程的 stdout/stderr MUST 落到 `<project>/.shadow/serve.log`（追加），父进程
MUST 打印该路径，否则后台失败对操作者不可见。该文件 MUST 是仅所有者可读写（Unix `0600`）：启动行里
带 token，日志不能继承项目目录的可见性。

[REQ-SHADOW-051-READY] 父进程 MUST 等子进程写出启动行后再退出：绑定失败、配置错误等启动失败 MUST
以非零退出码 + 日志中的错误行呈现，绝不能打印一个没起来的 URL。

## Scenarios

Scenario: SSH 断开后 detached serve 仍可访问
  Given `shadow serve --detach --addr 127.0.0.1:0` 已在项目目录启动
  When 启动它的 shell 退出（父进程已返回）
  Then serve 进程仍存活，打印出的 URL 仍能打开首页

Scenario: 启动失败不打印假 URL
  Given 一个已被占用的端口
  When `shadow serve --detach --addr <occupied>`
  Then 父进程非零退出、打印日志路径与真实错误行，不打印 `serving on`

## Dependencies

None.

## Source Trace

- specs/generated/shadow-cli.spec.md：Rule `cli-serve-detach`
- crates/shadow-cli/src/serve.rs（启动横幅、shutdown）、crates/shadow-cli/src/serve_detach.rs

## Open Questions

None.
