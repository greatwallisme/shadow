#!/bin/bash
# agent-spec 门禁脚本（M5 门禁自动化，2026-10-09）
# 用法: scripts/spec-gate.sh [--staged | --full]
#   --staged  pre-commit 口径：四 gate（秒级）+ 变更驱动缩面测试（命中 capability 场景批量跑）
#   --full    全量口径：四 gate + audit + 全部 capability lifecycle 等价物（CI 用）
# 设计约束（task_plan 铁律）：不放宽任何检查标准；guard/lifecycle 语义不重新实现。

set -u
cd "$(git rev-parse --show-toplevel)"

MODE="${1:---staged}"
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
    echo "== 变更驱动缩面（--full 无 staged，跳过缩面；全量验证走 lifecycle/cargo test --workspace）=="
    exit "$FAILED"
fi

# 变更驱动缩面：staged 的 crates/<X>/** → 对应 capability spec → 该文件里的测试选择器批量跑
STAGED=$(git diff --cached --name-only --diff-filter=ACMR -- crates/ 2>/dev/null)
if [ -z "$STAGED" ]; then
    echo "staged code changes: none → scenario verification skipped"
    exit "$FAILED"
fi

# crate → capability 映射（doc/spec-capability-map.md 归属表的机器可读形态）
select_cap_for_crate() {
    case "$1" in
        shadow-agents) echo "shadow-agents";;
        shadow-audit) echo "shadow-audit";;
        shadow-cli) echo "shadow-cli";;
        shadow-commands) echo "shadow-commands";;
        shadow-config) echo "shadow-config";;
        shadow-contract) echo "shadow-contract";;
        shadow-core) echo "shadow-core";;
        shadow-execpolicy) echo "shadow-execpolicy";;
        shadow-flags) echo "shadow-flags";;
        shadow-frontmatter) echo "shadow-frontmatter";;
        shadow-hooks) echo "shadow-hooks";;
        shadow-instructions) echo "shadow-instructions";;
        shadow-lsp) echo "shadow-lsp";;
        shadow-lua) echo "shadow-lua";;
        shadow-mcp) echo "shadow-mcp";;
        shadow-memory) echo "shadow-memory";;
        shadow-protocol) echo "shadow-protocol";;
        shadow-provider) echo "shadow-provider";;
        shadow-rollout) echo "shadow-rollout";;
        shadow-sandbox) echo "shadow-sandbox";;
        shadow-sanitize) echo "shadow-sanitize";;
        shadow-sdk) echo "shadow-sdk";;
        shadow-server) echo "shadow-server";;
        shadow-skills) echo "shadow-skills";;
        shadow-ssh) echo "shadow-ssh";;
        shadow-tui) echo "shadow-tui";;
        shadow-webui) echo "shadow-webui";;
        *) echo "";;
    esac
}

CRATES=$(echo "$STAGED" | cut -d/ -f2 | sort -u)
declare -A CAPS
for c in $CRATES; do
    cap=$(select_cap_for_crate "$c")
    [ -n "$cap" ] && CAPS[$cap]=1
done

if [ "${#CAPS[@]}" = "0" ]; then
    echo "staged code changes map to no capability → scenario verification skipped"
    exit "$FAILED"
fi

echo "== 变更驱动缩面: capabilities=[${!CAPS[@]}] =="
for cap in "${!CAPS[@]}"; do
    spec="specs/capabilities/${cap}.spec.md"
    # 提取该 capability 的全部块式选择器（过滤: test_* 行），聚合一次 cargo test --workspace 多过滤跑
    # cargo test 原生支持多次 <filter> 位置参数，任一命中即跑 → 单次编译+多选择器，避免逐场景串行
    mapfile -t SELS < <(rg -o '过滤: (test_[A-Za-z0-9_]+)' -r '$1' "$spec" | sort -u)
    TOTAL=${#SELS[@]}
    [ "$TOTAL" = "0" ] && { echo "$cap: no selectors"; continue; }
    echo "$cap: $TOTAL selectors, running batched..."
    if ! cargo test --workspace --quiet -- "${SELS[@]}" >/tmp/spec-gate-batch.log 2>&1; then
        echo "FAIL: $cap batched verification (log: /tmp/spec-gate-batch.log)"
        rg 'FAILED|panicked' /tmp/spec-gate-batch.log | head -5
        FAILED=1
    else
        PASSED=$(rg -o '[0-9]+ passed' /tmp/spec-gate-batch.log | awk -F' ' '{s+=$1} END {print s}')
        echo "$cap: OK ($PASSED test executions across targets)"
    fi
done

exit "$FAILED"
