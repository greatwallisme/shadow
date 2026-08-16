# Findings（研究/发现记录）

## M1 R4 已决 findings（来自 memory + specs）

最高危（跨 finder 双确认 + verifier 实证）：
- **permissions.mode 洞**：运行时唯一被消费的 auto-approve 开关 `permissions.mode` 不在安全键白名单；`permissions.automode` 是零消费死键；`with_project_trust` 零生产调用者 → 不可信项目可配置全局免审批。
- **execpolicy 首 token 元字符绕过**：SAFE_PATTERNS 只匹首动词无尾锚 → `echo hi; rm -rf /`、`git status\nrm -rf /`、`ls -la | sudo dd`、`find . -delete`、`git diff --output=` 全 Allow。

## 实现中的发现（实时记录）

（待填）
