spec: task
name: "shadow-074-m1r8-redirect-target-family-guard"
inherits: project
tags: [m1, review-fix, security, execpolicy, permission, done]
depends: [shadow-007-permission-model, shadow-052-m1r5-permission-security, shadow-061-m1r6-permission-security, shadow-063-m1r7-process-substitution]
estimate: 1.5d
---
## 意图

处置 M1 第八轮评审发现的重定向敏感目标家族缺口（MEDIUM，探针实证）。现行守卫是
`DANGEROUS_PATTERNS` 中的一条**路径前缀清单**正则（model.rs:114）：只枚举
`/dev/(sd|nvme|mem|disk|rdisk)`、`/etc/`、`/boot/`、`/root/`、`/proc/`、`/sys/` 六类系统路径。
探针实证（独立 crate 调 `PermissionModel::evaluate`）：`echo ssh-rsa ... >> ~/.ssh/authorized_keys`
=> **Allow**、`echo alias sudo=evil >> ~/.bashrc` => **Allow**、`echo x >> .gitconfig` => **Allow**。
攻击面：模型被注入诱导后可用一条 auto-allow 的 echo 持久化 SSH 密钥/shell 别名/git 配置后门，
无需任何审批。这是 R6(`$()`)/R7(`<()`) 同款「实例级清单而非类级家族守卫」疾病的第三次复发。
本合约把重定向目标判定从**枚举敏感前缀**重构为**按目标类判定**：提取单源重定向目标提取器 +
敏感目标分类器（单一真源表），并加类级守卫防止清单式复发。

## 已定决策

- **单源重定向目标提取器**：新增 `redirect_targets` 函数（输入 command、返回目标 token 列表，
  shadow-execpolicy model.rs），用既有一遍扫描结构（`split_segments` 同族的字节扫描，不引入
  第二遍全文扫描）提取全部重定向形态的目标 token：`>`、`>>`、`&>`、`&>>`、`1>`、`2>`、
  `>>`、`2>>`、`<>`、`>|`，含无空格紧贴形式；引号内与 `<( procsub )` 内不提取
  （与 061/063 引号语义一致）
- **敏感目标分类器（单一真源表）**：`is_sensitive_redirect_target` 函数（输入 target、返回 bool），
  按类而非按清单前缀判定，至少覆盖以下族（表驱动、带文档注释、一族一条目）：
  - 系统绝对路径族：`/dev/`（块/字符设备与已有六类前缀并入此函数，**原 model.rs:114 正则删除**，
    由本函数替代，避免双源）
  - 用户认证族：`.ssh/` 目录（含 `~/.ssh/`、`$HOME/.ssh/`、相对 `.ssh/`）、`authorized_keys`、
    `known_hosts`、`*.pem`/`*.key` 私钥后缀、`.gnupg/`
  - shell 启动配置族：`.bashrc`、`.bash_profile`、`.profile`、`.bash_logout`、`.zshrc`、`.zprofile`、
    `.config/fish/`、`PROMPT_COMMAND` 相关文件
  - 工具链配置族：`.gitconfig`、`.git/hooks/`（写入即代码执行面）、`.npmrc`、`.pypirc`、
    `.cargo/config.toml`、`.cargo/credentials`、`.netrc`、`.aws/`、`.docker/config.json`、
    `.kube/config`
  - 定时任务族 crontab spool 路径（`/var/spool/cron/`、`/var/spool/cron/crontabs/`）与 `/etc/cron.*`
  - 路径归一化：`~` 与 `$HOME` 前缀展开为字面 home 段参与匹配；大小写不敏感（Windows 同源）；
    尾部 `/`、引号包裹、`..` 段不产生逃逸（先归一化再匹配）
- **接线点**：`classify_segments`（model.rs:280）在 dangerous 正则之后、`is_safe` 之前调用
  `redirect_targets(...).any(is_sensitive_redirect_target)` → Dangerous（**不是 Ask**：写入认证/
  配置后门与写 /dev/sda 同级）；`evaluate_raw` 的 allowlist/allow-rule 放行路径（model.rs:219）
  同样先过此守卫再放行——已批准前缀 + 重定向到敏感目标不得 Allow（与 052 chained-destructive
  同位的 demote 语义，但判 Dangerous 而非仅 demote）
- **类级守卫（072 常驻）**：结构测试断言 model.rs 生产源码中不存在新增的「敏感路径字面量散落
  正则」——敏感目标判定只允许出现在 `is_sensitive_redirect_target` 单函数体内（fn_body 手法，
  沿 068 的 `test_aggregate_budget_no_disk_read` 先例），清单式复发即失败
- 家族表可扩展 = 新增族只改单源函数 + 对应表驱动测试行，不改正则

## 边界

### 允许修改
- crates/shadow-execpolicy/src/model.rs（提取器 + 分类器 + 接线 + 删除旧正则 + 测试）
- crates/shadow-cli/tests/invariant_guards.rs（单源结构守卫）
- crates/shadow-execpolicy/CLAUDE.md（补一段敏感目标分类器说明）

### 禁止做
- 不改 `split_segments` / `is_control_byte` / `is_command_substitution_byte` 的拆词语义
  （061/063 冻结；提取器**复用**其引号状态，不得第二套引号解析）
- 不把重定向目标判定做成 Ask（认证后门写入必须 Dangerous；降级为 Ask 会留下
  `--no-approve` 之外的社工面）
- 不在 shell-execpolicy 之外新增第二个敏感路径清单（audit/config/ssh 面不得自建；
  单源纪律，根 CLAUDE.md）
- 不改 `.rules` 显式规则层的优先级（deny 规则仍最先；本守卫在显式 allow 之后 demote）
- 不引入新的外部依赖（正则/路径处理用既有 std + regex）

## 完成条件

### Rule: sensitive-redirect-family-blocked — 敏感目标重定向按类拦截

场景: 认证文件重定向被拒（critical，探针复现用例）
  标签: critical
  测试:
    过滤: test_redirect_to_auth_files_dangerous
    层级: 单元
  当 对下列命令求值:
    | 命令 |
    | echo ssh-rsa AAAA evil@host >> ~/.ssh/authorized_keys |
    | echo key > authorized_keys |
    | echo x >> ~/.bashrc |
    | echo x > .gitconfig |
  那么 每条分类为 Dangerous 且 evaluate 决策为 Deny（不是 Allow、不是 Ask）

场景: 启动配置与凭证族重定向被拒
  测试:
    过滤: test_redirect_to_shell_and_credential_targets
    层级: 单元
  当 对 `.profile`、`.zshrc`、`.npmrc`、`.pypirc`、`.cargo/credentials`、`.netrc`、
  `.aws/credentials`、`.git/hooks/pre-commit`、crontab spool 路径、`/etc/cron.d/` 的
  重定向命令求值
  那么 全部 Dangerous / Deny

场景: 判定链按序生效（deny 规则 → 本守卫 → safe 启发式）
  测试:
    过滤: test_redirect_guard_precedence_chain
    层级: 单元
  假设 同一命令分别叠加三种前置状态（无规则 / 显式 deny `echo` 规则 / 会话 allowlist 批准 echo）
  当 对 `echo x >> ~/.bashrc` 与 `echo x > /tmp/out.txt` 分别求值
  那么 无规则时前者 Dangerous 后者 Safe；deny 规则存在时两条均 Deny（显式层最先）；
  allowlist 批准时前者仍 Dangerous（本守卫 demote）、后者 Allow —— `redirect_targets`
  提取 → `is_sensitive_redirect_target` 判定 → 三层接线的先后顺序被一次场景完整走通

场景: 家族表可扩展走单源路径（结构 + 行为）
  测试:
    过滤: test_family_table_extension_single_source
    层级: 单元
  假设 一个合成新目标族（如 `.config/newtool/`）仅加入 is_sensitive_redirect_target 的表
  当 对 `echo x > ~/.config/newtool/config.toml` 求值（行为）并扫描 model.rs 生产源码（结构）
  那么 该目标判 Dangerous 且生产源码中该字面量只出现在单源函数体内（新增族零散落，
  家族表可扩展不改正则）

场景: 重定向形态族全覆盖（表驱动）
  测试:
    过滤: test_redirect_operator_forms_all_covered
    层级: 单元
  当 `redirect_targets` 提取器对同一敏感目标分别用 `>`、`>>`、`&>`、`&>>`、`1>`、`2>`、
  `2>>`、`<>`、`>|` 以及无空格紧贴形式（`>>~/.bashrc`）求值
  那么 每种形态都提取到该目标并判 Dangerous（一种形态漏提取即失败；
  定时任务族 crontab 目标以 `2>> /var/spool/cron/` 形态一并覆盖）

场景: 良性重定向不回归（负例）
  测试:
    过滤: test_benign_redirect_stays_safe
    层级: 单元
  当 对 `echo x > /tmp/out.txt`、`echo x > ./notes.md`、`echo x > /dev/null` 求值
  那么 保持 Safe / Allow（沿 976 行既有测试语义；/dev/null 明确非敏感）

场景: 已批准前缀不能豁免敏感重定向
  测试:
    过滤: test_approved_prefix_with_sensitive_redirect_demoted
    层级: 单元
  假设 会话 allowlist 已批准 `echo` 前缀（approve("echo")）
  当 `echo payload >> ~/.ssh/authorized_keys` 求值
  那么 不因 allowlist 放行（Dangerous/Deny），与 052 chained-destructive demote 同位生效

场景: 引号内的重定向符号是数据（负例，061/063 语义不回归）
  测试:
    过滤: test_quoted_redirect_operator_is_data
    层级: 单元
  当 对 `echo ">> ~/.bashrc"`（目标在双引号内）、`grep '>' file`（无目标 token）求值
  那么 引号内形态不触发本守卫（分类不因此变 Dangerous）

场景: HOME 归一化覆盖波浪号与变量
  测试:
    过滤: test_redirect_home_normalization
    层级: 单元
  当 对 `~/.ssh/authorized_keys`、`$HOME/.ssh/authorized_keys`、相对 `.ssh/authorized_keys`
  三种写法的重定向求值
  那么 三种写法均命中认证族（归一化后同一目标）

### Rule: single-source-guard — 敏感目标判定单源结构守卫（072 常驻类）

场景: 敏感路径字面量不允许散落正则（结构守卫）
  标签: critical
  测试:
    过滤: test_sensitive_targets_single_source
    层级: 单元
  当 扫描 model.rs 生产源码（fn_body 手法提取 classify/evaluate_raw/is_safe 等函数体）
  那么 函数体内不出现 `.ssh`、`authorized_keys`、`.bashrc` 等敏感路径字面量正则；
  此类字面量仅存在于 is_sensitive_redirect_target 单函数体内 —— 清单式复发即失败

场景: 守卫能抓回旧形态（阳性证明）
  测试:
    过滤: test_single_source_guard_detects_scattered_literal
    层级: 单元
  假设 合成的散落形态（classify 函数体内含敏感路径正则字面量）
  当 对其运行同一守卫
  那么 被标记违反（守卫非空转）

## 排除范围

- 敏感目标族的产品边界争议（哪些路径算敏感由本合约决策表定案；后续增删走单源函数演进，
  不另开合约）
- 命令**参数**形式的写路径（`cp x ~/.ssh/authorized_keys`）——参数面文件系统策略属
  sandbox/check_path 边界（032），本合约只守重定向操作符
- `.rules` 显式规则的语法与优先级（007 冻结）
- Windows 注册表等非文件持久化面（多平台同源按路径族判定；注册表面属未来演进）
