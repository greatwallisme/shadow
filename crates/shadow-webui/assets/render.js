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
  function toolSummary(block) {
    var data = block.data;
    var args = data.arguments;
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
      default:
        return { cls: "other", label: name || "tool" };
    }
  }

  function statusLabel(block) {
    var data = block.data;
    switch (data.status) {
      case "ok":
        return { cls: "ok", text: "ok" + (data.durationMs ? " · " + formatDuration(data.durationMs) : "") };
      case "failed":
        return { cls: "fail", text: "failed" };
      case "interrupted":
        return { cls: "interrupted", text: "interrupted" };
      default:
        return { cls: "run", text: "running" };
    }
  }

  function create() {
    var transcript = document.getElementById("transcript");
    var emptyStateId = "empty-state";

    // Scroll intent: true while the reader is at the bottom. Set false the
    // moment the reader scrolls up, so growth stops following.
    var follow = true;
    var FOLLOW_SLACK_PX = 40;

    var scheduled = false;
    var pendingModel = null;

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

    function buildUser(block) {
      var node = document.createElement("div");
      node.className = "event user";
      node.textContent = block.data.text || "";
      return node;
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
      who.textContent = "思考";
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
      wrap.hidden = true;
      var body = document.createElement("pre");
      body.className = "tool-card-result";
      wrap.appendChild(body);
      head.addEventListener("click", function () {
        wrap.hidden = !wrap.hidden;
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
      more.textContent = "展开全部（" + lines.length + " 行）";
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
        case "user":
          if (node.textContent !== block.data.text) {
            node.textContent = block.data.text || "";
          }
          return;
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
    function reconcileTurns(windowed) {
      var wanted = {};
      var cursor = transcript.firstChild;
      // Skip the empty state while it is still mounted.
      while (cursor !== null && cursor.id === emptyStateId) {
        cursor = cursor.nextSibling;
      }
      for (var i = 0; i < windowed.turns.length; i += 1) {
        var turn = windowed.turns[i];
        wanted[turn.id] = true;
        var section = transcript.querySelector('[data-turn-id="' + turn.id + '"]');
        if (section === null) {
          section = document.createElement("section");
          section.className = "turn";
          section.setAttribute("data-turn-id", turn.id);
          section.setAttribute("data-state", turn.state);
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
        reconcileBlocks(section.querySelector(".turn-body"), turn.blocks);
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
    function reconcileFoldedHead(hidden) {
      var existing = document.getElementById("folded-head");
      if (hidden <= 0) {
        if (existing !== null) {
          transcript.removeChild(existing);
        }
        return;
      }
      if (existing === null) {
        var row = document.createElement("div");
        row.id = "folded-head";
        row.className = "event info folded-head";
        transcript.insertBefore(row, transcript.firstChild);
        existing = row;
      }
      var text = "更早的 " + hidden + " 个回合已折叠";
      if (existing.textContent !== text) {
        existing.textContent = text;
      }
    }

    function draw() {
      scheduled = false;
      var model = pendingModel;
      if (model === null) {
        return;
      }
      var windowed = model.windowed();
      if (windowed.turns.length === 0) {
        return;
      }
      clearEmpty();
      reconcileFoldedHead(windowed.hidden);
      reconcileTurns(windowed);
      if (follow) {
        transcript.scrollTop = transcript.scrollHeight;
      }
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
    });

    return {
      schedule: schedule,
      draw: draw,
      isAtBottom: isAtBottom,
      summarize: summarize
    };
  }

  global.ShadowRender = { create: create, summarize: summarize };
})(window);
