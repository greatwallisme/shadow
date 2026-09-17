# Shadow LSP 配置指南

本文档描述如何为 shadow 配置各语言的 LSP（Language Server Protocol）支持。
文中所有配置写法与安装步骤均为本机（Debian 12）实测通过，验证日期 2026-09-17。
机制与设计背景见 `doc/reference/lsp-mechanisms-comparison.md`；行为契约见
`specs/shadow-203-lsp-manager-tool-config.spec.md` 与 `specs/shadow-204-lsp-diagnostics-wiring.spec.md`。

## 1. 能力概览

配置好后，模型获得一个 `lsp` 工具（位置一律 1-based 行:列）：

- 9 个操作：`goToDefinition` / `findReferences` / `hover` / `documentSymbol` /
  `workspaceSymbol` / `goToImplementation` / `prepareCallHierarchy` / `incomingCalls` / `outgoingCalls`
- 诊断注入：server 推回的编译/语法错误在每次 provider 请求组装前自动注入模型上下文
  （回合起点自然覆盖回合边界，工具轮间即时可达；每文件 10 条、每轮 30 条、
  4000 字符上限，超长单条消息显示层钳制 500 字符）；TUI 同步显示
  「server + severity 计数」headline 与前 6 条明细预览
- Edit/Write 落盘自动同步（didChange 全量文本 → didSave），git-ignored 结果自动过滤
- 按扩展名路由到对应 server，惰性启动（首次访问该语言文件时才 spawn 进程）

## 2. 配置放在哪（先读这一节，写错位置不生效）

`[lsp.servers.*]` 是**安全键**。三层落点规则（本机 `shadow config` 双向实证）：

| 落点 | 是否生效 | 条件 |
| --- | --- | --- |
| 项目层 `shadow.toml`（随 git 提交） | **永不生效**，启动时剥除并告警 | 无（安全键不随 git 走，与是否受信无关） |
| 项目私有层 `.shadow.local/shadow.toml`（项目根目录，不提交） | 生效 | 该项目受信：环境变量 `SHADOW_TRUST_PROJECT=1` |
| 全局层 `<HOME>/.shadow/shadow.toml` | 生效 | 无条件（机器级，对所有项目生效） |

注意事项：

- **全局层路径是 `<HOME>/.shadow/shadow.toml`**。仓库内 `shadow.toml.example` 样例注释所写的
  `~/.config/shadow/shadow.toml` 已过时——实现源 `crates/shadow-config/src/lib.rs:1124-1129`
  读 `HOME`，XDG_CONFIG_HOME 不参与解析（实测：设了 XDG 后 `shadow config` 的 provider 段为空）。
- **受信开关**：`SHADOW_TRUST_PROJECT=1` 只信任"当前工作目录"这一个项目。未受信时
  `.shadow.local` 里的 lsp 配置被剥除，`shadow config` 可看到逐条告警
  （`security key 'lsp.servers.*' ... this project is untrusted`）。
- 建议长期方案：个人常用语言写全局层；某个项目需要特殊 server 时写该项目的 `.shadow.local`。

## 3. 通用配置键（全部 server 通用）

每个 server 是 `[lsp.servers.<名字>]` 一节，名字任取（用于状态面与错误提示）。
键面定义源：`crates/shadow-config/src/lib.rs:1948-1974`。

| 键 | 类型 | 默认 | 说明 |
| --- | --- | --- | --- |
| `command` | 字符串 | 必填 | server 可执行文件。**建议绝对路径**（相对路径依赖启动时的 PATH，后台/远程模式易踩空） |
| `args` | 字符串数组 | `[]` | 追加到 command 的参数（如 `--stdio`） |
| `env` | `KEY=VALUE` 字符串数组 | `[]` | 子进程附加环境变量，大小写保留 |
| `extension_to_language` | 表 | 必填 ≥1 项 | 扩展名 → languageId。键自动小写并去掉前导点（`"RS"`/`".rs"` 均合法，等价 `"rs"`） |
| `diagnostics` | 布尔 | `true` | 该 server 的诊断是否进入模型上下文 |
| `startup_timeout_secs` | 正整数 | `30` | 握手（initialize 往返）期限，超时判启动失败 |
| `restart_on_crash` | 布尔 | `true` | server 进程崩溃后是否自动重启 |
| `max_restarts` | 非负整数 | `3` | 崩溃重启预算，用尽后该 server 永久错误态 |
| `shutdown_timeout_secs` | 正整数 | `10` | 优雅停止期限，超时强杀 |
| `initialization_options` | 表 | 无 | 逐字透传 initialize 握手的 `initializationOptions` |
| `settings` | 表 | 无 | 启动成功后经 `workspace/didChangeConfiguration` 下发的 server 设置 |

另有一个**顶层键** `[lsp].max_open_documents`（不在 server 节内）：文档 LRU 上限，
默认 50；超出后最旧文档被逐出（补发 didClose），再访问时自动重开。

启动失败隔离（contract 203）：某个 server 的 command 不存在或握手失败，只该 server
进入永久错误态，其余 server 正常服务——所以多配一个暂时没装的语言不会拖垮其他语言。

## 4. 各语言配置

### 4.1 Rust — rust-analyzer

**需要安装**：

- 前置：Rust 工具链（rustup）
- server：`rustup component add rust-analyzer`
- 本机实证：`/root/.cargo/bin/rust-analyzer`（rustup 安装路径）

```toml
[lsp.servers.rust]
command = "/root/.cargo/bin/rust-analyzer"

[lsp.servers.rust.extension_to_language]
rs = "rust"
```

注意：rust-analyzer 启动后会对工作区做索引（首次较慢），`startup_timeout_secs` 默认 30s
约束的是 initialize 握手（不等索引完成），通常无需调大。

### 4.2 Go — gopls

**需要安装**：

- 前置：Go 工具链。安装最新 gopls 需要较新的 go（旧版 go 工具链跑
  `go install golang.org/x/tools/gopls@latest` 会解析到旧模块图而报
  `module golang.org/x/tools@latest ... does not contain package golang.org/x/tools/gopls`；
  本机 go 1.19.8 即踩此错）。旧工具链请按 gopls 官方发布说明钉一个兼容的 gopls 版本。
- server：`go install golang.org/x/tools/gopls@latest`（装到 `$HOME/go/bin/gopls`）
- 本机实证：`/root/go/bin/gopls`（v0.20.0，既有安装，与 go 1.19.8 工作区配合正常）

```toml
[lsp.servers.go]
command = "/root/go/bin/gopls"

[lsp.servers.go.extension_to_language]
go = "go"
```

注意：gopls 以 module 模式工作，查询的目录需有 `go.mod`（无模块目录会退化为降级体验）。

### 4.3 Python — pyright

**需要安装**：

- 前置：Node.js + npm
- server：`npm install -g pyright`（一个包装两个二进制：检查器 `pyright` 和语言服务 `pyright-langserver`）
- 本机实证：`/root/.nvm/versions/node/v24.6.0/bin/pyright-langserver`（pyright 1.1.414，npm 新装）

```toml
[lsp.servers.python]
command = "/root/.nvm/versions/node/v24.6.0/bin/pyright-langserver"
args = ["--stdio"]

[lsp.servers.python.extension_to_language]
py = "python"
```

注意：**`--stdio` 不可省**——pyright-langserver 缺参时直接退出（提示要求 --node-ipc/--stdio/--socket 之一）。
本机用 nvm 管理 node，路径带版本号，**node 升级后这两处路径要同步改**。

### 4.4 TypeScript / TSX — typescript-language-server

**需要安装**（两个包，缺一不可）：

- 前置：Node.js + npm
- server：`npm install -g typescript-language-server`
- 语言实现：`npm install -g typescript@5`（提供 tsserver）
- 本机实证：`/root/.nvm/versions/node/v24.6.0/bin/typescript-language-server`（6.0.0）
  + typescript 5.9.3（npm 新装）

```toml
[lsp.servers.typescript]
command = "/root/.nvm/versions/node/v24.6.0/bin/typescript-language-server"
args = ["--stdio"]

[lsp.servers.typescript.extension_to_language]
ts = "typescript"
tsx = "typescriptreact"
```

**typescript@5 的 `@5` 不可去掉**（实测坑，2026-09）：`typescript@latest` 现为 7.0.2
（Go 原生化重写版），包里只剩 `bin/tsc`，**不再包含 `tsserver.js`**，language-server
握手会报 `initialize rejected (code -32603): Could not find a valid TypeScript installation`
然后退出。装 `typescript@5`（5.9.x 经典线）后 typescript-language-server 自动定位全局
node_modules 里的 tsserver，无需额外参数。typescript-language-server 明确支持 TS7 原生
server 之前不要升。

### 4.5 C / C++ — clangd（一个 server 管两种语言）

**需要安装**：

- 前置：无（发行版包自带依赖）
- server：`apt-get install -y clangd`（Debian/Ubuntu；其他平台用对应包管理器或 LLVM 官方源）
- 本机实证：`/usr/bin/clangd`（Debian clangd 14.0.6，apt 新装）

```toml
[lsp.servers.c_cpp]
command = "/usr/bin/clangd"

[lsp.servers.c_cpp.extension_to_language]
c = "c"
h = "c"
cpp = "cpp"
cc = "cpp"
cxx = "cpp"
hpp = "cpp"
hh = "cpp"
hxx = "cpp"
```

注意：`.h` 这里映射为 `c`。clangd 对头文件按内容自适应 C/C++；若某项目 `.h` 实为 C++
主体，在该项目 `.shadow.local` 里覆盖 `h = "cpp"` 即可。clangd 没有
`compile_commands.json` 也能对自包含源文件正常工作（documentSymbol/定义跳转实测通过）；
大型工程建议生成 `compile_commands.json` 以获得正确的包含路径与诊断。

## 5. 验证方法（两级）

1. **配置面**：`SHADOW_TRUST_PROJECT=1 shadow config`，输出 JSON 的
   `lsp.servers` 键应列出全部声明的 server。若看到
   `security key 'lsp.servers.*' ... ignored` 告警，说明写错了层（回看第 2 节）。
2. **真实回合**：对每种语言的样例文件让模型执行
   `lsp documentSymbol`（一次回合可查多个文件）。五个语言在本机的通过基线：
   rust=`main` 符号、go=`main` 10:6、python=`add`/`main` 带参数 children、
   typescript=`mul`/`answer`、c=`twice` 4:5、cpp=`Greeter` 类含嵌套方法。
   server 进程是惰性启动、会话退出即回收，验证后无残留。

## 6. 故障排查（本机实测过的失败形态）

| 现象 | 根因 | 处置 |
| --- | --- | --- |
| `shadow config` 出现 `security key 'lsp.servers.*' ignored — the project layer never carries security keys` | 配置写进了项目层 `shadow.toml` | 移到 `.shadow.local/shadow.toml` 或全局层 `<HOME>/.shadow/shadow.toml` |
| 同类告警但后缀 `this project is untrusted` | 写对了层（`.shadow.local`）但项目未受信 | 启动前 `export SHADOW_TRUST_PROJECT=1` |
| `lsp handshake failed for '<名字>': spawn failed` | `command` 路径不存在/不可执行 | 用绝对路径；`command -v <server>` 核对 |
| `initialize rejected (code -32603): Could not find a valid TypeScript installation` | 装了 typescript@7（无 tsserver.js） | `npm install -g typescript@5`（见 4.4 节） |
| pyright-language-server 启动即退 | 缺 `args = ["--stdio"]` | 补上（见 4.3 节） |
| go 查询体验降级/报找不到包 | 目录无 `go.mod` | 在 module 内查询，或补 `go mod init` |
| node 升级后 python/typescript 突然失效 | nvm 路径带版本号 | 更新 `.shadow.local` 里的绝对路径 |
| 单个 server 永久报错但其他语言正常 | 启动失败隔离（预期行为） | 修复该 server 的 command/环境后 `restart` 或重开会话 |

## 7. 本机当前生效配置（终态）

写于 `/root/project/shadow/.shadow.local/shadow.toml`，5 个 server：

| server 名 | 语言 | command | 版本（实证） | 安装方式 |
| --- | --- | --- | --- | --- |
| rust | rs | `/root/.cargo/bin/rust-analyzer` | rustup 组件 | 既有 |
| go | go | `/root/go/bin/gopls` | v0.20.0 | 既有 |
| python | py | `.../v24.6.0/bin/pyright-langserver --stdio` | 1.1.414 | 本日 npm 新装 |
| typescript | ts/tsx | `.../v24.6.0/bin/typescript-language-server --stdio` | 6.0.0 + typescript 5.9.3 | 本日 npm 新装 |
| c_cpp | c/h/cpp/cc/cxx/hpp/hh/hxx | `/usr/bin/clangd` | 14.0.6 | 本日 apt 新装 |
