# 安全面

## 1. 三层权限判定

一条 bash 命令的裁决顺序是固定的：

1. **显式 deny 规则**（最高优先级）。deny 前缀在**任意命令边界**都生效——`git status;
   rm x` 会被 `rm` 规则拦下，不能靠复合命令绕过去。
2. **allow 规则 / 会话内放行列表**。
3. **启发式分类**：危险命令模式表。
4. 兜底：**危险或未知 → ask**。

`--no-approve` 把"本会 ask"的裁决一律变成 deny。`permissions.mode = "never"` 等价于
`--no-approve`；`"allow"` 自动放行分类过的命令；默认 `"ask"` 走完整审批流。

## 2. 规则文件

当前目录的 `shadow.rules` **无需配置即自动读取**；`permissions.rules_files` 追加更多。
格式（TOML）：

```toml
allow = ["git status", "cargo test"]
deny = ["rm -rf"]

[[network]]
allow = true
host = "crates.io"
port = 443
```

`allow` / `deny` 是**命令前缀**：命令的前导 token 与规则的前导 token 相等即匹配。
`rules_files` 不是安全键，项目层可配置。

## 3. 审批

四档模式：`allow` / `ask`（默认）/ `never`，加上 `--no-approve` 的会话级覆盖。

审批框在 TUI 里是 `y`（允许）/ `a`（本会话内允许）/ `n` 或 `Esc`（拒绝）。
Web UI 里是 `approval` 帧的 `allow` 布尔值。

**危险命令启发式**是兜底层，覆盖 bash / node / python / powershell / sudo / rm 等大前缀
清单。它不是白名单的对立面，而是"你忘了写规则时"的那道网。

## 4. 沙箱（仅 Linux）

```toml
[sandbox]
enabled = false
mode = "local_direct"     # 或 bubblewrap / container
writable = ["/home/me/code/my-project"]
readonly = ["/opt/datasets"]
image = ""                # container 模式需要
```

| 模式 | 行为 |
| --- | --- |
| `local_direct` | 直接执行，不做隔离（默认） |
| `bubblewrap` | 进程与文件系统隔离；自动以只读挂载 `/usr` `/bin` `/sbin` `/lib` `/lib64` |
| `container` | 容器隔离，需要 `image` |

未列出的路径在沙箱内不可访问。`enabled` 与 `mode` 是安全键；`writable` / `readonly` /
`image` 不是。

`--add-dir` 与 `[workspace] additional_directories` 的目录会追加沙箱挂载。

> 已知边界：Windows / macOS 的沙箱强化未实现；seccomp 未实现；`/tmp` 语义与 container
> 超时清理是两个已知缺口。

## 5. vault：本地加密凭据库

```bash
shadow vault set <name>          # 口令输入不回显
shadow vault get <name>          # 只显示元数据（名字、scope、长度），永不显示值
shadow vault list
shadow vault remove <name>
shadow vault passwd              # 轮换口令，重加密全部条目
shadow vault run --env NAME=vault://project/name -- <argv>
```

- 每个 scope 一个库：`--global` 是用户级，默认项目级。
- **Argon2id** 派生（OWASP 基线 m=19456 KiB / t=2 / p=1，参数随帧头存储）+ **AES-256-GCM**
  整文件单一密文域：条目名与值都进密文，明文永不落盘。
- KEK 只存在进程内存的专用匿名映射里，`mlock` + 不参与 dump，Drop 时清零。
- scope 标签进 AEAD associated data——换个文件就无法通过认证，而不是"解密出别的 scope
  的内容"。
- 「口令错」与「文件被篡改」统一报同一种错误（GCM 认证标签原理上不可区分）。
- 项目库若未被 gitignore，启动时 **stderr 告警**；`set` 会自动在 `.gitignore` 里补覆盖
  行。

在配置里引用：任何字符串值都可以写 `vault://<scope>/<name>`，例如
`SHADOW_SERVE_TOKEN=vault://project/serve_token`。

## 6. 信任门控：项目层与个人层的边界

这是最容易踩的一条。项目未受信时：

- 项目的 `AGENTS.md` / `CLAUDE.md` **不注入**模型上下文。
- 项目级 skills / agents / slash commands / `.shadow/lua/` **一个都不收集**。
- 个人配置层（`.shadow.local/`）里的**安全键不生效**。

受信方式：`SHADOW_TRUST_PROJECT=1`。

为什么个人层要额外要求受信：`.shadow.local/` 在你自己的机器上是 gitignore 的，
但如果你 clone 了别人的仓库、而那个仓库里塞了一个 `.shadow.local/shadow.toml`，那份
文件就是不可信的。这道门防的正是"打开别人的仓库就泄露 key"。

## 7. 配置安全键

项目层不得声明安全键，写了会被剥离并告警。受影响的家族见
[config.md §3](config.md)。判据是 `shadow-execpolicy` 的 `SecurityKeyPolicy::classify`
单一源。

## 8. 提示注入清洗

外部内容进模型上下文前必须过 `sanitize_for_model_context`（单源）：

- 不可见字符剥离；
- 尖括号中和，防止伪造标签；
- 外部内容包成 `<external-data>` 块。

三个消费面各有各的信任判定：

| 面 | 处理 |
| --- | --- |
| 工具输出（如 `read`、`web_fetch`） | 走 `<external-data>` 单标记包裹管线 |
| MCP 工具输出 | 默认过清洗；`trusted = true` 才直通 |
| 记忆内容 | 走 `sanitize_trusted_content_neutralized`（完整中和，不包包裹块）——它是内部内容，但正文由模型/用户撰写，伪造标签不能存活 |

`@` 提及走的是 `read` 工具同一套判据，所以不能借提及绕开沙箱边界。

## 9. 敏感路径

写入面（`shadow.*` 的写接口与 `mkdir`）对以下三类路径**具名拒绝**：

- 执行面：`.git/hooks/**`、`.git/config`
- 凭据：`vault.enc`、`.shadow.local/**`
- 取证：`.shadow/sessions/**`、`.shadow/audit/**`

判定是**成分级**（`my.git` 不命中）、**大小写不敏感**（NTFS 语义，`.GIT` 同样命中）、
且在 **canonicalize 之后**（界内符号链接不能洗白目标）。读面不受这条约束。

## 10. 会话与审计的脱敏

- 会话导出与审计投影都过同一套敏感键 redaction（清单单源在 `shadow-protocol`）。
- `redact_event` 的匹配是**编译期穷尽**的：新增事件变体漏了臂就是编译错误。
- 审计是脱敏后的第二份文件，随项目移动。

## 11. 遥测

`[telemetry]` 两项默认全关。未做任何配置时**不上报任何数据**。

## 12. 一个 checklist

新接一个不可信的输入源时，按这个顺序问：

1. 它进提示前过 `sanitize_for_model_context` 了吗？
2. 它是"外部数据"还是"内部内容"？（决定包不包 `<external-data>` 块）
3. 它能不能触达文件写面？如果能，敏感路径判据覆盖了吗？
4. 它的配置键里有没有安全键？项目层应该剥掉吗？
5. 它需要项目受信才生效吗？
