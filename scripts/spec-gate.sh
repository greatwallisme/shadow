#!/bin/bash
# agent-spec 门禁脚本（M5 门禁自动化，2026-10-09；2026-10-09 用户定夺收口：
# pre-commit 口径缩面测试退役——提交前的全量门禁（cargo test --workspace/clippy/
# lifecycle）已在提交流程中先行跑过，hook 里再跑一遍缩面是纯重复且每次 1m29s+，
# 只保留秒级四 gate+结构守卫作为「spec 文档假绿」的静态网；CI 的 --full 不动）
# 用法: scripts/spec-gate.sh [--staged | --full]
#   --staged  pre-commit 口径：四 gate（秒级）+ 结构守卫（无 cargo）
#   --full    全量口径：四 gate + audit + 结构守卫（CI 用；全量验证走
#             lifecycle/cargo test --workspace，不在本脚本内）
# 设计约束（task_plan 铁律）：不放宽任何检查标准；guard/lifecycle 语义不重新实现。

set -u
cd "$(git rev-parse --show-toplevel)"

MODE="${1:---staged}"
# The two documented modes are the ONLY accepted faces (2026-10-09 review
# F7): a typo (`--stage`, `--full-staged`) must fail loudly, not silently
# fall back to the pre-commit net while the operator believes the full
# audit face ran. Every other gate entry point in this repo refuses a bad
# flag; this one was the only permissive one.
case "$MODE" in
    --staged | --full) ;;
    *)
        echo "usage: scripts/spec-gate.sh [--staged | --full] (got: '$MODE')" >&2
        exit 2
        ;;
esac
FAILED=0

echo "== agent-spec 四 gate =="
agent-spec lint --min-score 0.7 specs/capabilities/*.spec.md >/dev/null 2>&1 || { echo "FAIL: capabilities lint"; FAILED=1; }
agent-spec lint-knowledge --gate >/dev/null 2>&1 || { echo "FAIL: lint-knowledge --gate"; FAILED=1; }
agent-spec requirements graph --gate >/dev/null 2>&1 || { echo "FAIL: requirements graph --gate"; FAILED=1; }
agent-spec requirements plan --gate >/dev/null 2>&1 || { echo "FAIL: requirements plan --gate"; FAILED=1; }
if [ "$FAILED" = "0" ]; then echo "gates: OK"; else echo "gates: FAILED (continuing structural guards)"; fi

# 结构守卫：每份 capability 的 satisfies 必须指向 knowledge 中存在的 REQ id
python3 - <<'EOF' || FAILED=1
import re, pathlib, sys
bad = []
known = set()
for f in pathlib.Path("knowledge/requirements").glob("req-shadow-*.md"):
    m = re.search(r'^id: (REQ-SHADOW-\S+)', f.read_text(), re.M)
    if m: known.add(m.group(1))
for cap in sorted(pathlib.Path("specs/capabilities").glob("*.spec.md")):
    m = re.search(r'^satisfies: \[([^\]]*)\]', cap.read_text(), re.M)
    if not m:
        bad.append(f"{cap.name}: no satisfies")
        continue
    for rid in [x.strip() for x in m.group(1).split(",")]:
        if rid not in known:
            bad.append(f"{cap.name}: satisfies dangling {rid}")
for b in bad: print("FAIL:", b)
sys.exit(1 if bad else 0)
EOF
[ "$FAILED" = "0" ] && echo "structure guard: OK"

# 结构守卫：capability Rule 数上限告警（>40 告警不阻塞；core 213 为历史收编产物已记台账）
for cap in specs/capabilities/*.spec.md; do
    n=$(rg -c '### Rule:' "$cap" || echo 0)
    if [ "$n" -gt 40 ]; then
        echo "WARN: $(basename "$cap") has $n rules (>40; 历史收编产物，扩容前先评审拆分)"
    fi
done

# 结构守卫：specs/ 顶层禁新增 task 合约（活跃集收敛锁死，M3 终态 28 份不变）
TOP_SPECS=$(ls specs/*.spec.md 2>/dev/null | wc -l)
if [ "$TOP_SPECS" != "1" ]; then
    echo "FAIL: specs/ 顶层活跃 spec 数 $TOP_SPECS != 1（project.spec.md）；新合约必须走 capability 或归档"
    FAILED=1
else
    echo "top-level lock: OK"
fi

if [ "$MODE" = "--full" ]; then
    echo "== audit =="
    agent-spec audit
    exit "$FAILED"
fi

# pre-commit 口径到此为止（2026-10-09 用户定夺）：全量验证（cargo test --workspace/
# clippy/lifecycle）在提交流程中先行跑过，hook 不再重复；变更驱动的缩面测试退役，
# 其原实现（git diff→capability→选择器批量 cargo）保留在 git 历史可查。
exit "$FAILED"
