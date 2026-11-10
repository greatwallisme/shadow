# Shadow IDE — VSCode 扩展

把 VSCode 的当前文件路径与选中代码范围推送给 shadow CLI，模型无需手动 `@` 提及即可感知编辑焦点。

- 打开/切换文件 → 模型下次收到消息时知道当前文件路径
- 选中几行 → 模型下次收到消息时知道文件路径 + 行范围 + 选中文本
- 与 shadow CLI 之间是 loopback WebSocket + 锁文件发现，仅 `127.0.0.1`，外部不可达

## 前提

- VSCode `^1.85.0`
- 已安装并可用 `shadow` CLI（扩展只是服务端，消费方是 shadow 进程）
- Node.js + npm（仅用于编译/打包）

## 编译

```bash
cd editors/vscode
npm ci          # 依据 package-lock.json 安装依赖
npm run compile # tsc -p ./，产物到 out/
```

`npm run watch` 增量编译。

`out/` 与 `node_modules/` 已 `.gitignore`，不入库——仓库只留源码，
发布形态是 VSIX 或本地开发加载。

## 安装

两种装法：

**A. 本地开发加载（现在就能用）**

```bash
code --extensionDevelopmentPath="$PWD/editors/vscode"
```

或直接打开 VSCode → `F1` → `Extensions: Install from VSIX...`（需先 `npm install -g @vscode/vsce && vsce package` 打出 VSIX）。

**B. marketplace 安装（等发布）**

扩展 id `shadow.shadow-ide`，发布后 `code --install-extension shadow-ide`。

装好后扩展随 `onStartupFinished` 自动激活：起 WebSocket server（`127.0.0.1:0` 随机端口），写锁文件 `~/.shadow/ide/<port>.lock`（0600）。无需任何配置。

## 验证已连通

在已装扩展的 VSCode 窗口里打开任意文件、选中几行。shadow CLI **会话启动时会自动扫描并连接**，
不需要先敲 `/ide`；TUI 状态栏尾部随即出现 `ide: <文件名>`（有选区时带行范围）。
敲 `/ide` 可查看当前连接与选区摘要。

提交任意消息（普通提示词、`/skill` 行或自定义命令）后，模型上下文里出现 `<ide-context>` 块；
该块只进模型面，界面上显示的仍是你输入的原话。

## 工作原理（排查问题时对照）

```
VSCode 窗口                              shadow CLI 进程
┌──────────────────────────┐            ┌──────────────────────────┐
│ 扩展                      │            │  ~/.shadow/ide/*.lock    │
│  onDidChangeActiveEditor │            │       ↓ 扫描             │
│  onDidChangeSelection    │            │  解析端口+token          │
│       ↓                  │            │       ↓                  │
│  WebSocket server        │◀──ws──────▶│  ws://127.0.0.1:<port>  │
│  127.0.0.1:<随机端口>    │  token 头   │  selection_changed 缓存  │
│       ↓                  │            │       ↓                  │
│  写锁文件 ~/.shadow/ide/  │            │  用户提交时拼入上下文    │
└──────────────────────────┘            └──────────────────────────┘
```

- 锁文件：`~/.shadow/ide/<port>.lock`，JSON 含 `pid` / `workspaceFolders` / `ideName` / `transport` / `authToken`
- 认证：握手头 `x-shadow-ide-authorization: <authToken>`，不匹配即 401 拒绝
- 推送：`selection_changed`（JSON-RPC 2.0 notification，camelCase）
- 每次激活生成新 token + 新端口，锁文件在扩展 dispose 时删除

## 排查

| 现象 | 排查步骤 |
|------|----------|
| `/ide` 显示「未安装」 | 1) `ls ~/.shadow/ide/` 是否有 `.lock` 文件；2) 无 → 扩展未激活，看 `Help → Toggle Developer Tools → Console` 里有无 `shadow-ide:` 报错；3) 有锁文件但 `/ide` 仍说未安装 → 锁文件 pid 已死，扩展崩溃残留，删掉该 `.lock` 重启 VSCode |
| `/ide` 显示「已安装未连接」 | 1) 扩展 Developer Tools Console 有无 `shadow-ide:` 报错；2) `cat ~/.shadow/ide/<port>.lock` 的 `authToken` 与扩展 Console 打印的是否一致（每次激活都会变）；3) 端口被占或防火墙拦 loopback（极罕见） |
| 连接后状态栏无 `ide:` 段 | 1) 在窗口里打开一个文件（扩展在连上时会立刻推一次当前状态）；2) `/ide` 看是否提示「已连接但没有文件」；3) 确认 TUI 是新版（ide 段只在 connected 时渲染） |
| 模型上下文无 `<ide-context>` | 1) 提交消息前选区非空；2) `/ide` 确认已连接且显示当前选区；3) 确认没有手动 `@` 覆盖 |

看扩展日志：`Help → Toggle Developer Tools → Console`，过滤 `shadow-ide:`。
看 shadow 端连接日志：`~/.shadow/diagnostics/` 与 `/ide` 回显。

## 协议参考

完整协议（锁文件字段、消息格式、`/ide` 状态与控制、错误处理）见 `../../doc/ide-design.md`。
合约与需求：`../../specs/generated/shadow-ide.spec.md`、`../../knowledge/requirements/req-shadow-049.md`。

## 不做

- 不做 shadow → IDE 反向调用（openFile / diff / saveDocument）——协议预留 `tools/call` 方向，后续扩展
- 不做 Zed / JetBrains（Zed WASM 沙箱无 socket API）
- 不做 TLS（loopback 流量）
