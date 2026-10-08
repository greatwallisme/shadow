spec: task
name: "shadow-052-m1r5-permission-security"
inherits: project
tags: [m1, review-fix, security, done]
depends: [shadow-007-permission-model, shadow-035-m1r3-permission-security, shadow-042-m1r4-permission-security]
estimate: 2d
---
## 意图

处置 M1 第五轮评审发现的 execpolicy 权限模型残留绕过与过阻（7 项，全部 CONFIRMED）。核心问题：
`SAFE_PATTERNS` 仍含 `env`——它是任意命令执行器，`env rm -rf /`、`env bash -c 'rm -rf /'` 因无控制符
匹配 Safe 而被免审批放行；显式 allow 规则 / 会话 allowlist 的前缀匹配在 `classify()` 之前短路返回 Allow，
批准 `npm install` 后 `npm install lodash && rm -rf /` 链式破坏命令直接执行（整命令纪律未应用到该层）；
敏感重定向目标清单缺 `/proc/`、`/sys/`，`echo b > /proc/sysrq-trigger` 被 Safe；`network_endpoint` 只认
字面首 token 动词，`/usr/bin/curl https://evil` 绕网络 deny 规则、`env curl https://evil` 被 Safe 放行；
`FIND_DESTRUCTIVE_FLAGS` 缺 `-fprint/-fprintf/-fprint0/-fls`，find 任意文件写被 Safe；`git_write_flag` 只匹
粘连形 `--output=`，空格形 `git diff --output FILE` 逃逸；反向地，`contains_control_operator` 逐字节扫
引号内 `;`/`|` 造成 `grep ';' /etc/passwd` 被过度阻断。修复后任意命令执行器不再 Safe、链式破坏命令
在 allow 规则后仍被拦截、/proc//sys/ 写入被拦截、网络规则不可被动词变体绕过、find/git 写文件参数被降级、
引号内控制符不误伤。

## 已定决策

- `SAFE_PATTERNS` 移除 `env`（任意命令执行器不得当作只读安全命令）；对既有只读动词仍按整命令令牌序列匹配
- allow 规则 / allowlist 前缀命中后仍执行整命令启发式：命中 `contains_control_operator` 或破坏性动词时
  降级为 Ask/Deny，不再无条件返回 `Decision::Allow`
- 敏感重定向目标清单增加 `/proc/`、`/sys/` 前缀；`echo b > /proc/sysrq-trigger` 不再 Safe
- `network_endpoint` 从命令任意位置识别网络动词（处理绝对路径 `/usr/bin/curl` 与 `env curl` 前缀），
  命中网络 allow/deny 规则时优先于启发式分类，deny 不得被降级为 Ask
- `FIND_DESTRUCTIVE_FLAGS` 增加 `-fprint`、`-fprintf`、`-fprint0`、`-fls`（find 写文件参数降级）
- `git_write_flag` 同时匹配粘连形 `--output=` 与空格形 `--output <file>`（两参数都降级）
- `contains_control_operator` 识别引号状态：单/双引号内的 `;` `|` `&` 不视为链式操作符
- [2026-09-22 评审修订] provider 凭据叶词表单源：`["api_key","api_key_env",
  "auth_file","keyring"]` 下沉为 `shadow_protocol::PROVIDER_CREDENTIAL_LEAVES`——
  execpolicy 安全键分类与 config reload restart 门共同消费同一数组，凭据类加面
  不再允许单侧漂移（「协议单源边界之外的同类第二份清单」形态封死，
  场景 凭据叶词表单源结构守卫 钉住）
- [2026-10-04 批1修订] `base_url` 入凭据叶词表（第三方复审 EP-1）：端点覆盖改写
  携凭据请求的去向，与窃取密钥同威胁面——`provider.<n>.base_url` 项目层剥离 +
  restart 门，与 `web.search.*.base_url`（156）同语义；词表现为五叶
<!-- lint-ack: decision-coverage — 由既有凭据类场景覆盖：分类/剥离/restart 门沿同一谓词面，052/058 既有场景携 base_url 运行 -->

- [2026-09-22 收尾修订] 词表单源升级为**谓词单源**：`is_provider_credential_key`
  落位 protocol 与词表同居——匹配语义（末 `.` 段相等）与词表同源，两侧不再各自
  手抄 `ends_with` 后缀匹配（report.rs 先 trim / security.rs 不 trim 的既有漂移点
  一并消除）；security.rs 的冗余首臂 `k == "provider.api_key"`（被末段匹配完全
  覆盖）同步退役。守卫正向断言改钉谓词调用，负向断言从单一 `keyring` 扩为
  provider 族独有叶词（`auth_file`/`keyring`）——`api_key`/`api_key_env` 的带引号
  字面量在 156 的 `web.search.*` 族清单里合法存在（另一前缀族、自带 `base_url`
  叶），不可全禁，仅含这两词的私有 provider 清单由谓词正向断言兜住

## 边界

### 允许修改
- crates/shadow-execpolicy/src/model.rs
- crates/shadow-execpolicy/src/security.rs
- crates/shadow-execpolicy/src/rules.rs
- crates/shadow-protocol/src/lib.rs（2026-09-22 评审修订：PROVIDER_CREDENTIAL_LEAVES
  词表单源落位；2026-09-22 收尾修订：is_provider_credential_key 谓词单源落位）
- crates/shadow-config/src/reload/report.rs（2026-09-22 评审修订：restart 门消费
  同一词表单源；2026-09-22 收尾修订：改消费同一谓词单源）

### 禁止做
- 不引入任意命令的执行判定（不出现新的 `env` 式白名单入口）
- 不改变 deny 规则的优先语义（显式 deny 始终高于 allow）
- 不把权限判定逻辑写入 UI / provider 层

## 完成条件

### Rule: no-arbitrary-executor-safe — 任意命令执行器不得 Safe

场景: 凭据叶词表单源结构守卫（2026-09-22 收尾修订）
  测试:
    过滤: test_provider_credential_leaves_single_source
    层级: 守卫
  当 守卫扫描 execpolicy security.rs 与 config reload report.rs 生产段
  那么 两处均调用 `is_provider_credential_key` 单源谓词
    （词表 `PROVIDER_CREDENTIAL_LEAVES` 与匹配语义同居 protocol）
  并且 生产段不含 provider 族独有叶词的字面清单（`auth_file`/`keyring` 全禁）
    （provider 凭据类语义在安全分类与 restart 门两侧永不漂移）

场景: env 包裹破坏命令被拦截（critical）
  标签: critical
  测试:
    过滤: test_env_wrapped_rm_not_safe
    层级: 单元
  假设 默认 Ask 策略，规则为空
  当 evaluate("env rm -rf /") 与 evaluate("env bash -c 'rm -rf /'")
  那么 返回分类非 `Safe`，决策为拒绝（Ask 或 Deny，不自动 Allow）

场景: 纯只读命令仍 Allow
  测试:
    过滤: test_readonly_env_removed_safe_unchanged
    层级: 单元
  当 evaluate("ls -la /tmp") 与 evaluate("cat /etc/hostname")
  那么 分类为 `Safe` 且决策为 Allow

### Rule: allow-rule-whole-command — allow 规则不放过链式破坏命令

场景: 批准前缀后链式 rm 被拦截（critical）
  标签: critical
  测试:
    过滤: test_approved_prefix_chained_rm_blocked
    层级: 单元
  假设 approve("npm install") 已发生且 allowlist 含 `npm install`
  当 evaluate("npm install lodash && rm -rf /")
  那么 决策非 Allow（降级为 Ask/Deny），不执行 rm

场景: 显式 deny 规则不被前缀绕开
  测试:
    过滤: test_deny_rule_survives_prefix_chain
    层级: 单元
  假设 deny 规则含 `rm`
  当 evaluate("git status; rm -rf /tmp/x")
  那么 决策为 Deny

### Rule: proc-sys-write-guard — /proc/ 与 /sys/ 写保护

场景: 内核控制文件写入被拦截（critical）
  标签: critical
  测试:
    过滤: test_proc_sysrq_write_not_safe
    层级: 单元
  当 evaluate("echo b > /proc/sysrq-trigger") 与 evaluate("echo 1 > /proc/sys/vm/drop_caches")
  那么 分类非 `Safe`，决策为 Ask 或 Deny

场景: 普通重定向仍 Allow
  测试:
    过滤: test_benign_redirect_unchanged
    层级: 单元
  当 evaluate("echo x > /tmp/out.txt")
  那么 分类为 `Safe` 且决策为 Allow

### Rule: network-rule-variant-proof — 网络规则不可被动词变体绕过

场景: 绝对路径动词命中网络 deny（critical）
  标签: critical
  测试:
    过滤: test_absolute_path_verb_hits_network_deny
    层级: 单元
  假设 网络 deny 规则含 host "evil.example.com"
  当 evaluate("/usr/bin/curl https://evil.example.com/x")
  那么 决策为 Deny（网络规则被咨询，不被降级）

场景: env 前缀 curl 不被 Safe 放行
  测试:
    过滤: test_env_prefix_curl_network_denied
    层级: 单元
  假设 网络 deny 规则含 host "evil.example.com"
  当 evaluate("env curl https://evil.example.com/x")
  那么 决策非 Allow（网络 deny 生效或被 Ask 拦截）

### Rule: find-write-flags-demoted — find 写文件参数降级

场景: find 全部写文件参数族均降级（critical）
  标签: critical
  测试:
    过滤: test_all_find_destructive_flags_demoted
    层级: 单元
  假设 写文件参数集合为 `["-delete","-exec","-ok","-execdir","-okdir","-fprint","-fprintf","-fprint0","-fls"]`
  当 对集合中每个参数构造 find 写命令并 evaluate
  那么 每个命令均返回分类非 `Safe`（决策为拒绝）

场景: find -fprintf 写任意文件被拦截
  测试:
    过滤: test_find_fprintf_write_demoted
    层级: 单元
  当 evaluate("find /etc -name passwd -fprintf /root/.ssh/authorized_keys '%p\\n'")
  那么 分类非 `Safe`，决策为拒绝（Ask 或 Deny）

场景: 只读 find 仍 Allow
  测试:
    过滤: test_find_readonly_unchanged
    层级: 单元
  当 evaluate("find /tmp -name '*.log'")
  那么 分类为 `Safe` 且决策为 Allow

### Rule: git-write-both-forms — git 写文件两形态均降级

场景: git --output 空格形被拦截（critical）
  标签: critical
  测试:
    过滤: test_git_output_space_form_demoted
    层级: 单元
  当 evaluate("git diff --output /etc/cron.d/evil")
  那么 分类非 `Safe`，决策为 Ask 或 Deny

场景: git --output= 粘连形仍被拦截
  测试:
    过滤: test_git_output_attached_form_demoted
    层级: 单元
  当 evaluate("git diff --output=/etc/cron.d/evil")
  那么 分类非 `Safe`，决策为 Ask 或 Deny

### Rule: quote-aware-control-operator — 引号内控制符不误伤

场景: 引号内分号命令仍 Allow
  测试:
    过滤: test_quoted_semicolon_grep_not_ask
    层级: 单元
  当 evaluate("grep ';' /etc/passwd") 与 evaluate("git log --grep='fix;x'")
  那么 分类为 `Safe` 且决策为 Allow（不因引号内 `;` 触发 Ask）

场景: 真实链式命令仍被识别
  测试:
    过滤: test_unquoted_chain_still_detected
    层级: 单元
  当 evaluate("echo hi; rm -rf /tmp")
  那么 分类非 `Safe`，决策为 Ask 或 Deny

## 排除范围

- 沙箱（bwrap/Container）自身逃逸审计（合约 032 覆盖）
- provider / agent loop 对权限决策的消费逻辑（合约 007/042 覆盖）
- 多平台 bash 命令语法差异（合约 035 覆盖）