# shadow-ide — CLI 感知 VSCode 当前文件与选区（REQ-SHADOW-049）

VSCode 扩展在本机起 WebSocket server 并把端口与认证 token 写进 `~/.shadow/ide/<port>.lock`；
本 crate 扫该目录、用锁文件里的 token 连上**与本会话工作域有交集**的活服务器、缓存最近一次
`selection_changed`。提交时宿主读缓存把上下文拼进用户消息；缓存只交出落在工作域内的选区
——`~/.shadow/ide/` 是全机共享的，别的项目的窗口不该污染本会话。

## 模块

- `lock.rs` — 锁文件：`~/.shadow/ide/<port>.lock`，JSON 含 pid / workspaceFolders / ideName /
  transport / authToken。扫描时跳过 pid 已不存在的锁文件；目录 0700、文件 0600
- `client.rs` — WebSocket 连接与 `x-shadow-ide-authorization` 握手头；**只连 loopback**；
  断开即清缓存并移除状态标记，会话不中断。`spawn_inner` 对每次扫描（首扫与重扫）用
  `owned_locks` 按 `workspaceFolders` 预筛——与会话工作域无交集的窗口不起泵
- `protocol.rs` — `selection_changed` 通知形状（text / filePath / fileUrl / selection 四字段，
  selection 含 start/end/isEmpty）；缓存只保留最新一条
- `scope.rs` — `WorkspaceScope`：会话工作域（闭包读活根）与词法归属判定
  （`shadow_protocol::pathing::path_within`）；`overlaps` 是连接预筛，`contains` 是读点判据
- `selection.rs` — 上下文渲染：带选区 → 完整块（路径 + 行范围 + fenced 选中文本）；
  只有文件 → 一行路径；两者皆无 → 不注入。缓存带 scope（`CachedSelection::scoped`），
  四个读点（`get_with_key` / `peek_with_key` / `status_bar_fragment` /
  `foreign_scope_selection`）按**当前**工作域过滤

## 边界

- 禁在本 crate 实现 `/ide` 命令面、状态栏渲染或 prompt 注入时机——那些属 shadow-cli / shadow-tui；
  本 crate 只产出上下文文本与状态片段
- 禁连接非 loopback 地址的锁文件；禁绑 `0.0.0.0`
- 禁在日志 / 诊断 / 错误文案里出现 `authToken` 值
- 禁让连接断开后保留缓存选区（陈旧选区会被当作当前上下文注入）
- 禁让 `filePath` 落在会话工作域之外的选区进入 pill / 摘要 / 注入块——那是别的项目的内容
- 禁把窗口的 `workspaceFolders` 当成归属判据（它只在连接侧做预筛）；禁在 `update` 时一次性丢弃域外选区（工作域随 `/cd`、`/add-dir` 变，判据必须在读点求值）
- 禁把非 `<port>.lock` 形式的文件名当端口来源；禁在多条通知之间保留流水账（缓存是「最新一条」）

## 验证

```bash
cargo test -p shadow-ide
# 生产缓存必须带 scope：test_production_ide_cache_is_scoped_structural 在 shadow-cli 侧把守
cargo clippy -p shadow-ide --all-targets
# 改本 crate 任何行为前：先在 specs/generated/shadow-ide.spec.md 补场景，再改代码。
agent-spec lifecycle --code . specs/generated/shadow-ide.spec.md   # 跨 crate 一律 --code .
```

扩展侧（TypeScript）验证面是 `tsc --noEmit`：`cd editors/vscode && npx tsc --noEmit`。
