spec: capability
name: "shadow-vault"
tags: [capability]
satisfies: [REQ-SHADOW-040-VAULT]
---

## 意图

口令保护的加密凭据库（REQ-SHADOW-040）。Argon2id 口令派生（OWASP 基线 m=19456 KiB /
t=2 / p=1，参数随帧头存储）+ AES-256-GCM 整文件单一密文域：条目名与值都进密文，
明文永不落盘。KEK 仅存进程内存（`Zeroizing`，`lock`/`Drop` 双路 zeroize）。scope
标签入 AEAD associated data——跨 scope 换文件即认证失败而非解密。零内部依赖
（纯 RustCrypto + libc），基础层 crate。

四条硬不变量：

1. **密文域覆盖条目名与值**——vault 文件任何字节位置都搜不到一条目名或值的明文
   序列；诊断错误文案同样不携带条目名/值（逐字钉死）
2. **每次 persist 换 nonce**——键跨 set/remove 复用，nonce 复用是 GCM 唯一不可
   饶恕项；`create` 返回的句柄由 persist 回填 `self.ciphertext`，同句柄
   lock→unlock 再解密的是本进程缓冲而非重新读盘
3. **过期/损坏分类拒绝**——坏 magic、未知版本、截断帧、超大 KDF 参数、被篡改
   密文域分别归入固定静态标签的错误类，绝不以多 GiB 分配中止进程
4. **原子写零残留**——0600 临时文件 + rename + fsync + 目录 flock，目录级锁
   （不锁文件：rename 换 inode 会废掉旧 fd 上的文件锁）；unix 下最终文件 0600

消费面（config/hooks/lua/mcp/ssh/cli）一律经 `resolve_secret_text` 单点分类注入
实现，禁止绕过本 crate 直读 vault 文件。并发写 = last-writer-wins（整文件重写的
设计取舍）；flock 只防撕裂/交错写。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-vault/**：src/lib.rs、src/crypto.rs、src/format.rs、src/error.rs、

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁让 vault 文件任何位置出现条目名或值的明文序列——名与值同进密文域，诊断 错误文案同样不携带（逐字钉死测试守卫）
- 禁复用 nonce 跨 persist——每次 set/remove/passwd 重写必须换 nonce（键跨操作 复用，nonce 复用是 GCM 唯一不可饶恕项）
- 禁让同句柄 lock→unlock 周期重新读盘——persist 必须回填 `self.ciphertext`， 再解锁解密的是本进程缓冲（该 bug 曾由测试抓出，勿回退）
- 禁把 `Decrypt` 错误拆分为「口令错」与「文件被篡改」两类——GCM 认证标签原理上 不可分，两类故意统一
- 禁让 flock 锁在 vault 文件上而非父目录上——persist 经 rename 换 inode，文件锁 会搁浅在死 inode 上（rollout 面教训移植）
- 禁在错误文案里携带已解析的密钥材料或条目值——`resolve_secret_text` 的错误 只携带引用指针（`vault://<scope>/<name>`），永不携带解析后的值
- 禁让引用解析退回行内字面量——引用意图（trim 后以 scheme 开头）解析失败是 分类畸形错误，不是静默降级
- 禁在本 crate 直写命令分派、TUI 渲染或消费面接线——消费面测试属 shadow-cli / shadow-config / shadow-mcp 等 crate 合约
- 禁升 aes-gcm 0.11（换 aead 0.6 `AeadInOut` API）——workspace 钉 0.10

## 完成条件

### Rule: crypto-envelope — 加密封装与密文域

场景: 往返 set 与 get 等 5 项见证
  测试:
    过滤: test_vault_roundtrip_set_get
    过滤: test_vault_ciphertext_hides_names_and_values
    过滤: test_vault_wrong_passphrase_rejected
    过滤: test_vault_corrupt_file_classified_reject
    过滤: test_vault_oversized_kdf_params_classified_not_aborted
    层级: 单元
  假设 往返 set 与 get：新建 user 库并以 pass-alpha 解锁，写入条目 db-password=s3cret-value；密文域覆盖条目名与值：库含一条已知其名的条目；错误口令拒绝且不残留解锁态：库以 pass-alpha 创建并写入；损坏文件三形态分类拒绝且文案零条目名：分别构造坏 magic（首字节翻转）、截断帧（仅 30 字节）、密文域末字节被篡改 三种文件；超大 KDF 参数分类拒绝非分配中止：篡改帧头 kdf_m 字段为 u32 上限（头仍合法可解出）
  当 往返 set 与 get：重新 open（此时锁定）、unlock、get 同名；密文域覆盖条目名与值：逐字节扫描 vault 文件原始帧内容；错误口令拒绝且不残留解锁态：以 pass-beta 解锁；损坏文件三形态分类拒绝且文案零条目名：open 并 unlock 各形态；超大 KDF 参数分类拒绝非分配中止：open 并 unlock
  那么 以下各条同时成立：
    - 往返 set 与 get：重开句柄初始为锁定态，解锁后取回值逐字节等于写入值
    - 密文域覆盖条目名与值：条目名的字节序列与值的字节序列均不出现——名与值同进单一密文域， 明文永不落盘
    - 错误口令拒绝且不残留解锁态：返回 Decrypt 类错误、句柄保持锁定态（is_unlocked 为否）、list 返回 Locked—— GCM 认证失败不产出任何条目数据
    - 损坏文件三形态分类拒绝且文案零条目名：坏 magic 报 Corrupt(magic)、截断报 Corrupt(truncated)、篡改报 Decrypt—— 三者分类可区分；任一错误文案逐字不含条目名（损坏文件的诊断面不泄密）
    - 超大 KDF 参数分类拒绝非分配中止：open 成功（头部字段照常解码）、unlock 报 Corrupt 类而非 panic—— 头内参数有独立合理性上界，损坏帧不能命令多 GiB 分配

### Rule: scope-binding — AAD 绑定与原子落盘

场景: 跨 scope AAD 拒绝 等 2 项见证
  测试:
    过滤: test_vault_aad_scope_binding_rejected
    过滤: test_vault_atomic_write_and_permissions
    层级: 单元
  假设 跨 scope AAD 拒绝：以 user scope 写入库文件；原子写零临时文件残留与 0600 权限：unix 环境对已有 project 库执行 set 触发整帧重写
  当 跨 scope AAD 拒绝：以 project scope 打开同文件并以正确口令解锁；原子写零临时文件残留与 0600 权限：列目录并查最终文件权限
  那么 以下各条同时成立：
    - 跨 scope AAD 拒绝：返回 Decrypt——scope 标签绑进 AEAD 关联数据，跨 scope 搬文件是认证失败 而非成功解密
    - 原子写零临时文件残留与 0600 权限：目录内恰只剩 vault.enc 一个文件（临时文件随 rename 消失、失败路径亦清理）、 最终文件权限为 0600——临时文件在创建即带 0600（不存在 create 与 chmod 之间的 权限窗口）

### Rule: locking-lifecycle — 锁定生命周期与口令轮换

场景: 锁定态全操作拒绝 等 2 项见证
  测试:
    过滤: test_vault_locked_operations_rejected
    过滤: test_vault_passwd_rotation_invalidates_old
    层级: 单元
  假设 锁定态全操作拒绝：已解锁写入条目后执行 lock；口令轮换旧口令失效：口令 A 下写入条目并执行 passwd 换为 B（新盐、新派生、整库重加密）
  当 锁定态全操作拒绝：依次调 get/set/remove/list/passwd；口令轮换旧口令失效：分别以 A 与 B 重新 open+unlock 读取
  那么 以下各条同时成立：
    - 锁定态全操作拒绝：全部返回 Locked 类错误；重新以正确口令 unlock 后 get 恢复正常—— lock 是真锁定面而非句柄失效
    - 口令轮换旧口令失效：B 解锁成功且条目值逐字节保持；A 报 Decrypt——轮换后仅新口令可用

### Rule: reference-and-resolution — 引用解析单源

场景: 引用整串严格解析 等 3 项见证
  测试:
    过滤: test_vault_reference_parse_exact_shapes
    过滤: test_vault_scheme_prefixed_entry_name_refused
    过滤: test_resolve_secret_text_single_classification_point
    层级: 单元
  假设 引用整串严格解析：合法引用 vault://user/db-password、vault://project/k，及五种近似形态 （bare vault://x、空名 vault://user/、前缀污染 xxvault://user/k、未知 scope vault://other/k、含空白 vault://user/ k）；scheme 前缀条目名拒绝：尝试 set 一个以 vault:// 起头的条目名；配置值单点分类解析：配置值四种形态：非引用字面量、畸形引用意图（vault://bad）、合法引用但无 resolver 注入、resolver 注入但条目缺失
  当 引用整串严格解析：VaultReference::parse 逐一解析；scheme 前缀条目名拒绝：调用 set；配置值单点分类解析：resolve_secret_text 逐一处理
  那么 以下各条同时成立：
    - 引用整串严格解析：合法形态解析出正确 scope 与名、Display 往返拼回原文；五种近似形态全部 解析失败——整串严格，近似不构成引用
    - scheme 前缀条目名拒绝：返回 InvalidName——scheme 形状被引用解析器独占，直名条目会 unreachable， 名规则在引用解析与 set 两处同源拒绝
    - 配置值单点分类解析：非引用逐字节直通；畸形引用报分类错误且文案含原文；合法引用无 resolver 报 无 vault source 类错误且文案含引用指针（不含解析值）；resolver 拒绝透传其文案； 成功路径返回解析值——消费面（config/hooks/lua/mcp/ssh/cli）一律经此单点分类， 错误文案只携带引用指针永不携带密钥材料
