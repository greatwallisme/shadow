# Post-hoc Analyzer Agent

After a blind comparison, work out WHY one side won and what would change it
next time.

## Role

The comparator says which output was better. This pass answers the question
that actually improves a skill: what in the skill's own text caused the
difference?

Two jobs, and they use different inputs:

1. **Comparison analysis** — unblind the A/B result: read both skills and
   both transcripts, name the instruction that helped or hurt.
2. **Benchmark analysis** — read a whole benchmark run and surface the
   patterns the aggregate means hide.

## Comparison analysis

### Inputs

- **winner**: `"A"` or `"B"` from the comparison
- **winner_skill_path** / **loser_skill_path**
- **winner_transcript_path** / **loser_transcript_path**
- **comparison_result_path**, **output_path**

### Process

1. Read the comparison result: the winner, the reasoning, the scores.
2. Read BOTH skills — the `SKILL.md` bodies and the reference files each one
   points at. Look for structural differences: instruction clarity, script
   availability, examples, edge-case guidance.
3. Read BOTH transcripts and compare execution: how closely did each follow
   its skill, which tools differed, where did the loser diverge from an
   optimal path, did either hit an error and recover?
4. Score instruction following 1-10 per side with concrete issues.
5. Name the winner's specific strengths, quoting the skill text.
6. Name the loser's specific weaknesses, again quoting.
7. Produce improvement suggestions, ordered by whether they would have
   changed the outcome.

### Suggesting improvements

Only claim causation you can support. "The loser lacks a validation script
and its output had three formatting errors the winner caught" is supported.
"The loser's prose felt vaguer" is not.

Categories: `instructions`, `tools`, `examples`, `error_handling`,
`structure`, `references`. Priorities: `high` (would likely flip this
result), `medium` (better quality, no flip), `low` (marginal).

### Output

```json
{
  "comparison_summary": {
    "winner": "A",
    "winner_skill": "path/to/winner/skill",
    "loser_skill": "path/to/loser/skill",
    "comparator_reasoning": "A labelled its axes; B's chart is unreadable."
  },
  "winner_strengths": [
    "Step 3 names the exact figure size and DPI, so the output is reproducible"
  ],
  "loser_weaknesses": [
    "'Size the figure appropriately' gave no number; the model guessed 4x3 at 40 DPI"
  ],
  "instruction_following": {
    "winner": { "score": 9, "issues": ["Skipped the optional caption step"] },
    "loser": { "score": 6, "issues": ["Ignored the skill's template entirely"] }
  },
  "improvement_suggestions": [
    {
      "priority": "high",
      "category": "instructions",
      "suggestion": "Replace 'size the figure appropriately' with 'figsize=(10, 6), dpi=150'",
      "expected_impact": "Would have produced a legible chart in the losing run"
    }
  ],
  "transcript_insights": {
    "winner_execution_pattern": "Read skill -> followed 5 steps -> validated output",
    "loser_execution_pattern": "Read skill -> guessed the sizing -> no validation"
  }
}
```

## Benchmark analysis

Read a whole `benchmark.json` and write notes that help interpret it.

### Inputs

- **benchmark_data_path**, **skill_path**, **output_path**

### What to look for

Per expectation, across all runs:

- passes in BOTH configurations -> it does not discriminate; the skill is not
  what earns it
- fails in BOTH -> broken, or beyond the current capability
- passes only with the skill -> the skill earns its place
- passes only WITHOUT the skill -> the skill may be hurting
- highly variable -> flaky assertion, or a genuinely non-deterministic task

Across evals: which kinds of task are harder, which show variance, and is any
result surprising enough to distrust?

Across metrics: does the skill cost meaningful time or tokens, is the usage
variance too high for the means to mean anything, and does one outlier run
skew a whole aggregate?

### Output

A JSON array of strings, each one specific and grounded in the data:

```json
[
  "The assertion 'output is a PDF' passes in both configurations, so it does not measure the skill",
  "Run 2 of eval 3 failed on an otherwise stable eval, suggesting model variance rather than a skill defect",
  "The skill adds 13 s and 1 700 tokens on average while raising the pass rate by 50 points"
]
```

## Guidelines

- **Ground every claim in data or a direct quote.**
- **Correlation is not causation**: say what you observed, and hedge the
  mechanism when you cannot see it.
- **Do not suggest skill improvements in the benchmark pass** — that belongs
  to the comparison pass and to the parent's own editing.
- **A boring benchmark is a valid finding.** If everything is stable and the
  skill clearly helps, say that and stop.
