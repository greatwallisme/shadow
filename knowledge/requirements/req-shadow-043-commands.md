---
kind: requirement
id: REQ-SHADOW-043-COMMANDS
title: "markdown 命令扫描单源与扩展结果形状（shadow-commands 面）"
liveness: auto
status: accepted
tags: [functional, commands]
---

## Problem

REQ-SHADOW-043 按 capability 归属拆分的命令系统面：`Command::Markdown` / `Lua`
仅有测试构造点（CM-1），`CommandResult::Output` 的本地显示语义使自定义命令无法
承担提示词模板职责（盘 fork 点：skill 行扩展 / MCP prompt 都是扩展体驱动回合）。
本子单落 loader 扫描单源与 `Expansion` 结果形状；扫描只产载荷，目录推导与注册优
先序归宿主装配（REQ-SHADOW-043-CLI）。内建兜底面措辞归真（CM-2：十个
`run_builtin` 臂的消费者描述改述为兜底语义，不声称不存在的非交互消费者）随本子
单落。

## Requirements

[REQ-SHADOW-043-COMMANDS] 扫描单源 MUST 将目录下顶层 `.md` 文件读为命令载荷：文
件名 stem 即命令名，frontmatter 经单源切分（`description` 键供菜单，其余键忽略），
剥 frontmatter 后正文即命令体；stem 含空白或非法命令名字符的文件 MUST 跳过并产出
逐文件警告；子目录 MUST NOT 递归。命令分发 MUST 新增扩展结果形状：markdown 命令
体与 Lua 命令返回文本 MUST 以扩展形状产出（渲染含 `${SHADOW_ARGUMENTS}` 在内的
模板变量），宿主据此驱动回合；未知命令与错误面形状不变。

## Scenarios

Scenario: 目录扫描产载荷
  测试:
    过滤: test_scan_markdown_commands_loads_dir
    层级: 单元
  假设 目录含两个合法 `.md` 命令文件
  当 扫描
  Then 产两条载荷且 stem、description、正文逐字段正确（输出：载荷表）

Scenario: 非法 stem 跳过并警告
  测试:
    过滤: test_scan_markdown_commands_skips_invalid_names
    层级: 单元
  假设 目录含 stem 带空白的 `.md` 文件与合法文件各一
  当 扫描
  Then 非法文件跳过、警告点名文件名、合法文件照常入载荷（输出：警告行文本）

Scenario: frontmatter 切分与 description
  测试:
    过滤: test_scan_markdown_command_frontmatter_description
    层级: 单元
  假设 命令文件带 frontmatter 且含 `description` 键
  当 扫描
  Then 载荷 description 取该键、正文为剥 frontmatter 后内容（输出：两字段值）

Scenario: markdown 命令分发产扩展形状
  测试:
    过滤: test_markdown_command_dispatch_expands_arguments
    层级: 单元
  假设 注册一个正文含 `${SHADOW_ARGUMENTS}` 的 markdown 命令
  当 带 args 分发
  Then 结果为扩展形状且参数已替换（输出：扩展文本）

Scenario: Lua 命令分发产扩展形状
  测试:
    过滤: test_lua_command_dispatch_expands_output
    层级: 单元
  假设 注册一个返回文本的 Lua 命令
  当 分发
  Then 结果为扩展形状且文本即脚本返回（输出：扩展文本）

## Dependencies

- REQ-SHADOW-043

## Source Trace

- CM-1 / CM-2（doc/review/shadow-commands.md:20-21,35-36,113）；LU-1 命令半边
- 2026-10-14 用户定夺：扩展驱动回合（合约 142/226/229 先例）
- frontmatter 单源：shadow-frontmatter（agents/skills/instructions/memory 共用）

## Open Questions

None.
