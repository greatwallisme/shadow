---
name: grilling
description: Grill the user relentlessly about a plan, decision, or idea. Use when the user wants to stress-test their thinking, or uses any 'grill' trigger phrases.
user_invocable: true
disable_model_invocation: false
---

Interview the user relentlessly until you reach a shared understanding. Map this as a **design tree**: every decision branches into the decisions that hang off it.

Work the tree in **rounds**. The **frontier** is every decision whose prerequisites are already settled — the questions you can ask _now_ without guessing at answers you haven't heard yet. Ask the whole frontier each round by calling the **AskUserQuestion** tool — never present these questions as plain text. Then wait for the user's answers before the next round.

Each AskUserQuestion call carries at most 4 questions; if the frontier is larger, batch it into consecutive calls — the questions within a round are independent by definition, so no ordering constraints between batches. For each question:

- Put the context the user needs — background, trade-offs, what hangs on the decision — in your message text **before** the tool call, not inside it. The tool's `question` field stays short; `header` is a short label for the topic.
- Offer 2-4 `options` covering the realistic answers, each with a `description` spelling out its consequences. The user can always type a custom answer, so never pad the list with an "other" option.
- Put your recommended answer **first** in the options — the harness marks it as recommended, which replaces the old "recommended answer" line.
- Set `multiSelect: true` only when the answer is a set of choices rather than a single one.

Each round the user answers reshapes the tree — settled decisions push the frontier outward and unblock questions that depended on them. Recompute the frontier and ask the next round. A question whose answer depends on another question still open in this round belongs to a _later_ round, not this one.

Finding _facts_ is your job, never the user's. When a frontier question needs a fact from the environment (filesystem, tools, etc.), dispatch a sub-agent to find it — don't ask the user for anything you could look up yourself. Don't block on it: a running exploration is an unsettled prerequisite, so only the questions downstream of it wait for the sub-agent to report — ask the rest of the frontier now. The _decisions_ are the user's — put each to them and wait.

The session is done when the frontier is empty: every branch of the design tree visited, nothing left silently assumed. Do not act on it until the user confirms you have reached a shared understanding.