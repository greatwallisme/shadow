# serve.log 无轮转无大小上限，长跑场景无限增长

## 环境信息

- shadow 版本 / commit：master `85e97d5e`
- 涉及 crate：shadow-cli（serve_detach）

## 问题描述

`serve --detach` 把 stdout/stderr 追加到 `.shadow/serve.log`（`crates/shadow-cli/src/serve_detach.rs:49,113,147`），append-only、无大小帽、无轮转。仓库其他日志都有卫生边界（tracing 按天轮转保留 7 份 `diag.rs:61-66`；events.jsonl / metrics 8 MiB 轮转 `shadow-debug/src/sink.rs:63,216-221`），serve.log 是唯一无限增长点，长跑 daemon/serve 场景下持续膨胀。

## 修复方案

给 serve.log 加大小帽 + 世代轮转：超过 8 MiB（与 events.jsonl 的 `EVENTS_MAX_BYTES` 同值，单一常量语义）时关闭当前句柄、滚动为 `serve.log.1`（仅保留一代，写新文件）。实现集中在 `serve_detach.rs` 的日志句柄初始化与写入路径，一处改动；不引入配置项（与仓库其他轮转常量同等对待，硬编码即可，会话保留天数硬编码是既有先例）。

## 验收设想

1. 构造输出超过 8 MiB 的 serve 会话，断言出现 `serve.log.1` 且 `serve.log` 重新从 0 开始（具名测试）。
2. 世代只保留一代，第二次滚动时旧 `serve.log.1` 被覆盖（断言目录内最多两个文件）。
