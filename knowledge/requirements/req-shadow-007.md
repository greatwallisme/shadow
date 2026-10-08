---
kind: requirement
id: REQ-SHADOW-007
title: "Provider 适配层"
liveness: auto
status: accepted
tags: [functional, provider]
---

## Problem

核心循环必须只依赖 provider 缓存能力模型，不感知厂商差异。实现顺序 DeepSeek → OpenAI/兼容（Chat Completions）→ Anthropic；
明确排除 Responses API 与本地模型接入。

## Requirements

[REQ-SHADOW-007] shadow MUST 提供 provider 能力抽象，核心循环不感知 provider 差异。

[REQ-SHADOW-007] shadow MUST 按顺序接入 DeepSeek → OpenAI/OpenAI 兼容（Chat Completions）→ Anthropic 适配器。

[REQ-SHADOW-007] shadow MUST NOT 实现 OpenAI Responses API（/v1/responses）传输层。

[REQ-SHADOW-007] shadow MUST NOT 实现本地模型接入（Ollama / llama.cpp）。

## Scenarios

Scenario: DeepSeek v1 可用
  Given DeepSeek API key 与配置
  When 以 deepseek-v4-flash 模型发起流式请求
  Then 返回流式响应且 usage 含 prompt_cache_hit_tokens / prompt_cache_miss_tokens

Scenario: 核心循环不感知 provider
  Given 同一核心循环
  When 分别挂载 DeepSeek 与 OpenAI 适配器
  Then 核心循环输出事件流不变，仅 provider 适配层切换

Scenario: 排除的传输层不被实现
  Given 代码库
  When 检索 /v1/responses 端点或 ollama / llama.cpp 依赖
  Then 文件清单中不存在对应实现或依赖

## Dependencies

None.

## Source Trace

- doc/prd.md#section-1.3: 非目标（Responses API / 本地模型排除）
- doc/prd.md#section-5.1: provider 层
- doc/prd.md#section-7.2: Provider 缓存能力模型

## Open Questions

None.
