reviews have been fixed:
[x] shadow-frontmatter.md
[x] shadow-flags.md
[x] shadow-skills.md
[x] shadow-protocol.md
[x] shadow-contract.md
[x] shadow-agents.md
[x] shadow-memory.md
[ ] shadow-sanitize.md
[x] shadow-instructions.md
[x] shadow-hooks.md
[ ] shadow-ssh.md
[x] shadow-provider.md
[ ] shadow-execpolicy.md
[x] shadow-core-agent.md
[x] shadow-core-prompt.md
[x] shadow-core-context.md
[x] shadow-core-tooling.md
[x] shadow-core-tools.md
[x] shadow-core-subagent.md
[x] shadow-sdk.md
[ ] shadow-rollout.md
[ ] shadow-cli.md
[ ] shadow-tui.md
[ ] shadow-mcp.md
[ ] shadow-lua.md
[ ] shadow-webui.md


| shadow-sdk.md（SD-1~11） | e811a93 | 2026-09-28 | 已清偿（e811a93）；2026-09-28 /code-review high 复审 21 findings（2P2+3P3+16P4）同日全清偿：wire 单源再下沉（rpc::respond 应答策略+immediacy 入词表+出站通知帧单源）、serve answer 读者侧即时拒绝、批内空 method -32700（码向 doc）、client 四修（批按元素出料/Drop/string id/写失败清槽，台账 v3）、harness.compact 过钩子锚点、sdk_surface 签名钉、测试三修（env 沙箱/单 sink 通知上线/Notify）——档 .planning/2026-09-28-e811a93-review-fixes/；同日对 e811a93+dff0e7c 双 commit 二轮复审 20 findings（15 CONFIRMED+5 PLAUSIBLE 零驳回）全清偿：respond 策略补全（空批 [] 单 -32700/批内无 id 与非对象元素 -32700/空 method 检查单点前置）、即时臂类别化 RpcImmediateArm、协议模块补 request_envelope/classify_reply/unknown_method_message/batch trim、serve 读侧 I/O 错误同 EOF 纪律、compact 配方下沉 core manual_compaction_round、client 收尾（close 路径按元素 Closed/float id 关联/未关联 id 可观测/通道取舍成文）、cases 16→19+真二进制驱动 transport 轴过滤——档 .planning/2026-09-28-e811a93-dff0e7c-review/ |
