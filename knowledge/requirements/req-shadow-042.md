---
kind: requirement
id: REQ-SHADOW-042
title: "变量与环境注入面（模板变量渲染 + 身份 env + 配置展开 + 会话收割链）"
liveness: auto
status: accepted
tags: [functional, skills, commands, agents, hooks, mcp, lsp, config]
---

## Problem

shadow 全仓零 `${...}` 模板替换（2026-10-13 取证）：skill/command/agent 正文引用同目录
脚本只能靠相对路径碰 cwd；hook 子进程只有事件载荷镜像无任何会话身份标识；MCP/LSP 配置
env 静态写死无变量展开；hook 无「设置后续 Bash 环境」的通道。CC 2.1.212 已实证同构面
（renderTemplate 单管道 + generateContextHeaders 身份族 + expandEnvString + CLAUDE_ENV_FILE
收割链），借鉴评估定级高价值 H1/H2/H3 与中价值 M1（评估档
`.planning/2026-10-13-cc-plugin-skill-variables-survey/cc-variable-reference-checklist.md`）。
2026-10-13 用户定夺四项：命名空间用 `SHADOW_` 前缀（不用 CC 拼写、不做双兼容）；渲染面
含 agent 正文；身份 env 走 hook+Bash 双面；一批全量闭环。

## Requirements

[REQ-SHADOW-042] 本需求为分组节点：skill 正文与 allowed-tools 渲染面 MUST 经
REQ-SHADOW-042-SKILLS 的验收场景裁定；command 正文与 args 渲染面 MUST 经
REQ-SHADOW-042-COMMANDS 的验收场景裁定；agent 正文渲染面 MUST 经 REQ-SHADOW-042-AGENTS
的验收场景裁定；hook 子进程身份 env 与收割链导出面 MUST 经 REQ-SHADOW-042-HOOKS 的验收
场景裁定；Bash 工具身份 env 与 source 收割面 MUST 经 REQ-SHADOW-042-CORE 的验收场景裁定；
MCP 配置展开面 MUST 经 REQ-SHADOW-042-MCP 的验收场景裁定；LSP 配置展开面 MUST 经
REQ-SHADOW-042-LSP 的验收场景裁定；session_env 配置键面 MUST 经 REQ-SHADOW-042-CONFIG
的验收场景裁定。模板变量渲染 MUST 为全仓单管道实现（各面消费同一函数），MUST NOT 在
各 crate 复制替换逻辑。

## Child Requirements

- REQ-SHADOW-042-SKILLS
- REQ-SHADOW-042-COMMANDS
- REQ-SHADOW-042-AGENTS
- REQ-SHADOW-042-HOOKS
- REQ-SHADOW-042-CORE
- REQ-SHADOW-042-MCP
- REQ-SHADOW-042-LSP
- REQ-SHADOW-042-CONFIG

## Dependencies

None.

## Source Trace

- CC 2.1.212 全树取证：.planning/2026-10-13-cc-plugin-skill-variables-survey/findings.md
- 借鉴评估定级：同目录 cc-variable-reference-checklist.md（H1/H2/H3 高价值、M1 中价值）
- 2026-10-13 用户四定夺：SHADOW_ 前缀 / 渲染含 agent 正文 / hook+Bash 双面 / 一批闭环

## Open Questions

None.
