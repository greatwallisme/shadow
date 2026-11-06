// shadow Web UI — renderer (model → DOM, keyed reconciliation).
//
// The renderer never invents state: it walks the model's turn/block list and
// makes the DOM match it, by key. A block's `data-block-id` is its identity,
// so a frame that only grows a text string patches `textContent` instead of
// rebuilding nodes, and a trim removes whole turn sections rather than
// guessing from node counts.
//
// Two behaviours here are the point of Phase 2:
//
// 1. **Streaming cost is per frame, not per delta.** `schedule()` batches into
//    one animation frame; the old renderer wrote to the DOM (and read
//    `scrollHeight`, forcing a synchronous layout) once per token.
// 2. **Scroll follows only while the reader is at the bottom.** Once the
//    reader scrolls up, growing content must not yank the viewport back
//    (measured before the change: scrollTop went 0 → 2608 unprompted).
(function (global) {
  "use strict";

  // UI wording goes through the language table. The fallback keeps the module
  // usable in isolation (a unit probe that loads only this file): the key is
  // shown, which is exactly what a missing translation does.
  function t(key, params) {
    if (global.ShadowI18nText && typeof global.ShadowI18nText.t === "function") {
      return global.ShadowI18nText.t(key, params);
    }
    return key;
  }

  // Index of the last turn that carries at least one block worth showing.
  function lastNonEmpty(turns) {
    for (var i = turns.length - 1; i >= 0; i -= 1) {
      if (turns[i].blocks.length > 0) {
        return i;
      }
    }
    return -1;
  }

  // The collapsed reasoning summary (design spec §3.8): the first non-empty
  // line of the LAST completed paragraph, so a streaming block's summary only
  // advances when a paragraph finishes instead of jittering per character.
  function summarize(text) {
    if (!text) {
      return "";
    }
    var paragraphs = String(text).split(/\r?\n(?:[\t ]*\r?\n)+/);
    for (var i = paragraphs.length - 1; i >= 0; i -= 1) {
      var lines = paragraphs[i].split(/\r?\n/);
      for (var j = 0; j < lines.length; j += 1) {
        var line = lines[j].replace(/\*\*/g, "").trim();
        if (line !== "") {
          return line;
        }
      }
    }
    return "";
  }

  // Time/number/percent go through the language table when it is loaded, so a
  // English page reads "2:14:07 PM" and a Chinese one "14:07:07" rather than
  // one hand-built `MM:SS` string for both.
  function fmtNumber(value) {
    if (global.ShadowI18nText && typeof global.ShadowI18nText.formatNumber === "function") {
      return global.ShadowI18nText.formatNumber(value);
    }
    return String(value);
  }

  function fmtPercent(ratio) {
    if (global.ShadowI18nText && typeof global.ShadowI18nText.formatPercent === "function") {
      return global.ShadowI18nText.formatPercent(ratio);
    }
    return Math.round(ratio * 100) + "%";
  }

  function formatClock(millis) {
    if (global.ShadowI18nText && typeof global.ShadowI18nText.formatTime === "function") {
      return global.ShadowI18nText.formatTime(millis);
    }
    return new Date(millis).toTimeString().slice(0, 8);
  }

  function formatDuration(ms) {
    if (typeof ms !== "number") {
      return "";
    }
    if (ms < 1000) {
      return ms + "ms";
    }
    return (Math.round(ms / 100) / 10) + "s";
  }

  // One-line argument summary for a tool block. The raw JSON stays in the
  // expanded body (design spec §3.9 forbids it in the collapsed row): a
  // `write` call's arguments can carry a whole file.
  // The `task` projection (TUI parity): the card names the agent and says
  // whether the delegation is detached, never the JSON arguments. The prompt
  // is instruction text the model wrote for its child — it is not operator
  // content, and dumping it into the timeline is exactly the noise the TUI's
  // `task` card deliberately avoids.
  function taskSummary(args) {
    if (args === null || typeof args !== "object") {
      return "";
    }
    // The tool schema calls `description` "the delegation's display identity":
    // that is what the card shows, exactly like the TUI's row label. The agent
    // name follows (the same value is often the description's source), and a
    // detached call says so — the one fact the reader must not miss, because a
    // background child produces no other visible trace on the timeline.
    var parts = [];
    if (typeof args.description === "string" && args.description !== "") {
      parts.push(args.description);
    }
    if (typeof args.agent === "string" && args.agent !== "") {
      parts.push(args.agent);
    }
    if (parts.length === 0) {
      parts.push("task");
    }
    if (args.background === true) {
      parts.push(t("task.background"));
    }
    return parts.join(" · ");
  }

  function toolSummary(block) {
    var data = block.data;
    var args = data.arguments;
    if (data.toolName === "task") {
      return taskSummary(args);
    }
    if (data.toolName === "bash" && args && typeof args.command === "string") {
      return args.command;
    }
    if (data.toolName === "read" && args && typeof args.path === "string") {
      return args.path;
    }
    if ((data.toolName === "edit" || data.toolName === "write") && args && typeof args.path === "string") {
      return args.path;
    }
    if (data.toolName === "grep" && args && typeof args.pattern === "string") {
      return args.pattern;
    }
    if (args === undefined || args === null) {
      return "";
    }
    var json;
    try {
      json = JSON.stringify(args);
    } catch (err) {
      return "";
    }
    return json.length > 120 ? json.slice(0, 120) + "…" : json;
  }

  // Tool family → badge class and label. Unknown tools fall through to their
  // own name, so a new tool is visible without a renderer change.
  function toolFamily(name) {
    switch (name) {
      case "bash":
        return { cls: "bash", label: "bash" };
      case "read":
      case "ls":
      case "stat":
      case "grep":
      case "glob":
        return { cls: "read", label: name };
      case "edit":
      case "write":
      case "apply_patch":
        return { cls: "edit", label: name };
      case "task":
        return { cls: "task", label: "task" };
      default:
        return { cls: "other", label: name || "tool" };
    }
  }

  function statusLabel(block) {
    var data = block.data;
    switch (data.status) {
      case "ok":
        return {
          cls: "ok",
          text: t("tool.ok") + (data.durationMs ? " · " + formatDuration(data.durationMs) : "")
        };
      case "failed":
        return { cls: "fail", text: t("tool.failed") };
      case "interrupted":
        return { cls: "interrupted", text: t("tool.interrupted") };
      default:
        return { cls: "run", text: t("tool.running") };
    }
  }

  function create(options) {
    var opts = options || {};
    var transcript = document.getElementById("transcript");
    var railEl = document.getElementById("turn-rail");
    var emptyStateId = "empty-state";

    // Whether the STORE has pages older than what this client loaded. The
    // renderer cannot know (it never talks to the server); the app sets it.
    var earlierAvailable = false;
    // How many turns one click on the folded head reveals.
    var EARLIER_STEP = 30;

    // Scroll intent: true while the reader is at the bottom. Set false the
    // moment the reader scrolls up, so growth stops following.
    var follow = true;
    var FOLLOW_SLACK_PX = 40;

    var scheduled = false;
    var pendingModel = null;
    // The model last drawn; the scroll handler (which has no other handle on
    // the timeline) uses it to map viewport position back to a turn.
    var drawnModel = null;
    // A turn the reader located: the tier would fold it (it is settled), but
    // folding it back would hide the very card the locate scrolled to, so the
    // override survives reconciliation until another locate.
    var expandedTurnId = null;
    // Turns the READER opened by hand. A tier decides the DEFAULT fold for
    // each turn; this set is the reader's override and outlives tier switches
    // (an explicit choice beats a presentation default).
    var expandedTurns = {};
    // The session the overrides above belong to. Turn ids restart at `turn-1`
    // in every fresh conversation (the agent's counter resets with it), so an
    // override left over from the session the reader just left would
    // force-open or force-close the SAME id in the next one.
    var drawnSession = null;
    // The presentation tier and the fold timing. Neither changes the DOM
    // structure: they change which turns `data-fold` marks, and reconciliation
    // writes that attribute on the existing sections.
    var densityMode = "standard";
    var foldTiming = "completion";

    // Whether a turn folds under the current tier. `verbose` folds nothing;
    // `standard` keeps the newest turn open; `detailed` keeps the last three;
    // `compact` folds all. The newest turn is also held open under
    // `next_input`, which is the whole difference between the two timings.
    function tierFolds(index, total) {
      if (index === total - 1 && foldTiming === "next_input") {
        return false;
      }
      switch (densityMode) {
        case "compact":
          return true;
        case "standard":
          return index < total - 1;
        case "detailed":
          return index < total - 3;
        case "verbose":
          return false;
        default:
          return index < total - 1;
      }
    }

    // A folded turn must still say what it did: the old head printed only
    // "回合 N · HH:MM:SS" and the fold hid everything else, which reads as an
    // empty turn. The summary is the first assistant sentence, else the step
    // count, else an explicit "empty turn" — never a blank.
    function turnSummary(turn) {
      var blocks = turn.blocks;
      for (var i = 0; i < blocks.length; i += 1) {
        if (blocks[i].kind === "assistant") {
          var text = String(blocks[i].data.text || "").replace(/\s+/g, " ").trim();
          if (text !== "") {
            return text.length > 80 ? text.slice(0, 80) + "…" : text;
          }
        }
      }
      var tools = 0;
      for (var j = 0; j < blocks.length; j += 1) {
        if (blocks[j].kind === "tool" || blocks[j].kind === "subagent") {
          tools += 1;
        }
      }
      if (tools > 0) {
        return t("turn.steps", { count: tools });
      }
      return t("turn.empty");
    }

    function isAtBottom() {
      var distance = transcript.scrollHeight - transcript.scrollTop - transcript.clientHeight;
      return distance <= FOLLOW_SLACK_PX;
    }

    // Removes the Phase 0 empty state the first time real content exists.
    function clearEmpty() {
      var hint = document.getElementById(emptyStateId);
      if (hint && hint.parentNode === transcript) {
        transcript.removeChild(hint);
      }
    }

    // A user message is a bubble plus a meta line under it (design spec §3.4:
    // `HH:MM · 你`). The meta is a SIBLING, so the bubble keeps its own text
    // write on every patch and the meta never pollutes the copyable prompt.
    function buildUser(block) {
      var row = document.createElement("div");
      row.className = "user-row";
      var bubble = document.createElement("div");
      bubble.className = "event user";
      bubble.textContent = block.data.text || "";
      var meta = document.createElement("div");
      meta.className = "user-meta";
      row.appendChild(bubble);
      row.appendChild(meta);
      return row;
    }

    // `HH:MM · 你`. The clock is the block's own timestamp when it has one (a
    // replayed prompt carries the event's `ts`); a live prompt without one
    // shows only the speaker rather than a fabricated time.
    function userMetaText(block) {
      var who = t("turn.you");
      if (typeof block.data.at === "number") {
        return formatClock(block.data.at) + " · " + who;
      }
      return who;
    }

    // Assistant text is markdown. The renderer is a separate asset so its
    // security rules (no HTML interpretation, protocol allow-list) live in one
    // auditable place; this function only mounts its output.
    function buildAssistant(block) {
      var holder = document.createElement("div");
      holder.className = "event assistant markdown";
      mountMarkdown(holder, block.data.text);
      return holder;
    }

    // Mounts the rendered markdown, remembering the source that produced it so
    // an unchanged streaming frame does not re-parse the whole document.
    function mountMarkdown(holder, text) {
      var source = text || "";
      holder.setAttribute("data-md-source", source);
      holder.textContent = "";
      if (global.ShadowMarkdown === undefined) {
        // The markdown asset always ships with the page; this arm exists so a
        // missing asset degrades to readable text instead of a blank block.
        holder.textContent = source;
        return;
      }
      var rendered = global.ShadowMarkdown.render(source);
      while (rendered.firstChild) {
        holder.appendChild(rendered.firstChild);
      }
    }

    // Reasoning collapses to one summary line; the body is reachable but not
    // in the way. Phase 4 adds the shimmer.
    function buildReasoning(block) {
      var root = document.createElement("div");
      root.className = "reasoning";
      root.setAttribute("data-open", "false");
      var head = document.createElement("div");
      head.className = "reasoning-head";
      head.setAttribute("role", "button");
      head.setAttribute("tabindex", "0");
      // The chevron is an empty span the stylesheet draws. The source font has
      // no U+25B8 glyph (measured), so a typed glyph would be a tofu box.
      var chev = document.createElement("span");
      chev.className = "chev";
      chev.setAttribute("aria-hidden", "true");
      var who = document.createElement("span");
      who.className = "who";
      who.textContent = t("reasoning.who");
      var sum = document.createElement("span");
      sum.className = "sum";
      head.appendChild(chev);
      head.appendChild(who);
      head.appendChild(sum);
      var body = document.createElement("div");
      body.className = "reasoning-body";
      root.appendChild(head);
      root.appendChild(body);
      function toggle() {
        root.setAttribute("data-open", root.getAttribute("data-open") === "true" ? "false" : "true");
        // `data-touched` is what makes the reader's choice beat the tier's
        // default (verbose opens reasoning by default, not against the reader).
        root.setAttribute("data-touched", "true");
      }
      head.addEventListener("click", toggle);
      head.addEventListener("keydown", function (ev) {
        if (ev.key === "Enter" || ev.key === " ") {
          ev.preventDefault();
          toggle();
        }
      });
      return root;
    }

    // A tool row is one line plus an expandable body; the arguments are shown
    // only when expanded (design spec §3.9).
    //
    // The body is TWO nodes: a `<pre>` holding text, and a sibling button. A
    // button inside a `pre` would sit in the middle of the text run and, being
    // an element child, would be replaced by the next `textContent` write.
    function buildTool(block) {
      var family = toolFamily(block.data.toolName);
      var root = document.createElement("div");
      root.className = "tool-card running";
      var head = document.createElement("div");
      head.className = "tool-card-head";
      var badge = document.createElement("span");
      badge.className = "tool-badge " + family.cls;
      badge.textContent = family.label;
      var summary = document.createElement("span");
      summary.className = "tool-card-summary";
      var status = document.createElement("span");
      status.className = "tool-card-status";
      head.appendChild(badge);
      head.appendChild(summary);
      head.appendChild(status);
      var wrap = document.createElement("div");
      wrap.className = "tool-card-body";
      var body = document.createElement("pre");
      body.className = "tool-card-result";
      wrap.appendChild(body);
      // Three states, not a boolean: `auto` lets the tier decide (detailed and
      // verbose open a tool body by default), a click records the reader's own
      // choice and survives tier switches.
      root.setAttribute("data-open", "auto");
      head.addEventListener("click", function () {
        root.setAttribute("data-open", root.getAttribute("data-open") === "true" ? "false" : "true");
      });
      root.appendChild(head);
      root.appendChild(wrap);
      return root;
    }

    function buildNotice(block) {
      var node = document.createElement("div");
      node.className = "event " + (block.data.level || "info");
      node.textContent = block.data.text || "";
      return node;
    }

    // A subagent is one dashed row (design spec §3.11) plus, when its own
    // frames were seen, a bounded activity tail. The payload is live-only, so
    // the durable facts are the lifecycle and the usage rollup; the tail is
    // gone after a reload and the row then simply has none (a stale 0 would
    // lie). The markers mirror the TUI's `stream_face_lines` so a child reads
    // the same in both faces.
    function activityLines(data) {
      var faces = Array.isArray(data.activity) ? data.activity : [];
      var lines = [];
      for (var i = 0; i < faces.length; i += 1) {
        var face = faces[i] || {};
        var text = String(face.text || "");
        if (face.face === "text") {
          lines.push({ cls: "text", text: text });
        } else if (face.face === "reasoning") {
          lines.push({ cls: "reasoning", text: "\u273b " + text });
        } else if (face.face === "action") {
          lines.push({ cls: "action", text: "\u25cf " + text });
        } else if (face.face === "result") {
          lines.push({ cls: "result", text: "\u23bf " + text });
        } else if (face.face === "failure") {
          lines.push({ cls: "failure", text: text });
        }
      }
      return lines;
    }

    function subagentMeta(data) {
      var parts = [t("subagent.who")];
      var usage = data.usage;
      if (usage && typeof usage.rounds === "number") {
        parts.push(t("subagent.rounds", { count: usage.rounds }));
      }
      if (usage && typeof usage.durationMs === "number" && usage.durationMs > 0) {
        parts.push(t("subagent.duration", { duration: formatDuration(usage.durationMs) }));
      }
      if (data.counted === true) {
        parts.push(t("subagent.files", { count: data.filesRead || 0 }));
        parts.push(t("subagent.toolCalls", { count: data.toolCalls || 0 }));
      }
      return parts.join(" · ");
    }

    function subagentStatus(data) {
      switch (data.status) {
        case "ok":
          return { cls: "ok", text: t("tool.ok") };
        case "failed":
          return { cls: "fail", text: t("tool.failed") };
        default:
          return { cls: "run", text: t("tool.running") };
      }
    }

    function buildSubagent(block) {
      var root = document.createElement("div");
      root.className = "subagent";
      var head = document.createElement("div");
      head.className = "subagent-head";
      var name = document.createElement("span");
      name.className = "subagent-name";
      var meta = document.createElement("span");
      meta.className = "subagent-meta";
      var status = document.createElement("span");
      status.className = "subagent-status";
      head.appendChild(name);
      head.appendChild(meta);
      head.appendChild(status);
      root.appendChild(head);
      // The run's own content (TUI `contract 213` parity): the child's
      // messages, actions and results. Collapsed to a tail so a long child
      // cannot push the parent timeline apart.
      var body = document.createElement("div");
      body.className = "subagent-body";
      body.hidden = true;
      head.addEventListener("click", function () {
        body.hidden = !body.hidden;
      });
      root.appendChild(body);
      return root;
    }

    /// Lines a tool result shows before folding (design spec §3.9).
    var TOOL_OUTPUT_LINES = 15;

    // Terminal colour codes are noise in a browser (and can even inject
    // cursor-control sequences into a text node's rendering).
    function stripAnsi(text) {
      // eslint-disable-next-line no-control-regex
      return String(text || "").replace(/\u001b\[[0-9;?]*[A-Za-z]/g, "");
    }

    /// Fills a tool body wrapper: the `<pre>` gets the last
    /// `TOOL_OUTPUT_LINES` lines, and a sibling button names the full count.
    function fillToolBody(wrapper, text) {
      var pre = wrapper.querySelector(".tool-card-result");
      var existing = wrapper.querySelector(".tool-card-more");
      if (existing) {
        existing.remove();
      }
      pre.textContent = "";
      if (text === "") {
        return;
      }
      var lines = text.split("\n");
      var truncated = lines.length > TOOL_OUTPUT_LINES;
      pre.textContent = truncated
        ? lines.slice(lines.length - TOOL_OUTPUT_LINES).join("\n")
        : text;
      if (!truncated) {
        return;
      }
      var more = document.createElement("button");
      more.type = "button";
      more.className = "tool-card-more";
      more.textContent = t("tool.moreLines", { count: lines.length });
      more.addEventListener("click", function () {
        pre.textContent = text;
        more.remove();
      });
      wrapper.appendChild(more);
    }

    // Patches one block's node from its data. Only the fields this block kind
    // uses are touched, so a text-only frame never rewrites a tool card.
    function patch(node, block) {
      switch (block.kind) {
        case "user": {
          var bubble = node.querySelector(".event.user");
          if (bubble && bubble.textContent !== block.data.text) {
            bubble.textContent = block.data.text || "";
          }
          var metaNode = node.querySelector(".user-meta");
          var metaText = userMetaText(block);
          if (metaNode && metaNode.textContent !== metaText) {
            metaNode.textContent = metaText;
          }
          return;
        }
        case "assistant": {
          // Compare against the SOURCE, not `textContent`: the DOM text of a
          // rendered document does not equal its markdown, so a textContent
          // compare would re-parse on every frame.
          var next = block.data.text || "";
          if (node.getAttribute("data-md-source") !== next) {
            mountMarkdown(node, next);
          }
          return;
        }
        case "notice":
        case "error":
          if (node.textContent !== block.data.text) {
            node.textContent = block.data.text || "";
          }
          return;
        case "reasoning": {
          // `open` is the streaming flag the model sets on the growing block;
          // it is mirrored as an attribute because the shimmer is CSS, and a
          // class/attribute switch is what lets it stop without a re-render.
          var streaming = block.data.open === true ? "true" : "false";
          if (node.getAttribute("data-streaming") !== streaming) {
            node.setAttribute("data-streaming", streaming);
          }
          var sum = node.querySelector(".sum");
          var next = summarize(block.data.text);
          if (sum && sum.textContent !== next) {
            sum.textContent = next;
          }
          var rbody = node.querySelector(".reasoning-body");
          if (rbody && rbody.textContent !== (block.data.text || "")) {
            rbody.textContent = block.data.text || "";
          }
          return;
        }
        case "tool": {
          var label = statusLabel(block);
          var statusNode = node.querySelector(".tool-card-status");
          if (statusNode) {
            var text = label.text;
            if (statusNode.textContent !== text) {
              statusNode.textContent = text;
            }
            var cls = "tool-card-status " + label.cls;
            if (statusNode.className !== cls) {
              statusNode.className = cls;
            }
          }
          var summaryNode = node.querySelector(".tool-card-summary");
          var summaryText = toolSummary(block);
          if (summaryNode && summaryNode.textContent !== summaryText) {
            summaryNode.textContent = summaryText;
          }
          var rootCls = block.data.status === "running" ? "tool-card running" : "tool-card";
          if (node.className !== rootCls) {
            node.className = rootCls;
          }
          var wrapper = node.querySelector(".tool-card-body");
          if (wrapper) {
            // Re-fill only when the result changed: a re-render would collapse
            // an expanded body back to 15 lines while the reader is reading it.
            var rows = block.data.resultRows;
            var wanted = stripAnsi(Array.isArray(rows) ? rows.join("\n") : "");
            if (wrapper.getAttribute("data-full-text") !== wanted) {
              wrapper.setAttribute("data-full-text", wanted);
              fillToolBody(wrapper, wanted);
            }
          }
          return;
        }
        case "subagent": {
          var sname = node.querySelector(".subagent-name");
          if (sname && sname.textContent !== (block.data.agentName || "")) {
            sname.textContent = block.data.agentName || "";
          }
          var smeta = node.querySelector(".subagent-meta");
          var metaText = subagentMeta(block.data);
          if (smeta && smeta.textContent !== metaText) {
            smeta.textContent = metaText;
          }
          var status = subagentStatus(block.data);
          var snode = node.querySelector(".subagent-status");
          if (snode) {
            if (snode.textContent !== status.text) {
              snode.textContent = status.text;
            }
            var scls = "subagent-status " + status.cls;
            if (snode.className !== scls) {
              snode.className = scls;
            }
          }
          if (node.getAttribute("data-status") !== block.data.status) {
            node.setAttribute("data-status", block.data.status || "running");
          }
          var lines = activityLines(block.data);
          var body = node.querySelector(".subagent-body");
          if (body !== null) {
            // Rebuilt only when the tail actually changed: this runs on every
            // frame of a live child, and an unconditional rebuild would throw
            // away the reader's scroll position inside the body.
            var stamp = String(lines.length) + ":" + (lines.length === 0
              ? ""
              : lines[lines.length - 1].text + ":" + lines[lines.length - 1].cls);
            if (body.getAttribute("data-stamp") !== stamp) {
              body.setAttribute("data-stamp", stamp);
              body.textContent = "";
              for (var j = 0; j < lines.length; j += 1) {
                var line = document.createElement("div");
                line.className = "subagent-line " + lines[j].cls;
                line.textContent = lines[j].text;
                body.appendChild(line);
              }
            }
          }
          return;
        }
        default:
          return;
      }
    }

    function builderFor(kind) {
      switch (kind) {
        case "user":
          return buildUser;
        case "assistant":
          return buildAssistant;
        case "reasoning":
          return buildReasoning;
        case "tool":
          return buildTool;
        case "subagent":
          return buildSubagent;
        default:
          return buildNotice;
      }
    }

    // Ensures `container` holds one node per block, in order, keyed by
    // `data-block-id`. Nodes whose block is gone are removed; a node that
    // already exists is patched, never rebuilt (that is what keeps typing
    // smooth and the reader's expanded cards open).
    function reconcileBlocks(container, blocks) {
      var wanted = {};
      var cursor = container.firstChild;
      for (var i = 0; i < blocks.length; i += 1) {
        var block = blocks[i];
        wanted[block.id] = true;
        var node = container.querySelector('[data-block-id="' + block.id + '"]');
        if (node === null) {
          node = builderFor(block.kind)(block);
          node.setAttribute("data-block-id", block.id);
          container.insertBefore(node, cursor);
        } else if (node !== cursor) {
          // Order changed (a turn re-ordered by a late frame): move it.
          container.insertBefore(node, cursor);
        }
        patch(node, block);
        cursor = node.nextSibling;
      }
      // Anything left after the walk has no block anymore.
      while (cursor !== null) {
        var next = cursor.nextSibling;
        if (cursor.nodeType === 1 && cursor.hasAttribute("data-block-id")) {
          container.removeChild(cursor);
        }
        cursor = next;
      }
    }

    // Ensures the transcript holds one section per visible turn, in order.
    // The turn head: a BUTTON, not a caption (design spec §3.3). It carries
    // the chevron, `回合 N · HH:MM:SS`, and — while it is folded — a summary of
    // what the turn did. Clicking toggles THIS turn; the tier supplies the
    // default and the reader's click overrides it for the session.
    function buildTurnHead(turn, ordinal) {
      var head = document.createElement("button");
      head.type = "button";
      head.className = "turn-head";
      head.setAttribute("aria-expanded", "true");
      var chev = document.createElement("span");
      chev.className = "chev";
      chev.setAttribute("aria-hidden", "true");
      var label = document.createElement("span");
      label.className = "turn-label";
      label.textContent = t("turn.label", { n: ordinal });
      var time = document.createElement("span");
      time.className = "turn-time";
      time.textContent = formatClock(turn.startedAt);
      var summary = document.createElement("span");
      summary.className = "turn-summary";
      head.appendChild(chev);
      head.appendChild(label);
      head.appendChild(time);
      head.appendChild(summary);
      head.addEventListener("click", function () {
        // A RUNNING turn cannot fold (the tier rules force its body visible),
        // so a click here has nothing to toggle. Recording an override anyway
        // would make the turn snap shut the moment it settles — a click with
        // no visible effect followed by a surprise collapse.
        var section = head.parentNode;
        if (section === null || section.getAttribute("data-state") === "running") {
          return;
        }
        // Toggle against what is ON SCREEN, not against the override map: a
        // turn the tier left open has no override yet, and treating "absent"
        // as "closed" made the first click a no-op (the head of the newest
        // turn could never be folded).
        var folded = section.getAttribute("data-fold") === "true";
        expandedTurns[turn.id] = folded;
        if (drawnModel !== null) {
          schedule(drawnModel);
        }
      });
      return head;
    }

    // Copies the turn's assistant prose (never the usage pills: the reader
    // wants the answer, not the statistics).
    function copyTurnText(turn) {
      var parts = [];
      for (var i = 0; i < turn.blocks.length; i += 1) {
        var block = turn.blocks[i];
        if (block.kind === "assistant" && typeof block.data.text === "string") {
          parts.push(block.data.text);
        }
      }
      var text = parts.join("\n\n");
      var done = function () {};
      if (navigator.clipboard && typeof navigator.clipboard.writeText === "function") {
        navigator.clipboard.writeText(text).then(done, function () {});
      }
      if (typeof opts.onCopyTurn === "function") {
        opts.onCopyTurn(turn);
      }
    }

    // The turn tail: usage pills plus the two actions that have a real
    // destination. The ACTIONS are unconditional — a turn without a usage
    // report is still a turn the reader may want to copy or retry, and the old
    // shape wrapped the whole row in a usage check, so exactly those turns had
    // no actions at all.
    function buildTurnTail(turn, ordinal) {
      var usage = turn.usage !== null && typeof turn.usage === "object" ? turn.usage : null;
      var tail = document.createElement("div");
      tail.className = "turn-tail";
      if (usage !== null) {
        // `compact` shows the one number this repository is judged by; the
        // wider tiers add the token counts. That difference is what makes the
        // tiers measurable instead of four names for one look.
        if ((usage.completion > 0 || usage.prompt > 0) && densityMode !== "compact") {
          var input = document.createElement("span");
          input.className = "turn-tail-pill";
          input.setAttribute("data-kind", "usage");
          input.textContent =
            t("turn.input", { count: fmtNumber(usage.prompt) }) +
            " · " +
            t("turn.output", { count: fmtNumber(usage.completion) });
          tail.appendChild(input);
        }
        if (usage.cacheHitRate !== null) {
          var cache = document.createElement("span");
          cache.className = "turn-tail-pill";
          cache.setAttribute("data-kind", "cache");
          cache.textContent = t("turn.cacheHit", { percent: fmtPercent(usage.cacheHitRate) });
          // The rate is this repository's headline invariant (steady state
          // >= 99%), so a healthy value is highlighted and a broken one is not.
          tail.setAttribute("data-cache", Math.round(usage.cacheHitRate * 100) >= 99 ? "good" : "low");
          tail.appendChild(cache);
        }
      }
      // The action row. Copy is local; retry hands the turn back to the app
      // (the renderer owns no socket, and a retry with nowhere to go is a
      // submission that silently vanishes).
      var actions = document.createElement("span");
      actions.className = "turn-actions";
      var copy = document.createElement("button");
      copy.type = "button";
      copy.className = "turn-action";
      copy.setAttribute("data-action", "copy");
      copy.textContent = t("turn.copy");
      copy.addEventListener("click", function () {
        copyTurnText(turn);
      });
      var retry = document.createElement("button");
      retry.type = "button";
      retry.className = "turn-action";
      retry.setAttribute("data-action", "retry");
      retry.textContent = t("turn.retry");
      retry.addEventListener("click", function () {
        if (typeof opts.onRetryTurn === "function") {
          opts.onRetryTurn(turn);
        }
      });
      actions.appendChild(copy);
      actions.appendChild(retry);
      tail.appendChild(actions);
      return tail;
    }

    function reconcileTurns(windowed) {
      var wanted = {};
      var cursor = transcript.firstChild;
      // Skip the empty state while it is still mounted.
      while (cursor !== null && cursor.id === emptyStateId) {
        cursor = cursor.nextSibling;
      }
      for (var i = 0; i < windowed.turns.length; i += 1) {
        var turn = windowed.turns[i];
        var ordinal = windowed.from + i + 1;
        wanted[turn.id] = true;
        var section = transcript.querySelector('[data-turn-id="' + turn.id + '"]');
        if (section === null) {
          section = document.createElement("section");
          section.className = "turn";
          section.setAttribute("data-turn-id", turn.id);
          section.setAttribute("data-state", turn.state);
          section.appendChild(buildTurnHead(turn, ordinal));
          var body = document.createElement("div");
          body.className = "turn-body";
          section.appendChild(body);
          transcript.insertBefore(section, cursor);
        } else if (section !== cursor) {
          transcript.insertBefore(section, cursor);
        }
        var state = turn.state;
        if (section.getAttribute("data-state") !== state) {
          section.setAttribute("data-state", state);
        }
        // The fold is the TIER's decision plus the reader's override:
        //   - a running turn never folds (any tier);
        //   - the tier decides per index (see `tierFolds`);
        //   - a turn the reader opened stays open, and a turn the reader
        //     closed stays closed, across tier switches;
        //   - a located turn is force-opened (the card must be reachable).
        var override = expandedTurns[turn.id];
        var fold;
        if (state === "running") {
          fold = false;
        } else if (turn.id === expandedTurnId) {
          fold = false;
        } else if (override === true) {
          fold = false;
        } else if (override === false) {
          fold = true;
        } else {
          fold = tierFolds(i, windowed.turns.length);
        }
        var foldAttr = fold ? "true" : "false";
        if (section.getAttribute("data-fold") !== foldAttr) {
          section.setAttribute("data-fold", foldAttr);
        }
        var head = section.querySelector(".turn-head");
        if (head !== null) {
          var label = head.querySelector(".turn-label");
          var wantedLabel = t("turn.label", { n: ordinal });
          if (label !== null && label.textContent !== wantedLabel) {
            label.textContent = wantedLabel;
          }
          var expandedAttr = fold ? "false" : "true";
          if (head.getAttribute("aria-expanded") !== expandedAttr) {
            head.setAttribute("aria-expanded", expandedAttr);
          }
          // Folded turns carry a summary; an expanded one hides it (the body
          // says it all). Only the newest turn can be open under standard, so
          // the summary is what most turns are read as.
          var summaryNode = head.querySelector(".turn-summary");
          if (summaryNode !== null) {
            var summaryText = fold ? turnSummary(turn) : "";
            if (summaryNode.textContent !== summaryText) {
              summaryNode.textContent = summaryText;
            }
          }
        }
        reconcileBlocks(section.querySelector(".turn-body"), turn.blocks);
        // The tail is rebuilt rather than patched: it holds at most a few
        // pills, and replacing it cannot disturb the reader's expansion
        // state the way a keyed patch could.
        var tail = section.querySelector(".turn-tail");
        var wantedTail = buildTurnTail(turn, ordinal);
        if (tail !== null) {
          section.removeChild(tail);
        }
        if (wantedTail !== null) {
          section.appendChild(wantedTail);
        }
        cursor = section.nextSibling;
      }
      while (cursor !== null) {
        var next = cursor.nextSibling;
        if (cursor.nodeType === 1 && cursor.hasAttribute("data-turn-id")) {
          transcript.removeChild(cursor);
        }
        cursor = next;
      }
    }

    // The explicit "earlier turns" affordance: a trim must never be silent
    // (the old node-count trim dropped history with no trace).
    // The "earlier turns" affordance (design spec §5, P1-4). Two reasons the
    // head can be shown:
    //   - the local window hides turns (`hidden > 0`);
    //   - the window shows everything loaded but the STORE has more pages.
    // It is a button because both cases need an action; a label looks the
    // same and silently truncates, which is the defect this replaces.
    function reconcileFoldedHead(hidden, earlierAvailable) {
      var existing = document.getElementById("folded-head");
      if (hidden <= 0 && !earlierAvailable) {
        if (existing !== null) {
          transcript.removeChild(existing);
        }
        return;
      }
      if (existing === null) {
        var row = document.createElement("button");
        row.type = "button";
        row.id = "folded-head";
        row.className = "event info folded-head";
        row.addEventListener("click", function () {
          // Revealing turns already in memory is the renderer's own job: it
          // owns the window, so it can do that without the app's transport.
          // Only a window that is already fully open needs the store.
          if (drawnModel !== null) {
            var hiddenNow = Math.max(
              0,
              drawnModel.timeline.turns.length - drawnModel.timeline.windowTurns
            );
            if (hiddenNow > 0) {
              drawnModel.expandWindow(Math.min(EARLIER_STEP, hiddenNow));
              schedule(drawnModel);
              return;
            }
          }
          if (typeof opts.onLoadEarlier === "function") {
            opts.onLoadEarlier();
          }
        });
        transcript.insertBefore(row, transcript.firstChild);
        existing = row;
      }
      var text = hidden > 0 ? t("turn.folded", { count: hidden }) : t("turn.loadEarlier");
      if (existing.textContent !== text) {
        existing.textContent = text;
      }
    }

    // ---- turn rail (design spec §3.3) ---------------------------------
    //
    // One tick per turn. The tick marked `on` is the turn at the top of the
    // viewport — that is "where the reader is", which is what a locator has
    // to answer. `err` rides a failed turn's tick so a failure is visible
    // without scrolling through the transcript.

    function turnFailed(turn) {
      for (var i = 0; i < turn.blocks.length; i += 1) {
        if (turn.blocks[i].kind === "error") {
          return true;
        }
      }
      return false;
    }

    function currentTurnId(model) {
      var turns = model.timeline.turns;
      if (turns.length === 0) {
        return null;
      }
      // At the bottom the reader is following the newest turn, even when that
      // turn is shorter than the viewport (its top never crosses the edge).
      if (isAtBottom()) {
        return turns[turns.length - 1].id;
      }
      var box = transcript.getBoundingClientRect();
      var current = null;
      for (var i = 0; i < turns.length; i += 1) {
        var id = turns[i].id;
        var section = transcript.querySelector('[data-turn-id="' + id + '"]');
        if (section === null) {
          continue;
        }
        if (section.getBoundingClientRect().top - box.top <= 8) {
          current = id;
        }
      }
      if (current === null) {
        current = turns[0].id;
      }
      return current;
    }

    function updateRailCurrent(model) {
      if (railEl === null || model === null) {
        return;
      }
      var current = currentTurnId(model);
      var ticks = railEl.querySelectorAll(".turn-tick");
      for (var i = 0; i < ticks.length; i += 1) {
        var id = ticks[i].getAttribute("data-turn-id");
        var tokens = id === current ? "on" : "off";
        var turn = model.findTurn(id);
        if (turn !== null && turnFailed(turn)) {
          tokens += " err";
        }
        if (ticks[i].getAttribute("data-state") !== tokens) {
          ticks[i].setAttribute("data-state", tokens);
        }
      }
    }

    // The tick says "take me to that turn", which means SHOWING it: scrolling
    // to a folded turn's head would land the reader on an empty row. Opening
    // the turn is the same per-turn override a click on its head records.
    function scrollToTurn(turnId) {
      var section = transcript.querySelector('[data-turn-id="' + turnId + '"]');
      if (section === null) {
        return;
      }
      expandedTurns[turnId] = true;
      if (drawnModel !== null) {
        schedule(drawnModel);
        draw();
        section = transcript.querySelector('[data-turn-id="' + turnId + '"]');
        if (section === null) {
          return;
        }
      }
      transcript.scrollTop = section.offsetTop - transcript.offsetTop;
      if (drawnModel !== null) {
        updateRailCurrent(drawnModel);
      }
    }

    // The change card's locate affordance (design spec §3.16.3): scroll to
    // one block by id. A block can sit in a turn the window folded away, so
    // the turn is revealed first — otherwise the click would silently do
    // nothing. Returns whether the block was found; an id the model does not
    // hold must leave the viewport exactly where it was.
    var LOCATE_OFFSET_PX = 8;
    var LOCATE_MARK_MS = 1600;
    var locatedNode = null;
    var locateTimer = null;

    function markLocated(node) {
      if (locatedNode !== null && locatedNode !== node) {
        locatedNode.removeAttribute("data-located");
      }
      if (locateTimer !== null) {
        global.clearTimeout(locateTimer);
      }
      locatedNode = node;
      node.setAttribute("data-located", "true");
      locateTimer = global.setTimeout(function () {
        locateTimer = null;
        if (locatedNode !== null) {
          locatedNode.removeAttribute("data-located");
        }
        locatedNode = null;
      }, LOCATE_MARK_MS);
    }

    function locate(model, blockId) {
      if (model === null || typeof blockId !== "string" || blockId === "") {
        return false;
      }
      var turns = model.timeline.turns;
      var index = -1;
      for (var i = turns.length - 1; i >= 0 && index < 0; i -= 1) {
        var blocks = turns[i].blocks;
        for (var j = 0; j < blocks.length; j += 1) {
          if (blocks[j].id === blockId) {
            index = i;
            break;
          }
        }
      }
      if (index < 0) {
        return false;
      }
      var needed = turns.length - index;
      if (needed > model.timeline.windowTurns) {
        model.expandWindow(needed - model.timeline.windowTurns);
      }
      // The tier folds settled turns; the card we are about to scroll to lives
      // inside one. Record the override BEFORE drawing so reconciliation emits
      // `data-fold="false"` for this turn.
      expandedTurnId = turns[index].id;
      // A programmatic jump is not "following": the reader asked to be taken
      // somewhere, so growing content must not pull them back to the bottom.
      follow = false;
      pendingModel = model;
      draw();
      var node = transcript.querySelector('[data-block-id="' + blockId + '"]');
      if (node === null) {
        return false;
      }
      var host = transcript.getBoundingClientRect();
      var box = node.getBoundingClientRect();
      transcript.scrollTop += box.top - host.top - LOCATE_OFFSET_PX;
      markLocated(node);
      return true;
    }

    function reconcileRail(model) {
      if (railEl === null) {
        return;
      }
      var turns = model.timeline.turns;
      var cursor = railEl.firstChild;
      for (var i = 0; i < turns.length; i += 1) {
        var turn = turns[i];
        var tick = railEl.querySelector('[data-turn-id="' + turn.id + '"]');
        if (tick === null) {
          tick = document.createElement("button");
          tick.type = "button";
          tick.className = "turn-tick";
          tick.setAttribute("data-turn-id", turn.id);
          tick.addEventListener(
            "click",
            (function (id) {
              return function () {
                scrollToTurn(id);
              };
            })(turn.id)
          );
          railEl.insertBefore(tick, cursor);
        } else if (tick !== cursor) {
          railEl.insertBefore(tick, cursor);
        }
        var label = t("turn.label", { n: i + 1 });
        if (tick.getAttribute("aria-label") !== label) {
          tick.setAttribute("aria-label", label);
        }
        cursor = tick.nextSibling;
      }
      while (cursor !== null) {
        var next = cursor.nextSibling;
        if (cursor.nodeType === 1 && cursor.hasAttribute("data-turn-id")) {
          railEl.removeChild(cursor);
        }
        cursor = next;
      }
      updateRailCurrent(model);
    }

    // The reader's disclosure choices belong to ONE conversation: the model
    // names the session it holds, and a switch (a replay of another id) drops
    // every override instead of carrying them onto ids that restart at 1.
    function syncSession(model) {
      var key = typeof model.session === "function" ? model.session() : "";
      if (key === drawnSession) {
        return;
      }
      drawnSession = key;
      expandedTurns = {};
      expandedTurnId = null;
    }

    function draw() {
      scheduled = false;
      var model = pendingModel;
      if (model === null) {
        return;
      }
      syncSession(model);
      var windowed = model.windowed();
      if (windowed.turns.length === 0) {
        return;
      }
      clearEmpty();
      reconcileFoldedHead(windowed.hidden, earlierAvailable);
      reconcileTurns(windowed);
      reconcileRail(model);
      if (follow) {
        transcript.scrollTop = transcript.scrollHeight;
        updateRailCurrent(model);
      }
      drawnModel = model;
    }

    // Batching face: every model mutation during one frame collapses into a
    // single reconciliation pass.
    function schedule(model) {
      pendingModel = model;
      if (scheduled) {
        return;
      }
      scheduled = true;
      if (typeof global.requestAnimationFrame === "function") {
        global.requestAnimationFrame(draw);
      } else {
        global.setTimeout(draw, 16);
      }
    }

    // Reader movement releases the follow intent; returning to the bottom
    // re-arms it. Programmatic scrolling above is excluded by only listening
    // to the scroll events the reader causes (a follow-scroll lands at the
    // bottom, which re-arms the flag harmlessly).
    transcript.addEventListener("scroll", function () {
      follow = isAtBottom();
      updateRailCurrent(drawnModel);
      syncScrollBottom();
    });

    // The floating "back to the bottom" button: shown once the reader has left
    // the tail of the transcript by more than a screenful, hidden again when
    // they return. Without it, a reader who scrolled up to read something had
    // to drag the scrollbar back by hand.
    function syncScrollBottom() {
      var button = document.getElementById("scroll-bottom");
      if (button === null) {
        return;
      }
      var distance = transcript.scrollHeight - transcript.scrollTop - transcript.clientHeight;
      button.hidden = distance <= 200;
    }

    function jumpToBottom() {
      follow = true;
      transcript.scrollTop = transcript.scrollHeight;
      syncScrollBottom();
      if (drawnModel !== null) {
        updateRailCurrent(drawnModel);
      }
    }

    var scrollBottomButton = document.getElementById("scroll-bottom");
    if (scrollBottomButton !== null) {
      scrollBottomButton.addEventListener("click", jumpToBottom);
    }

    return {
      schedule: schedule,
      draw: draw,
      isAtBottom: isAtBottom,
      locate: locate,
      jumpToBottom: jumpToBottom,
      syncScrollBottom: syncScrollBottom,
      // The tier and the fold timing are RENDERER state: they decide the
      // default fold per turn and the tool/reasoning expansion, and both are
      // applied on the next draw without touching a single tier class.
      setTier: function (mode) {
        // The container attribute is part of the same decision: the stylesheet
        // reads it for the fold's look and for the tool/reasoning defaults.
        // Writing it here keeps the renderer self-consistent when a caller
        // drives the tier directly (a test, or a future shortcut) instead of
        // through `ShadowDensity.apply`.
        if (transcript !== null && transcript.getAttribute("data-mode") !== mode) {
          transcript.setAttribute("data-mode", mode);
        }
        if (mode !== densityMode) {
          densityMode = mode;
          if (drawnModel !== null) {
            schedule(drawnModel);
            draw();
          }
        }
        syncScrollBottom();
      },
      setFoldTiming: function (timing) {
        if (timing !== foldTiming) {
          foldTiming = timing;
          if (drawnModel !== null) {
            schedule(drawnModel);
            draw();
          }
        }
      },
      tier: function () {
        return densityMode;
      },
      setEarlierAvailable: function (flag) {
        earlierAvailable = flag === true;
      },
      summarize: summarize
    };
  }

  global.ShadowRender = { create: create, summarize: summarize };
})(window);
