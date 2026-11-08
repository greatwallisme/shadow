---
kind: requirement
id: REQ-SHADOW-040-VAULT
title: "vault 加密核心与存储面（shadow-vault crate）"
liveness: auto
status: accepted
tags: [functional, security]
---

## Problem

REQ-SHADOW-040 按 capability 归属拆分的加密核心面：新 crate `shadow-vault` 承载 KDF、
AEAD、文件格式与库生命周期。整文件单一密文域（条目名也入密文），AAD 绑定 scope 防跨库
换文件；口令是唯一根秘密，文件与源码不携带任何可独立解密的材料；原子写与 0600 权限防止
半文件与越权读取。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-040-VAULT] vault 文件 MUST 以 Argon2id（口令派生）+ AES-256-GCM 加密且
AAD 绑定 scope，密文域 MUST 覆盖条目名与值；仅持文件与源码（无口令）MUST NOT 可恢复
任何条目。解锁 MUST 在认证标签校验通过后派生 KEK 且仅存进程内存，lock/退出 MUST 清除；
锁定态下读写列举 MUST 全部拒绝。口令轮换 MUST 以新盐重派生并整文件重加密，旧口令轮换后
MUST 失效。写入 MUST 原子替换且文件权限 MUST 为 0600（unix）。损坏文件（坏 magic/截断/
篡改）MUST 以分类错误拒绝，错误文案 MUST NOT 区分具体条目。

内存与输入面加固（2026-11-08）：帧读取 MUST 按帧体积上界（16 MiB）封顶，超限归分类
`Corrupt` 而非整读分配；原子写的临时文件 MUST 以不可预测名 + `create_new` 创建（不跟随
符号链接、不覆盖既有路径）。明文折返路径（persist 整表明文、unlock 解密明文、覆盖/删除
的旧值）与 argon2 派生工作区 MUST 在离开作用域时清零。KEK 与整表明文 MUST 尽力
（best-effort）`mlock` 并标记 `MADV_DONTDUMP`；加固失败 MUST NOT 使库不可用。

## Scenarios

Scenario: 往返 set 与 get
  测试:
    过滤: test_vault_roundtrip_set_get
    层级: 单元
  假设 新建库并解锁
  当 set 一个条目后 get 同名
  Then 值逐字节相等（输出：解析值与写入值一致）

Scenario: 密文域覆盖条目名与值
  测试:
    过滤: test_vault_ciphertext_hides_names_and_values
    层级: 单元
  假设 库含一条已知名与值的条目
  当 逐字节扫描 vault 文件原始内容
  Then 名与值的字节序列均不出现（输出：文件不含任何明文材料）

Scenario: 错误口令拒绝且不区分条目
  测试:
    过滤: test_vault_wrong_passphrase_rejected
    层级: 单元
  假设 以口令 A 写入条目
  当 以口令 B 解锁
  Then 返回认证失败类错误且不产出任何条目数据（输出：错误类为口令错）

Scenario: 跨 scope AAD 拒绝
  测试:
    过滤: test_vault_aad_scope_binding_rejected
    层级: 单元
  假设 以 user scope 写入库文件
  当 以 project scope 的 AAD 参数解密同文件
  Then 解密失败（输出：认证标签校验失败）

Scenario: 锁定态拒绝读写列举
  测试:
    过滤: test_vault_locked_operations_rejected
    层级: 单元
  假设 已解锁写入条目后执行 lock
  当 get/set/list
  Then 全部返回锁定类错误且零数据出库（输出：错误类为锁定）

Scenario: 口令轮换旧口令失效
  测试:
    过滤: test_vault_passwd_rotation_invalidates_old
    层级: 单元
  假设 口令 A 下写入条目并执行 passwd 换为 B
  当 分别以 A 与 B 解锁读取
  Then A 被拒绝、B 读得原值（输出：轮换后仅新口令可用）

Scenario: 原子写与权限位
  测试:
    过滤: test_vault_atomic_write_and_permissions
    层级: 单元
  假设 unix 环境下对已有库执行 set 重加密
  当 检查落盘过程与结果文件模式
  Then 无半写文件残留且最终模式为 0600（输出：目录仅含正式文件且权限位正确）

Scenario: 损坏文件分类拒绝
  测试:
    过滤: test_vault_corrupt_file_classified_reject
    层级: 单元
  假设 分别构造坏 magic、截断、密文域被篡改三种文件
  当 打开并解锁
  Then 三者均以分类错误拒绝且文案不指向任何条目（输出：错误类可区分、条目名零出现）

Scenario: 帧体积上界
  测试:
    过滤: test_vault_oversized_frame_classified_not_read_whole
    过滤: test_vault_oversized_frame_read_stays_bounded
    过滤: test_vault_frame_bound_covers_the_gcm_tag
  层级: 单元
  假设 目录里被塞进一个长度等于帧上限 + 1 的稀疏文件，以及一个 512 MiB 的稀疏文件
  当 open 这两个文件并读取进程 VmPeak
  Then 返回 oversized 分类错误且分配有界（输出：VmPeak 增量远小于文件长度）

Scenario: 临时文件不可预测且不跟随符号链接
  测试:
    过滤: test_vault_tmp_path_is_random_and_refuses_preexisting_symlink
    层级: 单元
  假设 目录里预置与指定临时名同名的符号链接，指向受害者文件
  当 用该固定后缀走临时文件创建路径，并两次独立生成后缀
  Then EEXIST 拒绝且受害者文件不变、临时名不可预测（输出：不跟随、不覆盖、不可预判）

Scenario: 写失败时临时文件被清理
  测试:
    过滤: test_vault_failed_write_removes_its_temp_file
  层级: 集成
  假设 一个已写入条目的库；进程装上 `RLIMIT_FSIZE` 并把 `SIGXFSZ` 设为忽略（内核返回 EFBIG 而非杀进程）
  当 解锁后写入一个使整帧越过上限的条目值，随后列目录并读回原帧
  Then 写入以 io 错误失败，目录内容与失败前逐项相同（临时帧由失败臂删除），旧帧逐字节不变

Scenario: 明文折返路径不留裸缓冲
  测试:
    过滤: test_vault_persist_plaintext_is_wrapped_for_zeroize
    过滤: test_workspace_enables_argon2_zeroize_feature
    层级: 单元
  假设 persist 的整表明文与 argon2 的依赖声明
  当 扫描 persist 函数体与根 Cargo.toml
  Then 明文由清零包装承载、argon2 zeroize 特性开启（输出：源码形状守卫通过）

Scenario: 密钥内存不进 swap 与 core dump
  测试:
    过滤: test_vault_unlock_pins_kek_against_swap
    过滤: test_pinned_region_is_marked_non_dumpable
    层级: 集成
  假设 解锁前后读出 VmLck；一个 Pinned 缓冲区所在的映射
  当 解锁驻留 KEK 后再 drop；读 smaps 的 VmFlags
  Then 锁定量先增后回落、目标映射含 dd 标志（输出：mlock 与 DONTDUMP 生效）

## Dependencies

- REQ-SHADOW-040

## Source Trace

- 父需求 REQ-SHADOW-040 分层拆分（2026-10-11，002/039 先例）
- 设计定稿 .planning/2026-10-11-shadow-vault-module/design.md §2/§3（KDF 参数、文件格式、
  AAD、原子写）
- specs/generated/shadow-vault.spec.md（新 capability）

## Open Questions

None.
