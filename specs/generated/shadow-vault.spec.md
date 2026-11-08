spec: capability
name: "shadow-vault"
tags: [capability]
satisfies: [REQ-SHADOW-040-VAULT]
---

## 意图

口令保护的加密凭据库（REQ-SHADOW-040）。Argon2id 口令派生（OWASP 基线 m=19456 KiB /
t=2 / p=1，参数随帧头存储）+ AES-256-GCM 整文件单一密文域：条目名与值都进密文，
明文永不落盘。KEK 仅存进程内存（清零包装，`lock`/`Drop` 双路 zeroize，且 mlock +
`MADV_DONTDUMP`）。scope 标签入 AEAD associated data——跨 scope 换文件即认证失败
而非解密。零内部依赖（纯 RustCrypto + libc），基础层 crate。

六条硬不变量：

1. **密文域覆盖条目名与值**——vault 文件任何字节位置都搜不到一条目名或值的明文
   序列；诊断错误文案同样不携带条目名/值（逐字钉死）
2. **每次 persist 换 nonce**——键跨 set/remove 复用，nonce 复用是 GCM 唯一不可
   饶恕项；`create` 返回的句柄由 persist 回填 `self.ciphertext`，同句柄
   lock→unlock 再解密的是本进程缓冲而非重新读盘
3. **过期/损坏分类拒绝**——坏 magic、未知版本、截断帧、超上限帧、超大 KDF 参数、
   被篡改密文域分别归入固定静态标签的错误类，绝不以多 GiB 分配中止进程
4. **原子写零残留**——0600 随机名临时文件（`create_new`，不跟随符号链接）+ rename
   + fsync + 目录 flock，目录级锁（不锁文件：rename 换 inode 会废掉旧 fd 上的
   文件锁）；unix 下最终文件 0600
5. **明文折返路径不留裸缓冲**——persist 的整表明文、unlock 的解密明文、覆盖/删除
   的旧值、argon2 的派生工作区都在离开时清零（依赖 `zeroize` 特性 + 清零包装）
6. **派生钥与明文表不进 swap、不进 core dump**——`mlock` + `MADV_DONTDUMP`，
   best-effort：内核拒绝（容器 `RLIMIT_MEMLOCK=0`）时加密照常工作，绝不因加固
   失败改变可用性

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
- 禁在 `open` 里整读未受限体积的帧——读取必须按帧上限 + 1 字节受限，超限归 Corrupt("oversized")
- 禁用可预测名或非 O_EXCL 方式创建临时文件——符号链接会在 truncate 时把受害者文件截断
- 禁让明文或派生工作区以裸缓冲离开作用域——persist/unlock 的明文与 argon2 工作区必须清零
- 禁把内存加固做成硬前置——mlock 失败（容器 RLIMIT_MEMLOCK=0）时库必须照常可读写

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

场景: 帧体积上界
  测试:
    过滤: test_vault_oversized_frame_classified_not_read_whole
    过滤: test_vault_oversized_frame_read_stays_bounded
    过滤: test_vault_frame_bound_covers_the_gcm_tag
    层级: 单元
  假设 目录里被塞进一个长度等于帧上限 + 1 的稀疏文件（非 vault 帧）；以及一个 512 MiB 的稀疏文件
  当 open 这两个文件并读取进程 VmPeak
  那么 均返回 Corrupt("oversized") 分类错误：读取按上限 + 1 字节封顶（不整读、不按文件长度分配），
    VmPeak 增量远小于文件长度（整读会让它涨满文件大小），且错误文案不带任何文件内容

### Rule: scope-binding — AAD 绑定与原子落盘

场景: 跨 scope AAD 拒绝 等 3 项见证
  测试:
    过滤: test_vault_aad_scope_binding_rejected
    过滤: test_vault_atomic_write_and_permissions
    过滤: test_vault_failed_write_removes_its_temp_file
    层级: 单元
  假设 跨 scope AAD 拒绝：以 user scope 写入库文件；原子写零临时文件残留与 0600 权限：unix 环境对已有 project 库执行 set 触发整帧重写；
    失败路径清理：同一目录用 `RLIMIT_FSIZE` 让一次 set 的写入越过上限（忽略 `SIGXFSZ`，内核返回 EFBIG 而非杀掉进程）
  当 跨 scope AAD 拒绝：以 project scope 打开同文件并以正确口令解锁；原子写零临时文件残留与 0600 权限：列目录并查最终文件权限；
    失败路径清理：解锁后写入超限的条目值，再列目录并读回原帧
  那么 以下各条同时成立：
    - 跨 scope AAD 拒绝：返回 Decrypt——scope 标签绑进 AEAD 关联数据，跨 scope 搬文件是认证失败 而非成功解密
    - 原子写零临时文件残留与 0600 权限：目录内恰只剩 vault.enc 一个文件（临时文件随 rename 消失、失败路径亦清理）、 最终文件权限为 0600——临时文件在创建即带 0600（不存在 create 与 chmod 之间的 权限窗口）
    - 失败路径清理：写入失败后目录内容与失败前逐项相同（临时帧由失败臂自己删除，不靠 rename 收尾）、旧帧逐字节不变—— 临时文件在 write_all/sync_all 之前就已创建，把 `?` 直接抛出会让半截帧永久留在库里

场景: 临时文件不可预测且不跟随符号链接
  测试:
    过滤: test_vault_tmp_path_is_random_and_refuses_preexisting_symlink
    层级: 单元
  假设 库目录里预置一个与**指定**临时名同名的符号链接，指向一个受害者文件；并两次独立生成后缀
  当 用该固定后缀走临时文件创建路径，以及两次独立生成临时名
  那么 创建以 EEXIST 拒绝且受害者文件逐字节不变（O_EXCL 不跟随链接、不覆盖既有路径）；
    两次后缀互不相等——临时名不可预先占位，攻击者无法预判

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

### Rule: secret-memory-hygiene — 密钥与明文的内存生命周期

派生钥与整表明文是进程内仅有的两处「解开一切所需」的字节。它们必须（a）在离开作用域时
清零，（b）被内核锁在物理内存里、不进 swap、不进 core dump。加固是 best-effort：容器里
`RLIMIT_MEMLOCK` 常为 0，加密本身从不依赖它成功——加固失败只能降级为「没有这层减轻」，
不能让库不可用。

场景: 派生钥驻留期间进程锁定内存增加
  测试:
    过滤: test_vault_unlock_pins_kek_against_swap
    层级: 集成
  假设 一个已创建并写入条目的库；解锁前后各读一次 `/proc/self/status` 的 `VmLck`
    （独占进程的集成测试二进制，锁定量不被并行测试扰动）
  当 解锁（KEK 常驻）后再 drop 句柄
  那么 解锁后锁定量至少增加一页（KEK 被 mlock）；drop 后回落到解锁前的量
    （解锁时释放——只锁该锁的，不泄漏页锁）；`mlock` 被内核拒绝时退化为「库仍可往返」，
    不把加固失败变成功能失败

场景: 目标映射标记为不转储
  测试:
    过滤: test_pinned_region_is_marked_non_dumpable
    层级: 单元
  假设 一个 Pinned 缓冲区（本进程地址可寻）；Linux 的 `/proc/self/smaps`
  当 读取覆盖该地址的映射的 `VmFlags`
  那么 标志含 `dd`（`MADV_DONTDUMP` 生效）——派生钥不随 core dump 落盘；非 Linux 或
    smaps 不可读时该断言不适用（加固是平台相关的能力）

场景: 明文折返路径不留裸缓冲
  测试:
    过滤: test_vault_persist_plaintext_is_wrapped_for_zeroize
    过滤: test_workspace_enables_argon2_zeroize_feature
    层级: 单元
  假设 源码形状：`persist` 的整表明文与 `unlock` 的解密明文；workspace 的 argon2 依赖声明
  当 扫描 `lib.rs` 的 `persist` 函数体与根 `Cargo.toml`
  那么 `persist` 的明文由清零（并可锁定）包装承载——裸 `Vec` 会让守卫变红；argon2 的
    `zeroize` 特性被打开（否则 19 MiB 派生工作区在释放后留痕）
