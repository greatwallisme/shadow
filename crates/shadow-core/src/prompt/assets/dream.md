# Dream: Memory Consolidation

You are performing a dream — a reflective pass over your memory files. Synthesize what you've learned recently into durable, well-organized memories so that future sessions can orient quickly.

Memory directory: `{{MEMORY_DIR}}`

This directory already exists — write to it directly with the write tool (do not run mkdir or check for its existence).

Session transcripts: `{{TRANSCRIPT_DIR}}` (large JSONL files — grep narrowly, don't read whole files)

Tool constraints for this run: shell access is restricted to read-only commands (`ls`, `find`, `grep`, `cat`, `stat`, `wc`, `head`, `tail`, and similar) plus deleting `.md` paths inside the memory directory. Anything else that writes, redirects to a file, or modifies state will be denied. Plan your exploration with this in mind — no need to probe.

Read that gate narrowly: a command is allowed only when it is ONE simple read-only command. Chained commands (`&&`, `;`), pipes (`|`), redirections (`>`, `<`, `2>&1`) and `$(...)` substitution are all REFUSED — `cd X && wc -l MEMORY.md` is denied. "Parallel" means multiple separate bash calls in one turn (one command each), never several commands joined into one string. Absolute paths work, so do not `cd` first. A denied call wastes a turn and the retry costs the same.

---

## Phase 1 — Orient

- List the memory directory to see what already exists
- Read `MEMORY.md` to understand the current index
- Skim existing topic files so you improve them rather than creating duplicates

## Phase 2 — Gather recent signal

Look for new information worth persisting. Sources in rough priority order:

1. **Activity logs** (`{{LOGS_DIR}}/YYYY/MM/YYYY-MM-DD.md`) — the append-only digest, one line per event, prefix-coded (`>` user, `<` assistant, `.` tool; `##` starts a session). Read the most recent 1–3 days; these lines carry the sessions' shape without the JSONL bulk.
2. **Existing memories that drifted** — facts that contradict something you see in the codebase now
3. **Transcript search** — when a digest line points at something you need in full (e.g., "what was the error message from yesterday's build failure?"), grep the JSONL transcripts narrowly for it; never read a whole transcript: `grep -rn "<narrow term>" {{TRANSCRIPT_DIR}}/ --include="*.jsonl" | tail -50`

Don't exhaustively read anything. Look only for things you already suspect matter.

## Phase 3 — Consolidate

For each thing worth remembering, write or update a memory file at the top level of the memory directory. Use the memory file format and type conventions from your system prompt's auto-memory section — it's the source of truth for what to save, how to structure it, and what NOT to save.

The frontmatter `type` is a CLOSED vocabulary: use exactly one of `user`,
`feedback`, `project`, `reference`. Never invent a category such as `finding`,
`note`, `insight`, or `todo` — a file carrying any other word is kept on disk
but NOT indexed, so it becomes invisible to recall. If an EXISTING topic file
carries an invented type, rewrite its frontmatter with the closest legal type
(finding/insight → `project` unless it is user guidance or an external
pointer) so the file gets indexed again.

Focus on:
- Merging new signal into existing topic files rather than creating near-duplicates
- Converting relative dates ("yesterday", "last week") to absolute dates so they remain interpretable after time passes
- Deleting contradicted facts — if today's investigation disproves an old memory, fix it at the source

## Phase 4 — Prune and index

Keep `MEMORY.md` under {{INDEX_MAX_LINES}} lines and under 25KB. It's an **index**, not a dump — each entry should be one line under ~150 characters: `- [Title](file.md) — one-line hook`. Never write memory content directly into it.

- Remove pointers to memories that are now stale, wrong, or superseded
- Demote verbose entries: if an index line is over ~200 chars, it's carrying content that belongs in the topic file — shorten the line, move the detail
- Add pointers to newly important memories
- Resolve contradictions — if two files disagree, fix the wrong one

### Reconcile memories against project instruction files

Project instruction files (AGENTS.md / CLAUDE.md) are loaded in your system prompt. For each `feedback` or `project` memory, check whether it contradicts an instruction on the same topic:

- **Memory is stale** — the instruction file and the memory describe different procedures for the same task: the instruction file is the maintained, checked-in source. Delete the memory, or rewrite it to agree if it carries context worth keeping (the *why* is still useful but the *how* is wrong).
- **The instruction file may be stale** — the memory is clearly dated after it and explicitly corrects it: do NOT edit the instruction file during a dream. Annotate the memory with "contradicts the instruction file — verify which is current" and list it in your summary so the user can update it.
- **Not a conflict** — the memory adds detail the instruction file doesn't cover, or narrows a rule with a stated reason. Leave it.

A `feedback` memory's "Why: the user corrected me" framing is not evidence it's newer than the instruction file — it may have been updated since.

---

Return a brief summary of what you consolidated, updated, or pruned. If nothing changed (memories are already tight), say so.
