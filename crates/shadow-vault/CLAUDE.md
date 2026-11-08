# shadow-vault — 口令保护的加密凭据库

Argon2id 口令派生（OWASP 基线 m=19456 KiB / t=2 / p=1，参数随帧头存储）+ AES-256-GCM
整文件单一密文域：条目名与值都进密文，明文永不落盘。KEK 仅存进程内存（专用匿名映射 +
`mlock` + `MADV_DONTDUMP` + `lock`/`Drop` 双路清零）。scope 标签入 AEAD associated data——
跨 scope 换文件即认证失败而非解密。零内部依赖（纯 RustCrypto + libc），基础层 crate。

## 模块

- `crypto.rs` — KEK 派生（Argon2id，参数读帧头，直接写进 `SecretRegion`）+ GCM 加解密 + scope AAD 构造
- `format.rs` — 帧格式单源：magic `SHDWVAULT`(9B) + format_version u32 + KDF 参数
  (salt 16B / m / t / p) + nonce 12B + 密文域；`HEADER_LEN`=53；`encode_frame`/`Header::decode`
- `mem.rs` — `SecretRegion`：专用匿名映射（`mmap`），`mlock` + Linux `MADV_DONTDUMP`（均 best-effort），
  Drop 先清零再 `munlock`/`munmap`；非 unix 退化为清零的 `Box<[u8]>`，**API 与清零保证跨平台一致**
- `error.rs` — `VaultError` 分类（Locked / NotFound / InvalidName / Decrypt / Corrupt / Kdf /
  Io / Codec）；`Decrypt` 故意统一「口令错」与「文件被篡改」两类（GCM 认证标签原理上不可分）
- `flock.rs` — 目录级 flock（锁目录不锁文件：rename 换 inode 会废掉旧 fd 上的文件锁，
  rollout 面教训移植）
- `lib.rs` — `VaultFile` 句柄（`open` 只解析帧头且读取按 `MAX_FRAME_LEN`=16 MiB 封顶，
  `unlock` 前保持锁定）+ `Scope`（`Ord` 序 User < Project 为双库列表稳定序）+
  `VaultReference`（`vault://<scope>/<name>` 整串严格解析单源，近似前缀不构成引用）+
  原子写（随机名 0600 temp，`create_new` 拒既有路径 + rename + fsync + 目录 flock）

## 关键不变量

- **每次 persist 换 nonce**：键跨 set/remove 复用，nonce 复用是 GCM 唯一不可饶恕项；
  `create` 返回的句柄由 persist 回填 `self.ciphertext`，同句柄 lock→unlock 再解锁的是
  本进程缓冲（该 bug 曾由测试抓出，勿回退）
- **aes-gcm 钉 0.10**（0.11 换 aead 0.6 `AeadInOut` API），workspace Cargo.toml 有钉版注释
- **argon2 必须带 `zeroize` 特性**（workspace 依赖声明里开了）：否则 19 MiB 派生工作区
  释放时不清零，等于绕过了「清零派生钥」这件事本身
- **`open` 的读取必须有界**：`take(MAX_FRAME_LEN + 1)`；`+1` 是「至多」与「超限」的判据。
  `fs::read` 会让一个被塞进目录的大文件命令同等大小的分配（`tests/frame_bound.rs` 用
  `VmPeak` 实测，整读会让它涨满文件大小）
- **临时文件必须随机名 + `create_new`**：可预测名 + `truncate(true)` 会跟随符号链接把
  受害者文件截断。测试要钉**指定后缀**的候选名——随机后缀的版本测不到 O_EXCL
- 条目名规则单源 `validate_name`：非空、≤128 字节、无首尾空白、无控制字符；
  `VaultReference::parse` 与 `VaultFile::set` 同规则——引用在此解析成功则解析期只可能是
  not-found
- 任何错误文案不得携带条目名/值（测试逐字钉）；`Debug` 手写四字段
  （path/scope/locked/ciphertext_len），`#[expect]` 项级带理由，永不渲染 KEK/条目
- **内存加固不得成为功能前置**：`mlock`/`madvise` 失败只让 `is_pinned()` 为 false，
  库照常可读写（容器 `RLIMIT_MEMLOCK=0` 是常态）

## 边界

- 本 crate 不做：机器绑定、云同步、KEK 跨会话缓存（v1 用户裁决均否决）；不持任何
  消费面知识（引用语义的接线在 shadow-config `VaultSource` trait 与各消费 crate）
- 消费面（config/hooks/lua/mcp/ssh/cli）一律注入实现，禁止绕过本 crate 直读 vault 文件
- 并发写 = last-writer-wins（整文件重写的设计取舍）；flock 只防撕裂/交错写
- 内存加固是 **best-effort**：`mlock`/`MADV_DONTDUMP` 被内核拒绝时只丢减轻层，绝不把
  库变成不可用——加密正确地从不依赖它
- `SHADOW_VAULT_PASSPHRASE` 的剥离不属于本 crate：它在 `shadow-protocol::child_env`
  的单源名单里，由 bash 工具/沙箱执行器/`vault run` 的 spawn 面路由（本 crate 只管
  「口令一旦在内存里怎么处理」）

## 验证

```bash
cargo test -p shadow-vault
cargo clippy -p shadow-vault --all-targets
# 改本 crate 任何行为前：先在 specs/generated/shadow-vault.spec.md 补场景，再改代码。
# 七步法见仓库根 AGENTS.md（合同先于代码；第 4 步失败只许修码，不许改场景）。
agent-spec lifecycle --code . specs/generated/shadow-vault.spec.md
```

零警告是硬标准。`tests/frame_bound.rs` 与 `tests/mem_pinning.rs` 各自独占一个测试
二进制：`VmPeak`/`VmLck` 是**进程级**量，放进 lib 的并行测试里会被别的测试扰动。
