# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# shadow-webui — 内嵌 Web UI 资产（合约 029）

零构建 Vanilla JS（HLD 定案）：浏览器客户端是纯 HTML/JS/CSS，**无 bundler、无构建步骤、无框架**。

## 结构

- `assets/index.html` / `assets/app.js` / `assets/style.css` — 源文件即产物
- `lib.rs` — 编译期 `include_str!` 内嵌进 `shadow` 二进制；`WebAssets` 按各自 MIME type 服务，
  缺失文件报错而非崩溃。由 `shadow-server` 消费

## 边界

- 禁止引入任何构建工具链 / npm 依赖 / 前端框架——改 UI 直接改 `assets/` 三个文件
- 客户端只消费 WS 事件流（`shadow-protocol` 事件 JSON 投影），不含业务决策

## 验证

```bash
cargo test -p shadow-webui
cargo clippy -p shadow-webui --all-targets
```
