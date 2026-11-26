# 会话、resume、rewind 与审计

## 1. 会话就是文件

```
<项目>/.shadow/sessions/
├── <session-id>.jsonl          事件日志（首行会话头，其后每行一个事件）
├── <session-id>.facts.json     列表事实（标题、计数、是否已关闭）——侧车文件
└── <session-id>/subagents/
    └── <subagent-id>.jsonl     子代理运行日志
```

- **append-only JSONL**：文件即状态，没有数据库。
- 会话 id 是 uuidv7 且**跨 resume 复用**，所以恢复会话能继续吃到同一份缓存：
  OpenAI 兼容面把它当缓存命名空间锚（`prompt_cache_key` 是 `shadow:<model>`，
  模型粒度），Anthropic 面按会话尾块打标记，DeepSeek 面靠前缀字节稳定本身。- `facts.json` 只是加速列表的侧车，不是权威。读列表遇到缺侧车的会话会退化为零计数。
- 事件行的 `seq` 是会话级连续计数。

## 2. 版本与迁移

会话格式受合约冻结（`CURRENT_SESSION_VERSION`）。加载时**先迁移再使用**，未知的
未来版本会被拒绝而不是猜测。破坏性 schema 变更必须 bump 版本并配一条迁移步骤——
这条是硬约束，不会静默替换旧文件。

## 3. 恢复会话

```bash
shadow --resume                  # 打开会话选择器
shadow --resume <id|标题>        # 直接恢复
shadow -c                        # 恢复本项目最近一个可恢复会话
shadow run "..." --resume <id>   # headless 恢复（必须给值）
```

会话内：

```
/resume            # 选择器
/resume <id|标题>  # 直接恢复
```

注意 `--resume` 的位置语义：`--resume foo` 里 `foo` 会被当成 id/标题——即使它是子命令
名。要在子命令后面用，写成 `--resume=<id>`。

启动档（Full / Minimal）**跟随会话头**，不跟随当前旗标：恢复一个 Full 会话时，即便
这次启动带了 `--minimal`，它仍然是 Full。`--minimal` 只影响新会话。

## 4. 文件检查点与 `/rewind`

每回合开始前，宿主为每个被跟踪路径写一条 `FileCheckpoint`（内容哈希 + 权限位）；
`edit` / `write` / `apply_patch` 在落盘前先做一次备份。

```bash
/rewind
```

选择器给出三种恢复面（有文件检查点时）：

| 选项 | 作用 |
| --- | --- |
| `restore code + conversation` | 文件与对话都回滚 |
| `restore conversation only` | 只 fork 对话 |
| `restore code only` | 只恢复文件 |

只有对话恢复点时，只给 `restore conversation only`。

机制要点：

- blob 是内容寻址的，存在 `<项目>/.shadow/file-history/{sha256}`，同内容每项目只存一份。
- **变更检测永远按内容，不按 stat 指纹**——`cp -p` / `rsync -a` / `tar -x` 这类保留
  mtime 的写法会骗过 mtime 判据，一次漏判就静默跳过备份。
- 恢复本身是可逆的：恢复前先写一条 `source: "restore"` 的检查点。
- `[features] checkpointing = false` 时不做快照，`/rewind` 报"checkpointing is disabled"；
  早于 v15 的会话会拒绝代码恢复（它的 schema 存不下恢复安全所需的信息，拒绝好过
  "成功的"回滚却丢了自己的撤销路径）。

`/rewind` 只在空闲时可用。

## 5. fork

会话是**树**，不是线。从某个历史点继续会在树上开一个新分支，原分支不被改写。压缩
（`/compact`）同理：旧对话的处置走 fork 语义，不会原地覆盖。

## 6. 改名与标题

```
/rename 重构 provider 适配层
```

标题有两种来源：模型自动生成的（3–7 词）与你手动设的。手动标题优先，且是"最新者胜"。

## 7. 审计导出

```bash
shadow audit <session-id>                        # 默认写 JSONL 记录投影
shadow audit <session-id> --format csv           # seq,type,turn_id 摘要
shadow audit <session-id> --out <path>
```

审计是**同一批事件经脱敏投影**写出的第二份。`shadow serve` 在每个回合结束、会话文件
写入后自动追加到 `<项目>/.shadow/audit/<会话 id>.jsonl`（`[serve] audit_enabled`
默认开）。写入失败只警告一次，不影响回合。

脱敏的清单单源在 `shadow-protocol`，`redact_event` 的 match 是**编译期穷尽**的——新增
事件变体漏了匹配臂就是编译错误，不会静默漏掉一个敏感字段。

## 8. 清理

```bash
shadow gc --dry-run    # 只报告，不删
shadow gc              # 真删
```

一次 gc 跑三条规则：过期会话清扫 → 打标记 → 孤儿 checkpoint blob 清扫。检查点 blob
是内容寻址的，所以"孤儿"是能被精确判定的。

## 9. 子代理日志

每个子代理的完整转写写在 `<会话>/subagents/<subagent-id>.jsonl`，与父会话单文件归因
（`origin.subagent_id`）互补：

- 父会话里看到的是**归因后的**事件（谁做的、什么时候、用了什么工具、多少 token）。
- 子日志里看到的是**该子代理的完整时间线**。

注意：TUI 只有实时视图（`Ctrl+R`），**没有历史日志查询面**——这是已知开口。要查历史
就直接读那个 JSONL。

## 10. 一个项目只有一个驱动方

同一项目同时只允许一个驱动方持有锁（`<项目>/.shadow/project.lock`）。第二个实例
会被告知冲突进程是谁。`serve` 的 `/meta` 端点也暴露这份清单（不含项目根）。

这条存在是为了避免两个进程同时往同一个会话文件里 append。
