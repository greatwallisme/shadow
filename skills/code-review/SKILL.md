---
name: code-review
description: Multi-agent code review with a verify pass and a typed findings report. Reviews a worktree, a diff range, commits, or named paths across seven angles, verifies every candidate, and optionally applies fixes and re-reports each outcome.
when_to_use: Use when the operator asks for a code review, a diff or commit review, a pre-merge audit, a second opinion, or a post-fix re-review.
version: 3.0.0
user_invocable: true
disable_model_invocation: false
---

# Code Review

A review is a pipeline: **scope → find → verify → report**, plus an optional
**fix → re-report** pass. The quality bar is that every reported finding has a
concrete failure scenario and survived a refutation attempt; a finding you
cannot verify is not reported.

This skill follows the reference implementation's local (`Agent`-tool) shape,
not a deterministic workflow script: a small computed fleet of **bounded**
finders, a three-state verify pass, a sweep that must return nothing when it
finds nothing, and a single typed report. Three properties make it terminate.
Two are structural and one is a **harness guarantee** — know which is which,
because a previous version of this file claimed the deliverable shape alone
was enough and it was not:

- **The finder has a terminal action** (harness, not prose). `report_findings`
  is available to subagents and is declared round-terminating: a successful
  call ends the finder's tool-round loop. This is what actually stops a
  finder — the same mechanism as `ReportFindings` closing a finder turn in
  the reference implementation. A finder that never calls it has no terminal
  state at all.
- **Every finder deliverable is bounded** — a fixed angle list and a fixed
  candidate cap. "Find all the defects" is not a deliverable.
- **The fleet size is computed**, not judged: it follows the diff size and the
  operator's agent cap.

The previous wording asserted that a fixed angle list plus a candidate cap
"makes it terminate". Measured against reality, that was false: the cap bounds
the ANSWER, not the SEARCH. Two finders returned under-cap results after 110+
model rounds each because nothing in the loop could tell them to stop, and
"stop when your angles are covered" is the model's own judgement, not a
checkable condition.

So: a finder must call `report_findings` — with however many candidates it has
(an empty array is a valid, honest report). Do not ask a finder to decide when
its search is complete; ask it to deliver.

Do not add time or tool-call budgets to finder prompts. The model cannot
observe either, and prose that pretends to bound a run is a lie. Bounds live in
harness code; this skill only chooses how much work to assign.

## Invocation

```
/code-review [effort] [flags] [scope]
```

- `effort` — one of `low`, `medium`, `high`, `xhigh`, `max`. Default `medium`.
- `scope` — a diff range (`BASE..HEAD`, `BASE...HEAD`), a commit id, a path, or
  empty for the working tree (`git diff HEAD`). When the operator names files,
  review those paths in place rather than a diff.
- Flags:
  - `--fix` — after reporting, apply the fixes, then re-report with `outcome`.
  - `--max-findings N` — operator cap on reported findings. There is **no
    default cap**; without the flag report every finding that survived verify.
  - `--agents N` — cap on delegated finder subagents. Also accept a plain
    language cap ("use at most two agents"). **Default 2.**

Everything after the `<skill>` block is the operator's argument text. Parse it
once; if a flag is unknown, say so and proceed with the rest (never silently
drop the operator's intent).

## Effort levels

Effort controls **coverage breadth**, not report length. Every level runs the
same scope → find → verify → report pipeline.

| level    | finders                        | angles | candidates per angle | verify              | sweep |
| -------- | ------------------------------ | ------ | -------------------- | ------------------- | ----- |
| `low`    | 0 — inline single pass         | 0      | —                    | none                | no    |
| `medium` | computed (≥1, capped)          | 7      | ≤ 6                  | 1 vote per candidate | no    |
| `high`   | computed (≥1, capped)          | 7      | ≤ 6                  | 1 vote (recall)     | yes   |
| `xhigh`  | computed (≥1, capped)          | 7      | ≤ 8                  | 1 vote (recall)     | yes   |
| `max`    | computed (≥1, capped)          | 7      | ≤ 8                  | 1 vote + re-read    | yes   |

`low` is deliberately tool-free: one diff read, findings from the hunks alone,
no subagents and no full-file reads. Skip test/fixture hunks at this level.

## The seven angles

- **A · Correctness** — wrong output, panic, off-by-one, wrong sign/branch,
  error swallowed, wrong state after a partial failure.
- **B · Security** — trust-boundary escape (project vs global, untrusted
  input reaching a privileged face), path traversal, unescaped injection into
  a prompt or a shell, credential leakage, fail-open gates.
- **C · Data & state lifecycle** — persistence, resume/replay, schema and
  version migration, cache-prefix stability, append-only log invariants,
  cleanup and leak of on-disk state.
- **D · Concurrency & resource bounds** — deadlock, lost wakeup, unbounded
  queue or memory, cancellation, timeout accounting, process/thread leaks.
- **E · API & contract** — schema vs runtime validation drift, enum
  vocabulary drift, wire compatibility, silent behavior change, a documented
  promise that the code no longer keeps.
- **F · History** (shadow addition) — does the change regress a defect that a
  past fix deliberately closed? Look for guard tests, revision notes, and
  "do not reintroduce" comments around the touched code; a reverted invariant
  is a finding even when the new code is locally correct.
- **G · Repair surface** (shadow addition) — when this defect fires in
  production, can the operator see it and recover? Missing diagnostics,
  silent `continue`/`unwrap_or_default`, errors that erase the failing value,
  and a failure with no escape hatch are findings.

## Phase 0 — scope and fleet size

1. Read the diff for the resolved scope. If uncommitted changes exist or the
   range diff is empty, also read `git diff HEAD` and include the working tree.
2. **Write the scope as the diff itself, never as a bare file list.** A file
   list names whatever the file contains, not what changed: naming
   `interactive.rs` gave a finder a 24k-line invitation to sweep, and it
   answered by reading 19 files outside the diff. Quote the hunks, or name
   files WITH their changed ranges (`path:1200-1340`). If you must name files,
   give the hunks' line ranges alongside them.
3. Count changed lines (added + removed). Compute the fleet hint:

   ```
   computed = clamp(ceil(changed_lines / 150), 2, 8)
   finders  = min(computed, operator_agent_cap)   # default cap 2
   ```

   The computed number is a ceiling hint, never a quota. With `low`, spawn
   none.
4. Assign angles to finders **disjointly**. With fewer finders than angles,
   each finder owns several angles and its candidate cap applies per angle.
   Never drop an angle silently: if the budget cannot cover one, say so in the
   final summary.
5. Decide the dispatch path:
   - `task` tool available and depth permits → delegate the finders, with
     `background: true` whenever the delegation may take a while. A
     non-detached `task` call BLOCKS the parent turn until the child returns,
     which is why the operator saw the main agent "idle" for an hour while two
     finders worked. The detached face returns a handle immediately and
     delivers the child's result as a parent-visible message.
   - Otherwise (no `task` tool, depth ceiling reached, or the operator set the
     agent cap to 0) → **inline single pass**: work through every assigned
     angle yourself, in this context, one pass. Do not skip angles for lack of
     fan-out. Say clearly in the summary that this was a single-pass review
     without subagents so nobody misreads what actually ran.

## Phase 1 — find candidates

Every finder prompt is built from the same block; substitute only the scope,
the angle list and the cap:

```
You are a code-review finder. Do not edit any file.

Scope: <the diff hunks under review — quoted hunks or `path:line-line`
ranges, NOT a bare file list>.
Angles you own: <angle ids and their definitions>.
Candidate cap: at most <6|8> candidates PER ANGLE you own.

Rules:
- Read the diff hunks first, then the enclosing functions of the touched
  code. Unchanged lines inside a touched function are in scope.
- You may trace direct callers and callees of a changed symbol. Do not open
  a file outside the scope above. If you believe a file outside it is
  necessary, say so in your report instead of reading it.
- Pass through every candidate for which you can name a concrete failure
  scenario. Do not silently drop half-believed candidates — the verify pass
  exists to judge them.
- Deliver with ONE `report_findings` call. That call is your terminal
  action: it ends your run, and it is the only way your work reaches the
  orchestrator. An empty `findings` array is a valid, honest report.
- Do not decide when your search is "complete" — decide when you have
  delivered. Do not return a JSON block in your final message instead of
  calling the tool.

The `findings` array is the deliverable. Each element:
{"file": "repo/relative/path", "line": 123,
 "summary": "one sentence stating the defect",
 "short_summary": "the claim alone, <= 60 chars",
 "failure_scenario": "concrete inputs/state -> wrong output",
 "category": "kebab-case slug <= 40 chars"}
Do not send a `verdict` — the verify pass assigns it.
```

- `line` is the 1-indexed defect line, not the file header.
- Offsets and severity belong in `summary` prose if needed; the payload has no
  severity field.
- A finder that delivers nothing — no `report_findings` call, or a call that
  failed validation — is a FAILED finder, not a quiet zero. Re-dispatch it once
  with the same angle and scope; if it fails again, report that angle as
  uncovered in the summary. The tool result is always the deliverable (it
  echoes the canonical payload), so a missing call cannot be mistaken for
  "found nothing"; an empty array is the explicit form of that answer.

## Phase 2 — verify

Dedup candidates that point at the same line and mechanism, keeping the one
with the most concrete failure scenario. For each remaining candidate:

1. **Re-read the code at the anchor** in its full function/module context.
   Confirm the line numbers and that the failing path is real.
2. **Trace the failing input end to end.** Name the entry point, the state
   that makes the path reachable, and the observable wrong result.
3. **Try to refute it.** Actively look for the guard, the earlier return, the
   caller that cannot pass that input, the protocol constraint, the test that
   already pins it. A refutation must cite the code that blocks the path.
4. **Check the blast radius.** Grep every caller/producer/consumer of the
   touched symbol before claiming "this affects all callers".
5. **Apply the test lens.** Ask what test would fail if this finding were
   false. A claim covered only by a test that asserts data is present (rather
   than the behavior), or by a guard that cannot go red, is reported with
   `category: test-coverage` — the gap is the finding.
6. **Assign a verdict:**
   - `CONFIRMED` — the failure scenario is reachable and you found the code
     path that produces it.
   - `PLAUSIBLE` — the path is reachable but you could not fully exercise it
     (environment, timing, missing fixture). Say what would settle it.
   - Refuted — drop it.

**PLAUSIBLE by default.** Do not refute a candidate for being "speculative" or
"depends on runtime state" when the state is realistic: concurrency races,
nil/undefined on a rare-but-reachable path, a falsy-zero treated as missing, an
off-by-one on a boundary the code does not exclude, retry storms, partial
failures, a regex or allowlist that lost an anchor. Refute only when it is
constructible from the code: factually wrong (quote the line), provably
impossible (type/constant/invariant), already handled in this diff (cite the
guard), or pure style with no observable effect.

Verification runs inline in the orchestrator by default — with a two-agent cap
the finders are already spent. Delegate a verification only when the agent
budget still has room.

Recall bias: when a candidate is borderline between `CONFIRMED` and
`PLAUSIBLE`, prefer `PLAUSIBLE` and keep it. A refuted candidate costs one
sentence; a missed P1 costs an incident. Never upgrade a `PLAUSIBLE` to
`CONFIRMED` without the path.

## Phase 3 — sweep (high and above)

Take one more pass yourself, as a fresh reviewer holding the deduplicated list.
Re-read the diff and the enclosing functions looking ONLY for defects not
already listed. Do not re-derive or re-confirm anything already there — the job
is gaps. Focus on what the first pass tends to miss: moved or extracted code
that dropped a guard; second-tier footguns (default evaluated once, hash
non-determinism, lock-scope shrink, predicates with side effects);
setup/teardown asymmetry in tests; config defaults flipped.

Surface at most 8 additional candidates. Return nothing from this phase if
there is nothing new — do not pad.

## Finding cap

Collect every survivor first, sort most-severe first, then apply
`--max-findings N` if given. Prefer keeping the most severe and the most
operator-visible when trimming; do not merge unrelated findings to fit the cap.
When the cap hides findings, say so in the final text summary.

## Report

Report **once** at the end of the review with the `report_findings` tool. Set
`level` to the effort used. Rank findings most-severe first. An empty array is
a valid, honest report — do not manufacture findings to look productive.

**Do not print the findings as text.** The payload is what the host UI renders
(the `Code review` card). Your final text message is a short operator summary
only: scope reviewed, effort, counts by verdict, the sweep outcome, how many
finders ran versus how many angles were assigned, and anything the card cannot
express (refuted candidates worth knowing about, an unreachable verification
step, a follow-up the operator must decide).

Payload rules the tool enforces (a violation fails the call):

- `file`, `summary`, `failure_scenario` non-empty; `line` is 1-indexed (`0`
  is invalid; omit it when the finding is file-level).
- `verdict` is exactly `CONFIRMED` or `PLAUSIBLE`. Never send `REFUTED`.
- `short_summary` ≤ 60 characters; `category` ≤ 40 characters.
- No unknown keys.

## `--fix` pass

Only when the operator passed `--fix`:

1. Apply the fixes yourself (or delegate one fix group per subagent). Keep one
   coherent change per finding where possible.
2. Build, lint, and run the tests closest to each change, widening as
   confidence grows. Never relax a lint or test standard to get green.
3. Re-report with the **same** `report_findings` tool and the same findings,
   now carrying `outcome`:
   - `fixed` — applied and verified by a build/test/command.
   - `skipped` — deliberately not applied (say why in `summary`).
   - `no_change_needed` — the fix pass proved the finding was not real.
   When `outcome` is present the card replaces the verdict marker with the
   outcome; keep `verdict` as it was.
4. The re-report is a new call; do not append to or re-send the first one.

Without `--fix`, stop after the report. Do not edit files the operator did not
ask you to change.

## Anti-patterns

- An open-ended finder mandate ("audit everything", "find all defects") — it
  has no terminal state. Assign angles and a candidate cap instead.
- Reporting style preferences as defects; a finding needs a failure scenario.
- Padding the report after the cap, or after enough findings were found.
- One finder per angle with no verification (unverified volume is noise).
- Skipping the refutation step because the code "looks wrong".
- Quoting a comment, a spec, or a commit message as proof of behavior —
  read the code that runs.
- Editing the tree during a review that did not ask for `--fix`.
- A sweep that only restates the diff; a sweep looks *outside* the diff.
- Silently shrinking coverage. If you spawned fewer finders than the computed
  hint, or skipped an angle, log it in the summary.
