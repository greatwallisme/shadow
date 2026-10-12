spec: capability
name: "shadow-vault"
tags: [capability]
satisfies: [REQ-SHADOW-040-VAULT]
---

## 意图

vault 加密凭据库的长寿命行为真相库：口令派生（Argon2id + AES-256-GCM）加密、整文件单一
密文域、scope AAD 绑定、原子写与锁定生命周期（REQ-SHADOW-040 批 0 新建，2026-10-11）。

## 完成条件

<!-- 来源: REQ-SHADOW-040-VAULT -->
### Rule: vault-crypto-envelope — 加密封装

场景: 往返 set 与 get
  测试:
    过滤: test_vault_roundtrip_set_get
    层级: 单元
    包: shadow-vault
  假设 新建库并解锁
  当 set 一个条目后 get 同名
  Then 值逐字节相等（输出：解析值与写入值一致）

场景: 密文域覆盖条目名与值
  测试:
    过滤: test_vault_ciphertext_hides_names_and_values
    层级: 单元
    包: shadow-vault
  假设 库含一条已知名与值的条目
  当 逐字节扫描 vault 文件原始内容
  Then 名与值的字节序列均不出现（输出：文件不含任何明文材料）

场景: 错误口令拒绝且不区分条目
  测试:
    过滤: test_vault_wrong_passphrase_rejected
    层级: 单元
    包: shadow-vault
  假设 以口令 A 写入条目
  当 以口令 B 解锁
  Then 返回认证失败类错误且不产出任何条目数据（输出：错误类为口令错）

场景: 损坏文件分类拒绝
  测试:
    过滤: test_vault_corrupt_file_classified_reject
    层级: 单元
    包: shadow-vault
  假设 分别构造坏 magic、截断、密文域被篡改三种文件
  当 打开并解锁
  Then 三者均以分类错误拒绝且文案不指向任何条目（输出：错误类可区分、条目名零出现）

<!-- 来源: REQ-SHADOW-040-VAULT -->
### Rule: vault-scope-binding — scope 绑定与落盘纪律

场景: 跨 scope AAD 拒绝
  测试:
    过滤: test_vault_aad_scope_binding_rejected
    层级: 单元
    包: shadow-vault
  假设 以 user scope 写入库文件
  当 以 project scope 的 AAD 参数解密同文件
  Then 解密失败（输出：认证标签校验失败）

场景: 原子写与权限位
  测试:
    过滤: test_vault_atomic_write_and_permissions
    层级: 单元
    包: shadow-vault
  假设 unix 环境下对已有库执行 set 重加密
  当 检查落盘过程与结果文件模式
  Then 无半写文件残留且最终模式为 0600（输出：目录仅含正式文件且权限位正确）

<!-- 来源: REQ-SHADOW-040-VAULT -->
### Rule: vault-lifecycle — 锁定与轮换

场景: 锁定态拒绝读写列举
  测试:
    过滤: test_vault_locked_operations_rejected
    层级: 单元
    包: shadow-vault
  假设 已解锁写入条目后执行 lock
  当 get/set/list
  Then 全部返回锁定类错误且零数据出库（输出：错误类为锁定）

场景: 口令轮换旧口令失效
  测试:
    过滤: test_vault_passwd_rotation_invalidates_old
    层级: 单元
    包: shadow-vault
  假设 口令 A 下写入条目并执行 passwd 换为 B
  当 分别以 A 与 B 解锁读取
  Then A 被拒绝、B 读得原值（输出：轮换后仅新口令可用）
