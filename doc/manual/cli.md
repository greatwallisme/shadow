# CLI 参考

```
shadow                                交互 TUI（默认）
shadow run <PROMPT> [--json]          一次性 headless 执行
shadow rpc                            JSON-RPC 2.0 over stdio
shadow serve [--addr ...]             远程服务器（WS + Web UI）
shadow daemon <client|relay>          内网实例经公网中继
shadow config [--init]                生效配置 / 生成样例
shadow doctor [symbols]               健康检查 / 栈符号化
shadow stats                          debug metrics 资源摘要
shadow gc [--dry-run]                 清过期会话与孤儿 blob
shadow audit <SESSION_ID>             导出脱敏审计
shadow mcp <add|refresh|list|remove>  MCP 服务器管理
shadow vault <set|get|list|remove|passwd|run>  vault 管理
```

## 全局 flag

| flag | 作用 |
| --- | --- |
| `--resume [<id\|标题>]` | 恢复会话；不带值是选择器。紧跟的一个词会被当 id/标题（即使它是子命令名），在子命令后面请写 `--resume=<id>` |
| `-c`, `--continue` | 恢复本项目最近一个可恢复会话 |
| `--no-approve` | 本会永不自动放行：所有本会"问"的操作都被拦成拒绝 |
| `--debug` | 把脱敏调试帧打进实时事件流（TUI 暗色行 / `run` 走 stderr / `rpc` 走 `agent.debug`）。`serve` 拒绝这个 flag |
| `--minimal` | 记录最小启动档（`SHADOW_MINIMAL=1` 同效）。只影响新会话；恢复时跟随会话头 |
| `--add-dir <DIR>` | 追加工作目录，可重复；按会话持久化并在 resume 时恢复。`rpc` 拒绝，`serve` 接受 |
| `--system-prompt <TEXT>` | 替换系统基线 prompt。与 `--system-prompt-file` 互斥；与 `--minimal` 互斥 |
| `--system-prompt-file <PATH>` | 从文件读基线。启动时检查 `{{TOOLS}}` 占位符：缺失则告警并追加工具段 |

## 各子命令的要点

### `shadow run`

```bash
shadow run "把 src/lib.rs 的错误处理改成 Result"
shadow run "..." --json                  # 结构化报告
shadow run "..." --fixture <FILE>        # 回放录制转录，不调 provider
shadow run "..." --resume <id>           # headless 恢复（必须给值）
```

`--debug` 在这种模式下把调试帧写 stderr。

### `shadow rpc`

方法、通知、排队与取消语义见 [sdk-rpc.md](sdk-rpc.md)。

### `shadow serve`

```bash
shadow serve                                # 127.0.0.1:8917
shadow serve --addr 0.0.0.0:8917
shadow serve --addr 127.0.0.1:0             # 系统挑端口
shadow serve --addr 0.0.0.0:8917 --detach   # 后台常驻
```

细节见 [webui.md](webui.md)。

### `shadow config`

```bash
shadow config                # 打印合并后的生效配置（密钥打码）
shadow config --init         # 写带注释的 shadow.toml（不覆盖已有文件）
shadow config --init-prompt  # 写基线 prompt 模板到 prompt-baseline-template.md
shadow config --init-prompt ./my-prompt.md   # 指定路径（不覆盖已有文件）
```

`--init-prompt` 写出的是 `[prompt] baseline_file` 可用的骨架，占位符齐全（含
`{{TOOLS}}`），直接改它比从零写省事。

### `shadow doctor`

```bash
shadow doctor                          # 环境与配置健康检查
shadow doctor --dir <DIR>              # 看指定产物根下的 incident
shadow doctor symbols                  # 符号化 bundle 里的栈
shadow doctor symbols --bundle <DIR> --binary <PATH> --dir <DIR>
```

### `shadow stats`

```bash
shadow stats                  # 最近 metrics
shadow stats --last 5
shadow stats --session <id>
shadow stats --dir <DIR>
```

### `shadow gc`

```bash
shadow gc --dry-run   # 只报告
shadow gc             # 真删
```

一次跑三条规则：过期会话清扫 → 打标记 → 孤儿 checkpoint blob 清扫。

### `shadow audit`

```bash
shadow audit <session-id>                    # 默认 JSONL 记录投影
shadow audit <session-id> --format csv       # seq,type,turn_id 摘要
shadow audit <session-id> --out <path>
```

### `shadow mcp`

```bash
shadow mcp add docs -- npx -y @modelcontextprotocol/server-filesystem /tmp
shadow mcp add remote --url http://127.0.0.1:8080/mcp
shadow mcp add docs -- npx ... --env KEY=VALUE --trusted --connect-timeout-secs 15
shadow mcp add docs -- npx ... --global       # 写全局配置层
shadow mcp refresh [name]                     # 不给名字 = 全部
shadow mcp list
shadow mcp remove <name>
```

`-- <argv>`（stdio）与 `--url`（remote）**二选一**，都不给或都给会以 exit 2 报错。
`shadow mcp add` 会立即握手并持久化工具目录，所以下次启动从第一个请求起就带着完整
工具表。

### `shadow vault`

```bash
shadow vault set <name>            # 口令与值都不回显
shadow vault get <name>            # 只显示元数据
shadow vault list                  # 两个 scope 都列
shadow vault list --global         # 只列用户级
shadow vault remove <name>
shadow vault passwd                # 轮换口令
shadow vault run --env NAME=vault://project/name -- <argv>
shadow vault run --env NAME --env VAR=vault://user/other -- <argv>
```

`--global` 选用户级 scope，缺省是项目级。`run` 的 `--env` 有两种写法：裸 `NAME`（在选定
scope 里找同名条目）与 `VAR=vault://scope/name`（显式 scope 引用）。

### `shadow daemon`

```bash
shadow daemon relay --bind 0.0.0.0:7000,0.0.0.0:8080 --allow /etc/shadow/relay.allow
shadow daemon client --relay relay.example.com:7000 --local-port 8081
```

细节见 [relay.md](relay.md)。

## 退出码

| 码 | 含义 |
| --- | --- |
| `0` | 成功 |
| `1` | 运行时失败（回合出错、导出失败等） |
| `2` | 用法 / 参数错误（互斥的 flag、非法取值、拒绝的 flag 组合） |

配置错误（未知键、类型错、必填缺失）在启动期以非零码退出并**点名**那个键，不会静默
取默认值。

## 环境变量

| 变量 | 作用 |
| --- | --- |
| `SHADOW_TRUST_PROJECT=1` | 项目受信 |
| `SHADOW_POLICY_FILE` | 管理策略文件路径 |
| `SHADOW_MINIMAL=1` | 等同 `--minimal` |
| `SHADOW_EFFORT` | 覆盖 effort 档 |
| `SHADOW_LOG` | 日志级别 |
| `SHADOW_SERVE_TOKEN` | serve 固定 token（可写 `vault://`） |
| `SHADOW_VAULT_PASSPHRASE` | 非交互面的 vault 口令 |
| `DEEPSEEK_API_KEY` / `OPENAI_API_KEY` / `ANTHROPIC_API_KEY` | provider 密钥 |
| `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY` / `NO_PROXY` | 代理（`[proxy]` 段优先） |

`SHADOW_<SECTION>__<KEY>` 形式只对固定的一组段生效：`permissions` / `provider` /
`sandbox` / `telemetry` / `effort` / `model` / `proxy`。写别的段会被接受但**什么也不
改变，且不报错**。

## 一个容易踩的坑

`--resume` 与 `--add-dir` 这类"可带值的 flag"在被 shell 展开时可能把后续 token 吃掉。
最稳的写法是长格式加等号：`--resume=<id>`。
