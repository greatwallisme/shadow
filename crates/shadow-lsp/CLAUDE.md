# shadow-lsp — LSP 客户端（202/203/204）

Language Server Protocol 客户端：stdio 单传输（`Content-Length` 头帧，非 MCP 换行分帧）。
三层切分：`frame.rs`（帧编解码）→ `connection.rs`（连接：后台读循环/响应按 id 路由/通知分发/
server 请求应答钩子/EOF-崩溃双判据回收）→ `client.rs`（握手、9 操作协议面、文档四通知版本管理、
-32801 重试、请求级超时、shutdown→exit→kill 优雅停止）。

## 协议面纪律（202 硬约束）

- **坐标单源**：工具边界 1-based，wire 边界 0-based——`protocol.rs` 的 `Position` 是唯一转换点，禁止散布
- 协议面只发 9 操作 + 生命周期（initialize/initialized/shutdown/exit）+ 文档四通知；
  不发 completion/codeAction/rename/formatting/`$/cancelRequest`（与 CC 未实现面同判）
- 诊断订阅只收 `textDocument/publishDiagnostics`；版本陈旧（通知 version < 本地文档 version）丢弃并计数
- 请求重试仅 `-32801`（ContentModified）：最多 3 次、500ms 起指数退避；其余错误码立即 Protocol 收束
- 子进程 `kill_on_drop` + Drop 收尸；崩溃回调恰好一次；未知通知忽略、未知 server 请求回 -32601
- 帧上限 16MiB（`MAX_FRAME_BYTES`），超大帧在分配缓冲前拒绝

## 测试基建

- `src/bin/mock_server.rs`（bin 名 `shadow-lsp-mock`）：JSON 脚本驱动的 mock server，
  经 `env!("CARGO_BIN_EXE_shadow-lsp-mock")` 取路径；脚本面见 bin 文件头注释
- 细粒度时序用 `tokio::io::duplex` 内存管道（测试扮演 server），进程级行为用真 mock

## 配置变量展开面（REQ-SHADOW-042-LSP）

server 配置的 `command` 各元素与 `env` 各值在 **`Connection::spawn` 之前**经与 MCP 面同一
展开器（`shadow-protocol::env_expand` 单源）展开：`${VAR}` / `${VAR:-default}`；缺失且无
默认 → 连接失败并列出全部缺失名，不静默置空。

```toml
[lsp.servers.rust-analyzer]
command = ["${HOME}/.cargo/bin/rust-analyzer"]
[lsp.servers.rust-analyzer.env]
RUST_LOG = "${RUST_LOGLEVEL:-info}"
```

## 验证

```bash
cargo test -p shadow-lsp
cargo clippy -p shadow-lsp --all-targets
# 改本 crate 任何行为前：先在 specs/generated/shadow-lsp.spec.md 补场景，再改代码。
# 七步法见仓库根 AGENTS.md（合同先于代码；第 4 步失败只许修码，不许改场景）。
agent-spec lifecycle --code . specs/generated/shadow-lsp.spec.md   # 跨 crate 一律 --code .
```
