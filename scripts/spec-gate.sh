#!/bin/bash
# agent-spec 门禁脚本（M5 门禁自动化，2026-10-09；2026-11-01 活合约迁到 specs/generated/，
# capabilities/ 退役：lint 目标、satisfies 扫描、selector-ownership 守卫全部指向 generated；
# 旧的「Rule 数上限告警」在「一 crate 一合约」形态下恒响，已换成今天真正抓住缺陷的选择器归属守卫。
# 2026-10-09 用户定夺收口：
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
agent-spec lint --min-score 0.7 specs/generated/*.spec.md >/dev/null 2>&1 || { echo "FAIL: living contract lint"; FAILED=1; }
agent-spec lint-knowledge --gate >/dev/null 2>&1 || { echo "FAIL: lint-knowledge --gate"; FAILED=1; }
agent-spec requirements graph --gate >/dev/null 2>&1 || { echo "FAIL: requirements graph --gate"; FAILED=1; }
agent-spec requirements plan --gate >/dev/null 2>&1 || { echo "FAIL: requirements plan --gate"; FAILED=1; }
if [ "$FAILED" = "0" ]; then echo "gates: OK"; else echo "gates: FAILED (continuing structural guards)"; fi

# 结构守卫：每份活合约的 satisfies 必须指向 knowledge 中存在的 REQ id
python3 - <<'EOF' || FAILED=1
import re, pathlib, sys
bad = []
known = set()
for f in pathlib.Path("knowledge/requirements").glob("req-shadow-*.md"):
    text = f.read_text()
    m = re.search(r'^id: (REQ-SHADOW-\S+)', text, re.M)
    if m: known.add(m.group(1))
    # `## Child Requirements` lists legal ids as plain bullets; they are not
    # separate documents, so the frontmatter scan alone misses them and every
    # parent spec that satisfies a child reads as dangling.
    for cm in re.finditer(r'^- (REQ-SHADOW-\S+)\s*$', text, re.M): known.add(cm.group(1))
for cap in sorted(pathlib.Path("specs/generated").glob("*.spec.md")):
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

# 结构守卫：合约选择器的 crate 归属（2026-11-01 取代旧的「Rule 数上限告警」）。
# 旧告警在「一 crate 一合约」的活合约形态下恒响（core 239 Rule），是噪声；这条换上来
# 的检查抓的是实测过的真缺陷：agent-spec 的 `过滤:` 按名字匹配，无法区分同名测试，
# 于是合约会认领别 crate 的证据（今天修掉 15 处同名碰撞 + 10 个跨 crate 认领）。
python3 - <<'EOF' || FAILED=1
import re, pathlib, sys, collections
idx = collections.defaultdict(set)
fn = re.compile(r"(?:async\s+)?fn\s+([A-Za-z0-9_]+)\s*\(")
for f in pathlib.Path("crates").rglob("*.rs"):
    if "target" in f.parts: continue
    try: txt = f.read_text(encoding="utf-8", errors="replace")
    except OSError: continue
    for m in fn.finditer(txt): idx[m.group(1)].add(f)
bad = []
for spec in sorted(pathlib.Path("specs/generated").glob("*.spec.md")):
    crate = "crates/" + spec.name.replace(".spec.md", "")
    for name in sorted(set(re.findall(r"^\s*过滤:\s*([A-Za-z0-9_]+)", spec.read_text(encoding="utf-8"), re.M))):
        defs = idx.get(name, set())
        if not defs:
            bad.append(f"{spec.name}: selector {name} matches no test (dangling)")
            continue
        own = [d for d in defs if str(d).startswith(crate + "/")]
        other = [d for d in defs if not str(d).startswith(crate + "/")]
        if other and not own:
            bad.append(f"{spec.name}: selector {name} is defined only in {sorted(str(d) for d in other)}")
        elif other:
            bad.append(f"{spec.name}: selector {name} also matches {sorted(str(d) for d in other)} (ambiguous name)")
for b in bad: print("FAIL:", b)
sys.exit(1 if bad else 0)
EOF
[ "$FAILED" = "0" ] && echo "selector ownership guard: OK"

# 结构守卫：specs/ 顶层禁新增 task 合约（活跃集收敛锁死，M3 终态 28 份不变）
TOP_SPECS=$(ls specs/*.spec.md 2>/dev/null | wc -l)
if [ "$TOP_SPECS" != "1" ]; then
    echo "FAIL: specs/ 顶层活跃 spec 数 $TOP_SPECS != 1（project.spec.md）；新场景进 specs/generated/<crate>.spec.md，task 合约进 .agent-spec/archive/specs/"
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
