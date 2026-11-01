# shadow-vault — 口令保护的加密凭据库

Argon2id 口令派生（OWASP 基线 m=19456 KiB / t=2 / p=1，参数随帧头存储）+ AES-256-GCM
整文件单一密文域：条目名与值都进密文，明文永不落盘。KEK 仅存进程内存（`Zeroizing`，
`lock`/`Drop` 双路 zeroize）。scope 标签入 AEAD associated data——跨 scope 换文件即认证
失败而非解密。零内部依赖（纯 RustCrypto + libc），基础层 crate。

## 模块

- `crypto.rs` — KEK 派生（Argon2id，参数读帧头）+ GCM 加解密 + scope AAD 构造
- `format.rs` — 帧格式单源：magic `SHDWVAULT`(9B) + format_version u32 + KDF 参数
  (salt 16B / m / t / p) + nonce 12B + 密文域；`HEADER_LEN`=53；`encode_frame`/`Header::decode`
- `error.rs` — `VaultError` 分类（Locked / NotFound / InvalidName / Decrypt / Corrupt / Kdf /
  Io / Codec）；`Decrypt` 故意统一「口令错」与「文件被篡改」两类（GCM 认证标签原理上不可分）
- `flock.rs` — 目录级 flock（锁目录不锁文件：rename 换 inode 会废掉旧 fd 上的文件锁，
  rollout 面教训移植）
- `lib.rs` — `VaultFile` 句柄（`open` 只解析帧头，`unlock` 前保持锁定）+ `Scope`
  （`Ord` 序 User < Project 为双库列表稳定序）+ `VaultReference`（`vault://<scope>/<name>`
  整串严格解析单源，近似前缀不构成引用）+ 原子写（0600 temp + rename + fsync + 目录 flock）

## 关键不变量

- **每次 persist 换 nonce**：键跨 set/remove 复用，nonce 复用是 GCM 唯一不可饶恕项；
  `create` 返回的句柄由 persist 回填 `self.ciphertext`，同句柄 lock→unlock 再解锁的是
  本进程缓冲（该 bug 曾由测试抓出，勿回退）
- **aes-gcm 钉 0.10**（0.11 换 aead 0.6 `AeadInOut` API），workspace Cargo.toml 有钉版注释
- 条目名规则单源 `validate_name`：非空、≤128 字节、无首尾空白、无控制字符；
  `VaultReference::parse` 与 `VaultFile::set` 同规则——引用在此解析成功则解析期只可能是
  not-found
- 任何错误文案不得携带条目名/值（测试逐字钉）；`Debug` 手写四字段
  （path/scope/locked/ciphertext_len），`#[expect]` item 级带理由，永不渲染 KEK/条目

## 边界

- 本 crate 不做：机器绑定、云同步、KEK 跨会话缓存（v1 用户裁决均否决）；不持任何
  消费面知识（引用语义的接线在 shadow-config `VaultSource` trait 与各消费 crate）
- 消费面（config/hooks/lua/mcp/ssh/cli）一律注入实现，禁止绕过本 crate 直读 vault 文件
- 并发写 = last-writer-wins（整文件重写的设计取舍）；flock 只防撕裂/交错写

## 验证

```bash
cargo test -p shadow-vault
cargo clippy -p shadow-vault --all-targets
# 改本 crate 任何行为前：先在 specs/generated/shadow-vault.spec.md 补场景，再改代码。
# 七步法见仓库根 AGENTS.md（合同先于代码；第 4 步失败只许修码，不许改场景）。
agent-spec lifecycle --code . specs/generated/shadow-vault.spec.md
```
