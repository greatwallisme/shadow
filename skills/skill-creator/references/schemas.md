# JSON schemas

Every structure this skill writes or reads. The field names are load-bearing:
`aggregate_benchmark.py` and the eval viewer read them verbatim, and a rename
silently blanks a report instead of failing.

---

## SKILL.md frontmatter

Not JSON, but the most important shape here. shadow reads the block as
`key: value` LINES — no YAML.

```markdown
---
name: pdf-forms
description: Fill PDF forms from structured data and flatten the result.
when_to_use: Use when asked to fill, flatten, or extract fields from a PDF form.
version: 1
allowed-tools: [read, write, bash]
paths: [docs/**, "*.pdf"]
user-invocable: true
disable-model-invocation: false
---
```

| Key | Required | Notes |
|---|---|---|
| `name` | yes | The identity. Trigger eval matching and `skill_activated` both key on it. |
| `description` | yes | The ONLY text the model sees when deciding whether to read the skill. |
| `when_to_use` | no | Rendered after the description in the listing row. `when-to-use` also parses; first line wins. |
| `version` | no | Rendered into the row; nothing reads it at runtime. |
| `allowed-tools` | no | DECLARATIVE only since contract 234 — nothing gates on it. |
| `paths` | no | Conditional activation: the skill appears only when a matching path exists in the project tree (trusted projects only). |
| `user-invocable` | no | Defaults true. False hides it from the slash menu. |
| `disable-model-invocation` | no | Defaults false. True means only the operator can invoke it. |

Two shapes shadow refuses, and which a YAML-based tool will happily accept:

- a block scalar (`description: |` followed by indented lines) — the
  continuation line has no colon, so the whole skill is skipped
- a comment line inside the frontmatter — same reason

Both surface as `shadow: warning: skill skipped: ...` on stderr.

---

## evals.json

The task-level evals for a skill, at `evals/evals.json`:

```json
{
  "skill_name": "pdf-forms",
  "evals": [
    {
      "id": 1,
      "prompt": "Fill out the W-9 in evals/files/w9.pdf with the details in evals/files/vendor.json",
      "expected_output": "A flattened PDF with every field populated",
      "files": ["evals/files/w9.pdf", "evals/files/vendor.json"],
      "assertions": ["Every field is non-empty", "The output opens without a password"]
    }
  ]
}
```

- `files` are relative to the skill root; copy them into the run's `outputs/`
  directory before the executor starts.
- `assertions` may be empty at first — draft them while the runs are going.

---

## Trigger eval set

A different structure from `evals.json`: this one measures whether the
DESCRIPTION fires, so it carries no files and no assertions.

```json
[
  { "query": "ok so my boss sent me this csv (sales_final_v2.csv) and wants a markdown table of it", "should_trigger": true },
  { "query": "write a fibonacci function in rust", "should_trigger": false }
]
```

- 8-10 of each polarity. The negative ones must be NEAR MISSES — a negative
  that shares no vocabulary with the skill tests nothing.
- Vary length, formality, and casing. Include lowercase, typos, and
  backstory, because that is what operators actually type.
- A simple one-step query ("read this pdf") is a poor case: the model can
  handle it with basic tools and will not consult a skill regardless of the
  description, so it measures nothing.

Produced by the operator through `scripts/review_eval_set.py`, which exports
exactly this shape.

---

## Trigger eval results

Written by `scripts/run_eval.py --output`:

```json
{
  "skill_name": "pdf-forms",
  "tested_description": "Fill PDF forms from structured data...",
  "results": [
    {
      "query": "...",
      "should_trigger": true,
      "triggers": 2,
      "runs": 3,
      "trigger_rate": 0.67,
      "pass": true,
      "inconclusive": false,
      "diagnostics": []
    }
  ],
  "summary": {
    "total": 20, "decided": 18, "inconclusive": 2,
    "passed": 15, "failed": 3, "pass_rate": 0.83
  }
}
```

`pass` is `null` when every run for that query was inconclusive (timeout,
crash, or a turn cut short before the skill was consulted); those queries are
excluded from `pass_rate` rather than counted as misses. `inconclusive` is a
separate key on each result AND a count in the summary for exactly this
reason: a run that never reached a decision is not evidence about the
description.

The asymmetry between the two polarities is deliberate and worth knowing when
you read a report:

- A **should-trigger** query is decided as soon as a run records the
  activation — a recorded fact stands even if the turn was then killed.
- A **should-NOT-trigger** query is only decided when the turn actually
  finished without an activation. A killed run proves nothing about it, so it
  is reported inconclusive.

That is why negative queries dominate the wall clock: they have no activation
to stop at. Measured on a real run, one of them spent 30 provider rounds and
52 tool calls before finishing.

Diagnostic strings you will see, and what each means:

| Diagnostic | Meaning |
|---|---|
| `timed out after Ns` | the harness killed the process at `--timeout` |
| `turn cut short before the skill was consulted` | the sandbox's `[agent] turn_timeout_secs` ended the turn (`turn_completed{failure:"interrupted"}`) with no activation |
| `provider error: authentication failed: no API key configured` | the sandbox got no credential: check `--config-from` points at the directory holding `.shadow.local/shadow.toml` |
| `run failed: [Errno ...]` | the sandbox setup itself failed (filesystem, permissions) |

---

## grading.json

Written by the grader into the run directory (a sibling of `outputs/`):

```json
{
  "expectations": [
    { "text": "Every field is non-empty", "passed": true,
      "evidence": "field_info.json shows 12/12 fields with a value" }
  ],
  "summary": { "passed": 1, "failed": 0, "total": 1, "pass_rate": 1.0 },
  "execution_metrics": {
    "tool_calls": { "read": 3, "write": 1, "bash": 4 },
    "total_tool_calls": 8, "total_steps": 4, "errors_encountered": 0,
    "output_chars": 4096
  },
  "timing": { "total_duration_seconds": 61.0 },
  "claims": [
    { "claim": "12 fields were filled", "type": "factual",
      "verified": true, "evidence": "counted in field_info.json" }
  ],
  "user_notes_summary": { "uncertainties": [], "needs_review": [], "workarounds": [] },
  "eval_feedback": { "suggestions": [], "overall": "no issues" }
}
```

`text` / `passed` / `evidence` are the exact keys the viewer and aggregator
read. `name` / `met` / `details` do not work.

---

## timing.json

Written into the run directory when a subagent finishes. In shadow the
numbers come from the session event stream rather than a task notification:

- one `subagent_usage` event per delegation carries `completion_tokens`,
  `prompt_cache_hit_tokens`, `prompt_cache_miss_tokens`, `rounds`,
  `duration_ms`
- `turn_completed.usage` carries the parent turn's totals

```json
{
  "total_tokens": 84852,
  "duration_ms": 23332,
  "total_duration_seconds": 23.3,
  "tool_calls": 8,
  "rounds": 3
}
```

Read them from the session JSONL (`~/.shadow/sessions/<id>.jsonl`) or from a
`shadow run --json` report's `events` array. They are on disk; nothing has to
be captured in flight the way the Claude Code version had to.

---

## benchmark.json

Written by `scripts/aggregate_benchmark.py` into the iteration directory.

```json
{
  "metadata": {
    "skill_name": "pdf-forms",
    "skill_path": "/path/to/pdf-forms",
    "timestamp": "2026-10-25T10:30:00Z",
    "evals_run": [1, 2, 3],
    "runs_per_configuration": 3
  },
  "runs": [
    {
      "eval_id": 1,
      "configuration": "with_skill",
      "run_number": 1,
      "result": {
        "pass_rate": 0.85, "passed": 6, "failed": 1, "total": 7,
        "time_seconds": 42.5, "tokens": 3800, "tool_calls": 18, "errors": 0
      },
      "expectations": [ { "text": "...", "passed": true, "evidence": "..." } ],
      "notes": []
    }
  ],
  "run_summary": {
    "with_skill": {
      "pass_rate":    { "mean": 0.85, "stddev": 0.05, "min": 0.80, "max": 0.90 },
      "time_seconds": { "mean": 45.0, "stddev": 12.0, "min": 32.0, "max": 58.0 },
      "tokens":       { "mean": 3800, "stddev": 400,  "min": 3200, "max": 4100 }
    },
    "without_skill": { "...": "same shape" },
    "delta": { "pass_rate": "+0.50", "time_seconds": "+13.0", "tokens": "+1700" }
  },
  "notes": []
}
```

`configuration` must be one of `with_skill` / `without_skill` / `old_skill` /
`new_skill` — the viewer colours by that string. Metrics live under
`result.*`, never at the top level of a run.

---

## feedback.json

Written by the eval viewer when the operator submits:

```json
{
  "reviews": [
    { "run_id": "eval-0-with_skill-run-1", "feedback": "axis labels are missing",
      "timestamp": "2026-10-25T11:00:00Z" }
  ],
  "status": "complete"
}
```

Empty `feedback` means the operator thought it was fine. Focus revisions on
the runs carrying actual complaints.

---

## comparison.json / analysis.json

Blind comparison and its post-hoc analysis. Both shapes live in
`agents/comparator.md` and `agents/analyzer.md` beside their instructions —
they are read only by those agents, so they are documented where they are
used rather than duplicated here.
