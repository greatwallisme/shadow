# shadow-vault — 加密凭据库使用指南

vault 是 shadow 的口令保护凭据库：把 provider api_key、ssh 口令、serve token、mcp
敏感值等秘密以加密形式存在本机，配置文件里只留一个 `vault://` 引用。本文件面向
**使用者**；维护者向导见同目录 `CLAUDE.md`。

## 它能防什么

- 拿到 vault 文件 + shadow 全部源码（但没有口令）的人，**恢复不出任何一条秘密**：
  加密钥由口令经 Argon2id 派生，密文是 AES-256-GCM，条目名和值都在密文里
  （打开文件连条目叫什么都看不见）。
- 秘密不进任何观测面：shadow 的日志、会话记录、审计投影、错误消息都不出现明文；
  `shadow vault get` 只打印元数据（名称/scope/长度），永远不打印值。
- 拿到文件的人**不能靠伪造帧头把库打开**：帧头字段有独立合理性上界，整帧体积也有
  上限（16 MiB），超大文件按分类错误拒绝而不是按它的长度分配内存。
- 库目录里的**预置符号链接不能把密文写进别的文件**：原子写的临时名带随机后缀，
  创建用 `O_EXCL`（`create_new`），已存在的路径一律拒绝。
- 派生钥与解密出的整表存在**专用匿名映射**里：尽力（best-effort）`mlock` 进物理内存，
  Linux 下再标 `MADV_DONTDUMP`；离开作用域时先清零再解除映射。

它不防什么（本地凭据库的物理边界）：

- 持有本机用户权限的攻击者可以从进程内存或已解锁会话里拿走秘密——任何本地
  vault 都一样。`mlock`/`MADV_DONTDUMP` 挡的是 **swap 与 core dump 落盘**，
  不挡能读本进程内存的同用户进程；容器里 `RLIMIT_MEMLOCK` 常为 0，此时加固
  静默退化为「未锁定」（库照常可用，这是有意的取舍）。
- **`SHADOW_VAULT_PASSPHRASE` 本身就是一个秘密**：它能解开库里全部条目，比任何
  单条凭据都值钱。因此它不会被交给模型可驱动的子进程：`bash` 工具、沙箱执行器、
  `vault run` 注入的子进程都看不到它（`vault run --env` 指向该变量名会被直接拒绝）。
  但**你自己**从这个 shell 启动的任何程序都会继承它——用行内前缀形式
  （`SHADOW_VAULT_PASSPHRASE=… shadow serve`），别写进 shell 配置或 CI 日志。
- **信任一个项目 = 该项目代码可见你的全部秘密**：项目受信后（`SHADOW_TRUST_PROJECT=1`），
  它的 `.shadow/lua/` 插件可以 `shadow.vault.get(...)` 并把值发到任意 URL，项目层
  hooks / MCP 的 `env`/`headers` 也会解析 `vault://` 并交给子进程。加密保护的是
  **文件**，不是「项目代码看不到你的 key」；那道边界是信任开关。不受信项目这些面
  全部被剥离。
- 口令本身泄露（口令是唯一钥匙，没有恢复通道）。
- 消费方拿到的是明文：`vault run` 注入的子进程、lua http header 的出站请求，
  物理上必须携带明文。
- **没有防回滚**：文件被换回旧版本时，只要那版的口令仍然有效（例如轮换口令前
  拷走的副本）就能解开。`passwd` 只保护之后写出的帧；怀疑口令泄露时要同时轮换
  库里真实的凭据。
- 文件体积/条目数量/条目长度可从密文长度估算，帧头（KDF 参数、盐、nonce）是明文，
  所以文件可被识别为 shadow vault。
- Windows 面是弱化的：没有目录 flock（并发写只靠原子替换），权限位由平台 ACL
  决定而非 0600。
- 并发写是 last-writer-wins：两个进程同时 `set` 会静默丢一次更新（整文件重写的
  设计取舍）。

机器绑定、云同步、跨会话免输口令（keyring/缓存文件）在 v1 均为明确否决项。

## 快速上手

```console
$ cd /path/to/your/project
$ shadow vault set deepseek-key          # 提示输入口令（新建库时输两遍确认），再输值（不回显）
$ shadow vault get deepseek-key          # 只看元数据
name: deepseek-key
scope: project
length: 43
$ shadow vault list
user: (no vault file)
project deepseek-key 43
```

然后让配置引用它，而不是写明文：

```toml
[provider.deepseek]
api_key = "vault://project/deepseek-key"
```

启动 shadow 时会提示输入一次库口令（空输入跳过则保持锁定，会话内首次用到时再提示）。

## 两个库（scope）

| scope | 位置 | 作用域 |
| --- | --- | --- |
| `project` | `<项目>/.shadow/vault.enc` | 只对当前项目生效（默认） |
| `user` | `~/.shadow/vault.enc` | 本机所有项目共享（`--global`） |

两个库口令相互独立；文件权限 0600，写入走「临时文件 + 原子替换」，不会出现半写的库。

## 命令参考（`shadow vault <子命令>`）

| 子命令 | 行为 |
| --- | --- |
| `set <名称>` | 写入或覆盖一个条目；值经不回显提示输入；`--global` 写用户库 |
| `get <名称>` | 只显示元数据（名称/scope/长度），**永不打印值** |
| `list` | 两库合并清单（`scope 名称 长度` 三列）；`--global` 仅用户库 |
| `remove <名称>` | 删除条目并重加密落盘 |
| `passwd` | 轮换库口令（新盐重新派生、整库重加密；旧口令立即失效） |
| `run --env <条目>... -- <命令>` | 把条目值注入子进程环境变量后执行命令 |

`set` 的条目名规则：非空、不超过 128 字节、首尾无空白、不含控制字符。

### run：把秘密交给子进程

```console
# 条目名即环境变量名
$ shadow vault run --env deepseek-key -- python train.py

# 自定义变量名：VAR=vault://scope/条目（可跨库取）
$ shadow vault run --env TOKEN=vault://user/ci-token -- ./deploy.sh
```

shadow 自身零输出；值只存在于子进程的环境里。

子进程继承你的环境（用户命令需要工具链），但**不含库口令**：`SHADOW_VAULT_PASSPHRASE`
在派生之前被剥掉，`--env SHADOW_VAULT_PASSPHRASE=...` 这种把口令写回去的规格会被
直接拒绝（剥离后再注入等于开后门）。同一条剥离也覆盖 `bash` 工具与沙箱执行器——
模型驱动的命令看不到口令。你自己的 shell 里仍然有它，所以用行内前缀而不要 export。

### 自动化与非交互环境（CI / 脚本）

非交互运行（stdin 不是终端）时不弹提示：

- 口令读环境变量 `SHADOW_VAULT_PASSPHRASE`；没设则报分类错误
  （`no passphrase available (set SHADOW_VAULT_PASSPHRASE or rerun in a terminal)`），
  绝不静默降级；
- `set` 的值从管道 stdin 读一行；
- `passwd` 轮换时：环境变量只供**旧口令**（解锁用），新口令与确认各从管道 stdin
  读一行（两个秘密不能共用一个环境变量，否则就是「原地轮换」假成功）：

```console
$ printf 'sk-xxxx' | SHADOW_VAULT_PASSPHRASE='库口令' shadow vault set deepseek-key
$ SHADOW_VAULT_PASSPHRASE='库口令' shadow vault get deepseek-key
$ printf '新口令\n新口令\n' | SHADOW_VAULT_PASSPHRASE='库口令' shadow vault passwd
```

`SHADOW_VAULT_PASSPHRASE` 只为当前命令可见（上例的行内前缀形式），不要写入
shell 配置或 CI 日志。

## 引用语法

配置值**整体**等于以下形态时才构成引用（只认显式前缀，裸名报错）：

```
vault://user/<条目名>
vault://project/<条目名>
```

- `vault://x`（缺 scope）、`vault://user/`（空名称）、`xxvault://user/k`（近似前缀）
  都不是引用；以 `vault://` 开头但解析不过的值按「坏引用」分类报错，不会当成普通
  字符串静默使用。
- 引用出现在安全敏感键（如 `provider.*.api_key`）的项目层是**允许**的——引用不含
  秘密本身；内联明文依旧被剥除并记警告。

## 哪些配置能引用 vault

| 消费点 | 配置位置 | 说明 |
| --- | --- | --- |
| provider api_key | `[provider.<n>]` `api_key` | 引用与其他凭据通道（keyring/env）并存 |
| serve token | `SHADOW_SERVE_TOKEN` 环境变量 | 值为引用时装配解析，解析失败时启动被拒 |
| mcp env / headers | `[mcp.servers.<n>]` `env` / `headers` | 派发前逐值解析，失败的服务器跳过并报行 |
| hooks env / HttpHook headers | `[hooks.<事件>]` `env` / `headers` | 派发前解析；失败按 `failure_policy` 上浮 |
| ssh 口令 | `[ssh]` `password` | **只接受**引用，明文口令在装载期直接拒绝 |
| lua 插件 | `shadow.vault.get("vault://...")` | 返回不透明对象，仅 http header 可出值 |

lua 面详读 `crates/shadow-lua/README.md`：`vault.get` 的返回值不可拼接、不可比较、
不可作为脚本返回值（泄漏路径只会显示引用名），唯一出值点是 `shadow.http` 的
header 值。

## TUI 里的 vault（只读）

- `/vault` 打开面板：锁定态显示解锁入口；解锁后按 `scope 名称 长度` 列出条目，
  值永不显示。
- 面板内 `Enter` 进入解锁输入（逐键回显为 `*`，口令不进输入行历史/回滚缓冲/会话
  记录；大小写与符号键均可输入），输入中 `Esc` 取消输入、再按 `Esc` 或 `Ctrl-C`
  关闭面板；空输入直接回车等于跳过；`l` 立即锁定（清掉进程内的派生钥）。
- 两库口令不同时一次输入可能只解开一个库——面板会提示另一库仍在锁定态。
- 新增和修改回 CLI 做（TUI 不写字）。

## 解锁生命周期

- 启动装配时检测到任一库存在 → 提示输一次口令；空输入跳过则保持锁定，会话内
  首次用到时再提示；机器上没有任何库 → 零提示零开销。
- 非 tty 场景（run/serve/CI）无提示，走 `SHADOW_VAULT_PASSPHRASE`。
- 解锁态只在进程内有效；`/vault lock` 或退出即清。每次 persist 都换随机 nonce，
  口令轮换换盐重派生。
- 库绑定随**启动时**工作目录定位：会话内 `/cd` 到其他项目不会重挂库（`/reload`
  复用同一解锁实例），跨项目切换后 `vault://project/...` 仍解析启动项目的库，
  需要新项目的库时重启会话。
- 已在启动装配期物化的消费者（如 provider key）持有当时的解析值：会话中途用
  `vault set` 改值后，`/vault` 重新解锁只刷新库本身，已装配的消费者要**重启会话**
  才拿到新值（与明文 api_key 改配置不热载同一语义）。

## 库文件与格式

文件 = 53 字节头（magic `SHDWVAULT`、格式版本、KDF 参数盐/m/t/p、12 字节随机
nonce）+ 一段 AES-256-GCM 密文。密文里是整张条目表（JSON）——所以文件里看不到
条目名。scope 参与认证计算：把 project 库复制成 user 库（或反向）会在解锁时以
「口令错或文件被篡改」拒绝，而不是解出一堆乱码。

「口令错」和「文件被篡改」故意报同一类错误：GCM 认证标签在原理上区分不了两者，
合并文案也避免给攻击者任何 Oracle。

读取按 16 MiB 帧上限封顶：文件超过上限按 `oversized` 分类拒绝，与截断帧同类处理
（不按文件实际长度分配内存）。写出的帧同样受这个上界约束——库能装多少条目由它
决定，正常情况下远远用不到。

写入是「随机名临时文件（`create_new`，0600）→ fsync → rename → 目录 fsync」，
目录级 flock 只在替换段持有；临时名带 64 位随机后缀，不可预判，且永不覆盖已存在
的路径。

## 内存里的密钥

- KEK 与解密出的整表放在**专用匿名映射**里（不是普通堆块）：地址稳定所以能整块
  `mlock`，也不会被分配器复用给后来的无关数据。
- Linux 下该映射标 `MADV_DONTDUMP`（不进 core dump）；unix 下尽力 `mlock`
  （不进 swap）。两处失败都不影响功能，只降级为「没有这层减轻」。
- `lock`/`Drop` 先清零整块，再 `munlock` + `munmap`——解除锁定的页不会留着密钥。
- 写盘路径的整表明文、口令轮换派生、覆盖/删除的旧值同样清零；`argon2` 的
  `zeroize` 特性已开启，19 MiB 派生工作区在释放时一并清零。

## 安全实践建议

- 项目库的 git 守卫是自动的：`shadow vault set` 会确保项目 `.gitignore` 含
  `.shadow/vault.enc`（已有等价覆盖则不动，既有行原样保留）；启动时若发现项目库
  在 git 工作树里且没被任何 ignore 规则盖住，会打一条警告——看到就补上，别让库文件
  进 commit；
- `passwd` 轮换不需改任何引用——引用指向条目名，与口令无关；
- 一个库一个口令即可，条目不需要（也没有）单独加密；
- 怀疑口令泄露时：`passwd` 换口令并考虑轮换库内真实凭据（换口令挡住文件离机
  场景，轮换凭据挡住已泄出的值）。
