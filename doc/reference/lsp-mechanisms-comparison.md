# LSP 机制对比：Claude Code / Codex 实现取证与 shadow 设计

调研日期：2026-09-16。
取证对象：
- Claude Code 2.1.212 反编译产物：`/root/project/reference/claude-code/bun-demincer/work/claude-code-2.1.212/decoded-organized`（下称 `CC-ROOT`）
- OpenAI Codex Rust 源码：`/root/project/reference/codex/codex-rs`

结论先行：
1. **CC 有完整 LSP 实现**（vendored vscode-jsonrpc 客户端 + 按扩展名路由的管理器 + 9 操作工具 + 诊断被动注入双通道）；**Codex 零 LSP**（全仓定谳，代码智能完全靠 shell 工具 + apply_patch + MCP 外挂）。
2. shadow 若做 LSP，唯一可对照的实现是 CC；Codex 证明「无 LSP」是同类 harness 的可接受基线，shadow 做 LSP 属于超越两家参证的能力项。
3. shadow 侧设计落点全部勘察完毕（本文 §五），无未知接线点；决策项 D1-D7 待定夺。

---

## 一、CC LSP 实现机制取证

### 1.1 模块地图（反编译后真实分工）

| 文件 | 职责 |
| --- | --- |
| `CC-ROOT/model/3088.js` | `createLSPClient`——vendored vscode-jsonrpc 客户端（stdio 读写流 + MessageConnection） |
| `CC-ROOT/core/3089.js` | `createLspServer`——单 server 生命周期包装（start/stop/restart/请求重试/capabilities） |
| `CC-ROOT/plugins/3090.js` | `createLspManager`——多 server 注册表 + 按扩展名路由 + 文档同步（didOpen/didChange/didSave/didClose） |
| `CC-ROOT/plugins/3091.js` | `registerDiagnosticsHandlers`——订阅 publishDiagnostics |
| `CC-ROOT/plugins/3092.js` | `ELg()`——管理器单例状态机（not-started / pending / success / failed） |
| `CC-ROOT/team/3093.js` | 单例导出绑定（get / getStatus / isConnected / initialize / reinitialize / shutdown） |
| `CC-ROOT/plugins/3070.js` | `loadLspConfig`——从所有已启用 plugin 汇集 LSP 配置 |
| `CC-ROOT/plugins/3069.js` | `.lsp.json` / manifest 读取、变量展开、冲突检测、路径穿越阻断 |
| `CC-ROOT/provider/3506.js` | `buildLspRequest` / `processLspResults`——JSON-RPC 方法映射与结果统计 |
| `CC-ROOT/provider/3507.js` | `lspTool`——暴露给模型的工具本体 |
| `CC-ROOT/provider/3502.js`、`3505.js` | 结果格式化器（人类可读文本） |
| `CC-ROOT/shell/3068.js` | 诊断 pending 注册表 / 去重 / 限流 |
| `CC-ROOT/ui-shell/3503.js` | 工具名 `"LSP"` 与 `lspHelpText` |
| `CC-ROOT/logging/0741.js` | `lspServerSchema` / `lspServersSchema`（zod schema） |

### 1.2 配置 schema

单 server schema（`CC-ROOT/logging/0741.js:414-474`，strictObject）字段全集：

| 字段 | 类型 | 语义 |
| --- | --- | --- |
| `command` | string, min 1 | 禁空格（除非 `/` 开头），参数必须走 `args` |
| `args` | string[] | 可选 |
| `extensionToLanguage` | record（必填，≥1 项） | 文件扩展名 → LSP languageId 映射，**按语言路由的根基** |
| `transport` | `"stdio"` \| `"socket"`，默认 stdio | **socket 无任何消费点，死配置**（§1.7 怪点 2） |
| `env` | record<string,string> | 子进程环境变量 |
| `initializationOptions` | unknown | 直传 initialize 请求 |
| `settings` | unknown | start 成功后经 `workspace/didChangeConfiguration` 下发 |
| `workspaceFolder` | string | 缺省时运行时用 cwd 兜底推导 rootUri/rootPath |
| `startupTimeout` / `shutdownTimeout` | 正整数 ms | 可选 |
| `restartOnCrash` | boolean | 默认 true |
| `maxRestarts` | 非负整数 | 默认 3 |
| `diagnostics` | boolean，默认 true | `false` = 保留导航类操作但关闭诊断自动注入 |

无 `rootUri` 字段——运行时由 `workspaceFolder || cwd` 推导（`CC-ROOT/core/3089.js:60-108`）。

容器 schema（`CC-ROOT/logging/0741.js:524-541`）接受三态：字符串（相对 plugin 根的 `.lsp.json` 路径）/ 内联按名键控 record / 混合数组。

**配置来源定谳：仅 plugin 生态**。`settings/` 目录与 `CLAUDE_CODE_*` env 全零命中。三条加载路径：
- plugin 根 `.lsp.json`（`CC-ROOT/plugins/3069.js:20-61`，strictObject 校验）；
- plugin manifest `lspServers` 键（同文件 :56-59）；
- skill/agent frontmatter 透传（`CC-ROOT/plugins/2252.js:23-24` 白名单含 `lspServers`；`2251.js:98` 标 `@internal` 只透传不校验）。

安全细节：`safeResolvePath` 显式阻断路径穿越（`CC-ROOT/plugins/3069.js:13-19`，报 `Security: Path traversal attempt blocked in plugin ...`）；`${CLAUDE_PLUGIN_ROOT}` / `${CLAUDE_PLUGIN_DATA}` / `${CLAUDE_PROJECT_DIR}` / `${user_config.*}` / `${ENV}` 模板展开，缺变量报错（同文件 :131-157）；同一扩展名被同 plugin 两个 server 声明时产出 `lsp-extension-conflict` 警告（:158-183，文案在 `2832.js:159-162`）。

### 1.3 管理器生命周期

**启动初始化但不 spawn**：进程 `main()` 内同步触发（`CC-ROOT/session/6382.js:1778`，非 bare 分支调用 `Uvu()` = `WHt.initialize`）。`ELg` 的 `c()`（`CC-ROOT/plugins/3092.js:42-73`）置状态 pending、`createLspManager()`、异步 `initialize()`；后者（`CC-ROOT/plugins/3090.js:36-82`）只做三件事：`loadLspConfig()` 拉配置、校验 `command` 与非空 `extensionToLanguage`（:54-56）、`createLspServer()` **构建对象不 start**，并建 `extname(lowercase) → [serverName]` 路由表（:59-72）。同扩展名首注册者胜出，后续者仅 warn 不参与路由（:66-68）。generation 计数器防并发/陈旧 init（`3092.js:52,57,65`）。

**惰性 spawn**：`ensureServerStarted`（`CC-ROOT/plugins/3090.js:103-113`）在 `getServerForFile` 命中且 state 为 `stopped|error` 时才 `await S.start()`。触发点有二：
1. `lspTool.call` → `openFile`（`CC-ROOT/provider/3507.js:165-182`，文件 >10MB 直接拒绝，`_6g = 10000000`）；
2. Edit/Write 工具的 `changeFile`/`saveFile`（§1.5）。

**stdio only**：`CC-ROOT/model/3088.js:30-36` `silentSpawn(..., { stdio:["pipe","pipe","pipe"], env:{...processEnv, ...env}, extendEnv:false, cwd, windowsHide:true })`，随后 `StreamMessageReader/Writer` + `createMessageConnection`（:85-87）。

initialize 参数（`CC-ROOT/core/3089.js:60-108`）：`clientInfo: {name:"Claude Code", version}`；capabilities **只声明真用到的**——`workspace.configuration`（仅当 settings 非空）、`textDocument.synchronization {didSave:true}`、`publishDiagnostics {relatedInformation, tagSupport:[1,2]}`、`hover {contentFormat:["markdown","plaintext"]}`、`definition {linkSupport:true}`、`references`、`documentSymbol {hierarchicalDocumentSymbolSupport:true}`、`callHierarchy`、`general.positionEncodings:["utf-16"]`。start 成功且 settings 非空时推 `workspace/didChangeConfiguration`（:117-124），并对 server 的 `workspace/configuration` 请求按 `getNestedProperty(settings, section)` 应答（:51-59）。

**崩溃与重启**（`CC-ROOT/core/3089.js:30-45`）：子进程 exit 非零即 crash → state=error 计数；`restartOnCrash === false` 直接抛；否则 `maxRestarts ?? 3` 次上限，超限置永久错误。请求级重试：`-32801`（ContentModified）最多 3 次、500ms 指数退避（:194-210, :264-266）。

**stop**（`CC-ROOT/model/3088.js:170-213`）：`shutdown` 请求 + `exit` 通知 + `connection.dispose()` + 进程 kill（Windows 走 `sendSignal(pid)`）。管理器级 `shutdown` 用 `Promise.allSettled` 全量 stop 后清 4 张表（`3090.js:83-94`）；`reinitialize` 先 shutdown 再重建（plugin 集合刷新触发，`4388.js:55`）。

**文档 LRU**：`maxOpenDocuments = 50`（`CC-ROOT/plugins/3090.js:208`），openFile 后驱逐最旧文档并补发 `textDocument/didClose`（:21-35）。`/clear` 等会话重置清空诊断注册表（`3859.js:67`）。

### 1.4 协议面（方法全集）

客户端 → server 请求（`CC-ROOT/provider/3506.js:36-77` `buildLspRequest`）：

| 操作 | JSON-RPC method | 行 |
| --- | --- | --- |
| `goToDefinition` | `textDocument/definition` | :42 |
| `findReferences` | `textDocument/references`（includeDeclaration:true） | :47 |
| `hover` | `textDocument/hover` | :51 |
| `documentSymbol` | `textDocument/documentSymbol` | :53 |
| `workspaceSymbol` | `workspace/symbol`（query） | :55 |
| `goToImplementation` | `textDocument/implementation` | :58 |
| `prepareCallHierarchy` / `incomingCalls` / `outgoingCalls` | 先 `textDocument/prepareCallHierarchy`，再 `callHierarchy/incomingCalls` 或 `callHierarchy/outgoingCalls` | :63/:68/:73 |

文档同步通知（`CC-ROOT/plugins/3090.js`）：`didOpen`（:143）、`didChange`（:162，**全量文本** `contentChanges:[{text}]`）、`didSave`（:178）、`didClose`（:28，LRU 驱逐时）。

server → client 通知**仅订阅一个**：`textDocument/publishDiagnostics`（`CC-ROOT/plugins/3091.js:70`），带版本陈旧丢弃（server version < 本地当前版本时 drop，:86-94）。

**明确未实现**：`textDocument/completion`、`completionItem/resolve`、`textDocument/codeAction`、`textDocument/rename`、`textDocument/formatting`、`$/cancelRequest`、`window/logMessage`。CC 的判断是：模型不需要补全与格式化，导航 + 诊断两类足够。

### 1.5 模型上下文注入路径（核心：双通道）

**通道 A——`LSP` 工具（模型主动拉取）**（`CC-ROOT/provider/3507.js:80-270`）：
- 单工具名 `"LSP"`，9 操作枚举入参；`isReadOnly:true`、`isConcurrencySafe:true`、`shouldDefer:true`、`maxResultSizeChars:100000`。
- `shouldDefer` 意味着 deferred 工具：工具 schema 不进 API 请求，工具名以 system-reminder 形式出现、由模型的 ToolSearch 拉取全 schema（`CC-ROOT/messages/2706.js:47`、:53-55）——token 经济学：不查代码符号的会话完全不付 LSP 工具 schema 成本。
- `call()`：等管理器 pending → 未打开则 openFile（触发惰性 spawn）→ sendRequest 按扩展名路由 → `processLspResults` 统计 → `result` 字符串直接作为 tool_result.content。
- 格式化器（`CC-ROOT/provider/3502.js`）：definition/references（按文件分组 `Line L:C`）/hover（`` `Hover info at L:C:` ``+内容）/documentSymbol/workspaceSymbol/callHierarchy 三件套；**空结果有解释性文案**（:199 "No definition found. This may occur if the cursor is not on a symbol, or if the definition is in an external library not indexed by the LSP server."）。
- `filterGitIgnored`（`CC-ROOT/provider/3506.js:95-122`）：definition/references/implementation/workspaceSymbol 结果做 `git check-ignore` 批量过滤（分批 50、timeout 5000ms），避免外部库符号污染上下文。

**通道 B——诊断被动注入（system-reminder 附件）**，五步链路：
1. 采集：publishDiagnostics handler（`CC-ROOT/plugins/3091.js:70-132`）→ `formatDiagnostics`（URI→路径、severity 数字→Error|Warning|Info|Hint、保留 range/source/code）→ `addPendingDiagnostics`（attachmentSent:false）。
2. 暂存：`pendingDiagnosticsRegistry`（`CC-ROOT/shell/3068.js:6-15`）；容量常量：**每文件 10 条、总量 30 条**（:172-174）、已投递去重集 LRU 500 URI（`3069.js:10-11`）。
3. 消费：`deliverDiagnostics()`（`CC-ROOT/shell/3068.js:66-143`）跨 server 合并 → 对照已投递集合 JSON 归一化去重 → severity 排序 → 限量截断 → 回填已投递集合。
4. 挂接：`getLSPDiagnosticsAttachments`（`CC-ROOT/messages/4486.js:1228-1255`）注册为 `computeAttachmentWithTelemetry("lsp_diagnostics")`，与 IDE-MCP 诊断路径（:1217-1227）并列。
5. 成文（`CC-ROOT/messages/4524.js:2468-2472` + `process/3066.js:421-425`）：

```
<new-diagnostics>The following new diagnostic issues were detected:

<summary></new-diagnostics>
```

每条 `  <glyph> [Line L:C] message [code] (source)`；整体超 4000 字符截断加 `…[truncated]`；包裹 system-reminder + isMeta。

**通道 B 四重闸门**（全部命中才注入）：
- `CLAUDE_CODE_DISABLE_ATTACHMENTS || CLAUDE_CODE_SIMPLE || bareFork` → 整条附件管线关闭（`CC-ROOT/messages/4486.js:88-91`）；
- 工具清单必须存在 `Bash` 或 `PowerShell`，否则返回空（:1229-1235）——无执行工具的会话诊断无从修复，注了也白注；
- 仅主循环：`!t.agentId`（:104），子代理不注入；
- per-server：`config.diagnostics === false` 跳过注册（`CC-ROOT/plugins/3091.js:57-60`）。

**Edit/Write 后被动同步（诊断回流的触发器）**（`CC-ROOT/shell/3118.js:351-361` / `3120.js:237-247`）：
文件编辑落盘后，先 `clearDeliveredDiagnostics(path)` + `purgePendingByUri(path)`（清已投递记录，保证新诊断能**再次**注入——否则去重集会把修复后的新诊断吞掉），再 `changeFile`（didChange 全量文本）+ `saveFile`（didSave）。这就是 schema 里 `diagnostics` 字段描述「push publishDiagnostics into the agent context after edits」的实现。

### 1.6 工具面与闸门

- 工具注册：`CC-ROOT/ui/3607.js:62` `...(qt("true") ? [lspTool] : [])`——`qt("true")` 恒真（§1.7 怪点 1）。
- `isEnabled() = isConnected()`（`CC-ROOT/plugins/3092.js:29-37`：manager 存在 && server 数 >0 && 至少一个非 error）——**零配置则工具自动从清单消失**，不需要独立开关。
- 子代理不可用：`getAgentTools`（`CC-ROOT/tools/2701.js:67-95`）白名单不含 LSP。
- `td("lspServers")` 调用站点仅 1 处（`CC-ROOT/plugins/3092.js:43`）：bare/safe 模式下 `baseFeatureFlags.lspServers=false` → manager 根本不创建 → 工具消失 + 诊断 handler 不注册，**整树拔除式降级**。
- env 开关全集：`CLAUDE_CODE_SIMPLE` / `CLAUDE_CODE_SAFE_MODE` / `--bare` / `--safe-mode` / `CLAUDE_CODE_DISABLE_ATTACHMENTS`。不存在任何 `CLAUDE_CODE_*LSP*` 形态 env。

### 1.7 实现怪点（11 条，shadow 的反面清单）

1. `qt("true")` 硬编码恒真（`CC-ROOT/ui/3607.js:62`）——疑似移除 `CLAUDE_CODE_ENABLE_LSP` 后残迹。
2. `transport:"socket"` 死配置：schema 有（`0741.js:436`）、实现无（`3088.js` 只有 stdio 分支，全仓无 socket 消费点）。
3. `isLspRunning()`（`CC-ROOT/session/0128.js:877-879`）是滚动活动标志，与 LSP 无关——混淆名碰撞。
4. `workspaceSymbol` 被迫绑 `filePath`：schema 强制三参数，但 buildLspRequest 对它不产生 position（`3506.js:54-55`），server 靠扩展名路由「随便挑一个」。
5. call hierarchy 只取 `m[0]`（`3507.js:199-217`），不处理同一位置多个 callHierarchy item。
6. **错误路径走正常 tool_result 散文**：未初始化/无 server/超 10MB/异常均返回字符串 `data.result`（:152-162, :169-176, :184-196, :251-265），非 error block。
7. publishDiagnostics handler 连续失败 ≥3 次仅 WARNING 日志（`3091.js:117-131`），无退避无熔断。
8. manager failed 可被 plugin 刷新重建（`3092.js:48`）；`lspTool.call` 遇 pending 等、遇 not-started/failed 返回失败文案。
9. **`applyLspGrace` 免死金牌**（`CC-ROOT/plugins/2653.js:121-139`）：带 lspServers 的 plugin 写入 usage 豁免清单并刷新 `lastUsedAt`——因为 LSP 工具对模型调用频率低（deferred），会被 usage-based plugin 清理误杀。这承认了「LSP 对模型不可见」的结构性弱点。
10. 九个 LSP 文件 grep TODO/FIXME 零命中，但怪点 2/6 表明 socket 与错误传播属未完成面。
11. 营销文案 "out-of-process tooling; no model context cost"（`CC-ROOT/plugins/4867.js:1011`）与通道 B 事实不符——诊断块确实写进上下文。

---

## 二、Codex 定谳：零 LSP

### 2.1 存在性定谳（四路搜索全零）

| 搜索 | 范围 | 结果 |
| --- | --- | --- |
| `lsp-types` / `tower-lsp` / `lsp-server` / `async-lsp` / `language-server` | 所有 Cargo.toml | 0 命中 |
| `\blsp\b` / `language.?server` | codex-rs 全部源码 | 0 命中（约 20 个 "Help" 子串误命中已排除） |
| `textDocument` / `publishDiagnostics` / `didOpen` 等 LSP 方法字符串 | 全 repo | 0 真实命中 |
| `git log --all --grep` "language server" / "\blsp\b" | git 历史 | 0 commit |

两个命名陷阱：
- `lsp-types 0.97.0` 出现在 `codex-rs/Cargo.lock`，但只被 `starlark_syntax 0.14.2`（execpolicy 沙箱策略引擎的 Starlark 依赖）引用，codex 自身代码从未用。
- `codex-diagnostics` crate（`codex-rs/diagnostics/src/lib.rs:1-60`）是**进程内存/进度度量**（gauges / RSS / `proc_pid_rusage` / `/proc/self/statm` → OTEL），与 LSP 诊断零关系。

### 2.2 替代机制：纯工具驱动，无编译器智能

- 工具面 = shell/shell_command + unified_exec（长驻 shell）+ apply_patch + view_image + plan + mcp 等（`codex-rs/core/src/tools/handlers/`）。**没有 read_file/grep 一等工具**，文件读取走 shell；`ParsedCommand::Read/ListFiles/Search` 只是 shell 命令事后分类供 UI 展示（`codex-rs/core/src/tools/registry.rs:617-625`）。
- 编译器诊断反馈：**无专门机制**，就是 shell stdout/stderr 自然回灌（`codex-rs/tools/src/tool_output.rs:24` ToolOutput trait → `to_response_item` → `ResponseInputItem` → 下轮 messages）。apply_patch 后不自动跑 lint/format/编译检查（grep 零产品命中）。
- `file-search`（nucleo 模糊匹配）仅 TUI 弹窗、`file-watcher`（notify）仅 skills 热重载推 UI——均不进模型上下文。

### 2.3 可复用基础设施

- JSON-RPC：workspace 无独立 JSON-RPC crate；MCP 用官方 rmcp 3.0.0 SDK（`codex-rs/rmcp-client/`）；app-server 协议是**手写 JSON-RPC 框架**（`codex-rs/app-server-transport/src/`，仅 serde_json + tokio-tungstenite + UDS）。
- spawn 抽象：`codex-rs/rmcp-client/src/stdio_server_launcher.rs:68` `StdioServerLauncher` trait、:81 `StdioServerCommand { program, args, env, env_vars, cwd, protocol_mode }`、:100 `StdioServerTransport` 三态枚举——LSP stdio transport 可直接套此形状。
- 命令发现：`codex-rs/rmcp-client/src/program_resolver.rs`（Unix 透传 shebang / Windows `which` 补 `.cmd/.bat`）——LSP server 二进制发现同理。
- kill：`codex-rs/utils/pty/src/process_group.rs:90/230/236`（进程组 SIGTERM + macOS 沙箱逐成员兜底）。
- `codex-rs/stdio-to-uds/src/lib.rs` stdio↔UDS 双向泵——最接近 LSP 多路复用的现成模式。
- 配置先例：`codex-rs/config/src/config_toml.rs:260` `mcp_servers: HashMap<String, McpServerConfig>`；transport 枚举 Stdio/StreamableHttp（`config/src/mcp_types.rs:498`）；默认 startup 30s / tool 300s（`codex-mcp/src/rmcp_client.rs:91-92`）。

---

## 三、对照结论

| 维度 | Claude Code | Codex | shadow 现状 |
| --- | --- | --- | --- |
| LSP 客户端 | 有（vendored vscode-jsonrpc） | 无 | 无 |
| 配置来源 | 仅 plugin（.lsp.json/manifest/frontmatter） | — | 若做：shadow.toml `[lsp]`（无 plugin 生态） |
| spawn 时机 | 启动建表不 spawn，首文件访问惰性 spawn | — | 合约 186 后台装配先例直接适用 |
| 协议面 | 9 操作 + 4 文档同步通知 + 仅订阅 publishDiagnostics | — | 若做：对齐同面，砍 completion/codeAction |
| 模型面 | 双通道：deferred 工具拉取 + 诊断限量去重注入 | 纯 shell stderr/stdout 回灌 | 注入走 EventKind injected 家族 |
| 子代理 | 不可用（白名单排除） | — | 待定夺（D6） |
| 降级 | 零配置=工具自动消失；bare/safe 整树拔除 | 无可降级 | 降级不中止纪律（run.rs:1046 先例） |

设计启示：
1. CC 的三件套结构（工具拉取 / 诊断注入 / Edit-Write 挂钩）是完整答案；Codex 证明可以不做，但 shadow 已有 MCP 外挂生态，LSP 是自然的第三支柱。
2. CC 缺陷清单（死 socket / 恒真闸门 / 免死金牌 / 错误散文 / 无熔断）是 shadow 的反面验收清单。
3. CC 的 token 经济学设计值得照搬：deferred 工具 + 诊断限量去重 + 4000 字符截断 + 10MB 文件拒绝 + LRU 50 文档——每一层都在压制 LSP 对上下文与内存的占用。

---

## 四、shadow 红线核对

- **禁 SQLite / 嵌入式库**：LSP 客户端是进程外 JSON-RPC，零存储依赖。不违反。
- **禁 Responses API**：LSP 与 provider 无关。不违反。
- **禁本地模型**：rust-analyzer/gopls 等是确定性语言服务进程，非 LLM 推理。不违反（但需在合约中写明这一论证，防后续误判）。
- **禁向量/语义检索**：LSP 提供的是符号/引用/诊断的精确检索，非语义。不违反。
- **缓存前缀稳定第一法则**：诊断注入属于「回合边界附加内容」，与 174 TodoReminderInjected / 160 MemoryRecallInjected 同族——都发生在既有前缀之后的增量位置，不动系统提示与历史前缀。若实现为消息中段插入则违反；设计上必须在 turn 边界或 tool_result 之后附加。

---

## 五、shadow 侧设计（接线点全部实证）

### 5.1 新 crate：`shadow-lsp`

对齐 `shadow-mcp` 的形态（transport / client / error / tool / wiring 五件套）：

```
crates/shadow-lsp/
  src/
    frame.rs      Content-Length 帧编解码（LSP 规范：Content-Length: N\r\n\r\n{json}）
    transport.rs  LspStdioTransport：spawn 子进程 + 后台读循环（server 主动推通知）
    client.rs     LspClient：initialize 握手（capabilities 精确声明，对齐 CC §1.3）
                  + request（-32801 重试 3 次 500ms 退避）+ didOpen/didChange/didSave/didClose
    manager.rs    LspManager：扩展名→server 路由表（首注册者胜）+ 文档 LRU(50)
                  + 崩溃重启（max_restarts 默认 3）+ 诊断缓存（pending + 已投递去重集）
    error.rs      LspError 三分类（Transport/Protocol/Handshake）→ EventKind::Error 映射
    tool.rs       LspTool：单工具多操作，实现 shadow_core::tools::Tool
    wiring.rs     后台 spawn + 事件循环臂注册（合约 186 两分模式）
```

与 shadow-mcp 的**本质差异**（不可直接复用 `StdioTransport` 的原因）：
1. 分帧不同：LSP 用 `Content-Length` 头帧，MCP stdio 用换行分帧（`shadow-mcp/src/transport.rs:51`）——需独立 `frame.rs`。
2. 服务器主动推通知（publishDiagnostics）：`McpClient` 是纯请求-响应模型——LSP 需要后台读循环 + 共享状态缓存。
3. 有状态文档同步：didOpen/didChange/didSave/didClose + 版本号递增 + LRU 驱逐补 didClose。

### 5.2 配置面：shadow.toml `[lsp]`

对照 CC schema（§1.2）+ shadow-config 解析纪律（`mcp_servers_from_config` 先例，`crates/shadow-config/src/lib.rs:1731`）：

```toml
[lsp.servers.rust-analyzer]
command = "rust-analyzer"
args = []
env = []                       # KEY=VALUE 数组，保留大小写（对齐 mcp env 纪律）
extension_to_language = { rs = "rust" }
diagnostics = true             # 默认 true；false = 保留导航操作但关闭诊断注入
startup_timeout_secs = 30      # 默认 30（对齐 codex DEFAULT_STARTUP_TIMEOUT 先例）
restart_on_crash = true        # 默认 true
max_restarts = 3               # 默认 3
# initialization_options = ... # 直传 initialize（表透传）
# settings = ...               # start 后经 workspace/didChangeConfiguration 下发

[lsp]
# max_open_documents = 50      # 文档 LRU 上限，默认 50（CC 同值）
# max_diagnostics_per_file = 10
# max_total_diagnostics = 30
```

设计要点：
- **不提供 `transport` 字段**——CC 的 socket 是死配置（怪点 2），shadow v1 只做 stdio，YAGNI。
- **不提供 `workspaceFolder`**——运行时统一用会话 cwd 推导（CC 也是 cwd 兜底），v1 不加配置面。
- 误声明 → stderr 分类错误 + 会话继续建（降级不中止，`crates/shadow-cli/src/run.rs:1046` 纪律）。
- `shadow.toml.example` 必须同步（字节镜像守卫 `crates/shadow-cli/src/lib.rs:1142`）。

### 5.3 工具面：单个 `lsp` 工具（通道 A）

- 单工具 9 操作枚举入参（对齐 CC）：`go_to_definition` / `find_references` / `hover` / `document_symbol` / `workspace_symbol` / `go_to_implementation` / `prepare_call_hierarchy` / `incoming_calls` / `outgoing_calls`。
- `ToolDefinition` 映射：`is_concurrency_safe: true`（LSP 请求可并发）、`interrupt_behavior: Cancel`、`external_output: true`（server 产物是外部内容，进 shadow-sanitize 纪律）、只读无审批。
- 注册后 `definition()` 常驻工具清单；**server 零配置时工具不注册**（对齐 CC isEnabled 语义——但 shadow 是装配期决定，比 CC 运行期过滤更简单）。
- 结果人类可读格式化 + 空结果解释文案（对齐 CC `3502.js` 先例）+ git ignore 过滤（批 `git check-ignore`）。
- 超大文件（>10MB）与超大结果（截断上限）拒绝/截断。

### 5.4 诊断注入面（通道 B）

对齐 CC 五步链路，shadow 落点：
1. `shadow-protocol` 新增 `EventKind::LspDiagnosticsInjected { server, content }`；
2. 必须同时进 `injected_reminder_text()` 的 match（`crates/shadow-protocol/src/event.rs:796-804`——注释明言新增注入类不进此 match 会静默丢体）与 `is_audit_event()`（同文件 :874-932——harness 生成内容必须可审计）；
3. wire schema 版本 bump（v16 → v17，合约 034 迁移钉补步纪律）；
4. 注入时机 = 回合边界（对齐 174 todo reminder 的每轮附加位置），增量附加不动前缀（红线：缓存前缀稳定）；
5. 限量：10/文件、30/总、4000 字符截断、JSON 归一化去重 + 已投递 LRU——照搬 CC 常量；
6. per-server `diagnostics = false` 可关；**仅主循环注入，子代理不注入**（对齐 CC 闸门 3）。

### 5.5 Edit/Write 挂钩（诊断回流触发器）

shadow 的文件编辑工具执行落盘后：清该文件已投递记录 → didChange（全量文本）→ didSave。接线点在 shadow-core 文件编辑工具的执行尾部（对应 CC `3118.js:351-361` 模式），经 `ToolContext` 携带的 LspManager 句柄（Option，未装配时零开销跳过）。

### 5.6 装配面

对齐合约 186 两分模式（`crates/shadow-cli/src/run.rs:1025-1070` 先例）：
- 启动时解析 `[lsp]` 配置建路由表（不 spawn）；
- 后台任务等首个 spawn 触发（惰性）或直接并发预热（D5 决策）；
- `LspTool` 以 reserved 模式注册（`McpTool::reserved`/`connect_reserved` 先例，`crates/shadow-mcp/src/tool.rs:73/109`），spawn 完成后落地。

### 5.7 反面验收清单（源自 CC 11 怪点）

1. 不留恒真闸门残迹——任何开关必须真有消费点。
2. 不提供无实现的配置字段（无 socket）。
3. 错误路径走 `ToolOutput::is_error`（shadow 有 is_error 面可用，CC 因 CC 自身限制走了散文——shadow 不照抄）。
4. 诊断 handler 失败要有退避或至少有可观测计数，不做裸 WARNING 循环。
5. `workspace_symbol` 的参数 schema 与实际语义一致（filePath 应为可选）。
6. 不写「零上下文成本」之类与事实不符的文案。

---

## 六、决策项（已定夺，2026-09-16）

| # | 问题 | 定夺 | 理由 |
| --- | --- | --- | --- |
| D1 | 工具形态 | **单 `lsp` 工具 9 操作**（CC 式） | CC 已验证；单一工具面 schema 成本低 |
| D2 | 诊断被动注入 | **默认开 + per-server `diagnostics = false` 可关；仅主循环注入** | CC 默认开是主价值；限量去重已压制成本 |
| D3 | 配置来源 | **仅 shadow.toml `[lsp]`** | shadow 无 plugin 生态，frontmatter 透传是 CC plugin 体系特有 |
| D4 | 协议面范围 | **9 操作全集**（含 call hierarchy 三件套） | 「理解代码」高价值面；实现成本仅两个方法 |
| D5 | spawn 时机 | **惰性（首文件访问）** | rust-analyzer 冷启数秒，预热拖慢无 LSP 需求的会话启动 |
| D6 | 子代理可用性 | **不可用**（工具不注册进 subagent；诊断仅主循环） | CC 结论；诊断注入闸门 3 已定仅主循环，工具面跟随 |
| D7 | 推进方式 | **先立约再实现** | 项目纪律「先文档后代码」 |

---

## 七、验收标准（若立项）

1. `agent-spec lint --min-score 0.7` 新合约通过；`agent-spec lifecycle --code crates/shadow-lsp specs/shadow-202x-lsp.spec.md` 零 skip。
2. `cargo build --workspace` / `cargo clippy --workspace --all-targets` 零警告零错误；`cargo test --workspace` 全绿。
3. wire schema bump 后旧会话 JSONL resume 不破（合约 034 迁移钉补步）。
4. 反面清单 §5.7 六条逐条有对应测试或守卫。
5. 缓存前缀纪律：诊断注入点在会话前缀之后的增量位置，有测试断言注入不改变既有消息序列。
6. `shadow.toml.example` 与 SAMPLE_CONFIG 字节镜像守卫通过（含 `[lsp]` 段注释样例）。
