spec: project
name: "shadow"
tags: [agent-harness, rust, lua, cli, sdk, remote]
---
## Intent

shadow 是一个轻量、极速、模块化、可扩展、多平台的 agent harness，作为 Claude Code / Codex / pi 的同级替代品。
CLI / SDK / Remote Control 三支柱共享同一 core 与协议层。v1 = M1-M4 里程碑合集。

## Decisions

- 语言与工具链: Rust（最新稳定 edition），单静态二进制，多平台（linux / macOS / windows）同源
- 脚本扩展: Lua 5.4 + mlua（沙箱化），`shadow.*` 为唯一白名单入口
- TUI: ratatui（crossterm 后端），块状流式风格，英文 UI（L10n 进 roadmap）
- HTTP/WS: tokio + axum（WS 原生支持）
- JSON: serde / serde_json
- 会话存储: JSONL 事件日志（纯文件化，零数据库依赖；明确排除 SQLite / 嵌入式数据库）
- 配置: TOML（`shadow.toml`），5 层合并 + 安全键白名单
- Provider 顺序: DeepSeek（v1 首要）→ OpenAI / OpenAI 兼容（Chat Completions）→ Anthropic（最后）
- 传输排除: 不支持 OpenAI Responses API（`/v1/responses`）、不支持本地模型（Ollama / llama.cpp）
- 记忆: 结构化 markdown 文件记忆（明确排除向量 / embedding / 语义检索）
- 缓存: 稳态 token 命中率 ≥ 99%（§7.0 口径），前缀稳定纪律为第一法则
- 沙箱: 可配置，默认本地子进程直连；Linux 沙箱 v1，macOS/Windows 强化进 roadmap
- 遥测: 默认零遥测，opt-in 崩溃报告
- 许可: Apache-2.0

## Boundaries

### Allowed Changes
- crates/**
- specs/**
- knowledge/**
- doc/**

### Forbidden
- 不引入任何向量数据库 / embedding / 语义检索
- 不引入 SQLite 或任何嵌入式数据库
- 不实现 OpenAI Responses API 传输层
- 不引入 Ollama / llama.cpp 本地模型接入
- 不绕过 provider 缓存能力模型直接对接厂商差异
- 不为测试通过而放宽 lint 标准

## Out of Scope

- Git 集成（roadmap）
- 并行子代理扇出（roadmap）
- IDE 集成 / 原生移动 App / SSO/RBAC（roadmap）
- 插件 marketplace 分发 / L10n（roadmap）
- macOS/Windows 沙箱强化（roadmap）

## Questions

- [已解决] Q29 成功度量 / 构建资源——成功度量=PRD §13 指标（冷启动<300ms / 稳态 RSS≤50MB / 缓存命中率≥99%，已落 REQ-004/005/006 并由 REQ-SHADOW-030 资源门禁自动化度量）；构建资源=solo 保守排期（PRD §15，自 M1 起一直按此执行）。2026-10-09 M5 收口时按实际决议关闭。
