// shadow Web UI — the right rail: changes / files / output (design spec §3.16).
//
// Three panels, three data sources, all already on the wire:
//
//   changes  computed HERE from tool arguments — `edit` carries
//            old_string/new_string, `write` carries content, `apply_patch`
//            carries a unified diff. ZERO new endpoints.
//   files    read from `GET /api/workspace/tree` (the one new read face) and
//            overlaid with THIS session's changes: a file the session touched
//            carries its cumulative `+N −M` and locates its latest tool card.
//            Never reads file content — that face is deferred (tech-assessment
//            §8.3), and the tree returns names and kinds only.
//   output   `tool_call{bash}` plus its `tool_result`. This is NOT a terminal:
//            there is no PTY, no prompt, no cursor. The label says 输出 and the
//            footer says 只显示模型执行的命令, because a panel that looks like
//            a terminal and does not accept input is a trap.
//
// The diff line counts must equal the server's `(+N -M)` (which come from
// `line_diff_counts` on the Rust side). Two independent computations of the
// same number is a drift risk, so the front end uses the SAME definition: a
// unified-diff LCS over lines.
(function (global) {
  "use strict";

  // UI wording comes from the language table (see i18n.js); showing the key
  // when the table is absent is the same behaviour a missing translation gets.
  function t(key, params) {
    if (global.ShadowI18nText && typeof global.ShadowI18nText.t === "function") {
      return global.ShadowI18nText.t(key, params);
    }
    return key;
  }

  // Lines shown before folding (design spec §3.10; the reference implementation
  // uses CHAT_DIFF_MAX_LINES = 9: one + and one - plus three context lines each
  // side).
  var DIFF_FOLD_LINES = 9;

  // Terminal colour codes are noise in a browser.
  function stripAnsi(text) {
    // eslint-disable-next-line no-control-regex
    return String(text || "").replace(/\u001b\[[0-9;?]*[A-Za-z]/g, "");
  }

  // Longest common subsequence over two line arrays, returning the edit script
  // as rows of { kind: "ctx" | "add" | "del", text }.
  //
  // This is the classic O(n*m) table. Diff sizes here are a tool edit's hunks
  // (p99 of a `tool_call` payload is 6 KiB), not whole repositories, so the
  // table stays small; the guard below refuses a pathological pair rather than
  // freezing the page.
  var LCS_CELL_LIMIT = 4000000;

  function lineDiff(before, after) {
    var a = before;
    var b = after;
    if (a.length * b.length > LCS_CELL_LIMIT) {
      // Too large to diff honestly: report the whole pair as replaced rather
      // than spend seconds on a table nobody asked for.
      var coarse = [];
      for (var i = 0; i < a.length; i += 1) {
        coarse.push({ kind: "del", text: a[i] });
      }
      for (var j = 0; j < b.length; j += 1) {
        coarse.push({ kind: "add", text: b[j] });
      }
      return coarse;
    }
    var table = [];
    for (var r = 0; r <= a.length; r += 1) {
      table.push(new Array(b.length + 1).fill(0));
    }
    for (var x = a.length - 1; x >= 0; x -= 1) {
      for (var y = b.length - 1; y >= 0; y -= 1) {
        table[x][y] =
          a[x] === b[y] ? table[x + 1][y + 1] + 1 : Math.max(table[x + 1][y], table[x][y + 1]);
      }
    }
    var rows = [];
    var p = 0;
    var q = 0;
    while (p < a.length && q < b.length) {
      if (a[p] === b[q]) {
        rows.push({ kind: "ctx", text: a[p] });
        p += 1;
        q += 1;
      } else if (table[p + 1][q] >= table[p][q + 1]) {
        rows.push({ kind: "del", text: a[p] });
        p += 1;
      } else {
        rows.push({ kind: "add", text: b[q] });
        q += 1;
      }
    }
    while (p < a.length) {
      rows.push({ kind: "del", text: a[p] });
      p += 1;
    }
    while (q < b.length) {
      rows.push({ kind: "add", text: b[q] });
      q += 1;
    }
    return rows;
  }

  function countRows(rows) {
    var added = 0;
    var removed = 0;
    for (var i = 0; i < rows.length; i += 1) {
      if (rows[i].kind === "add") {
        added += 1;
      } else if (rows[i].kind === "del") {
        removed += 1;
      }
    }
    return { added: added, removed: removed };
  }

  // Splits `text` into lines the way the Rust side's `line_diff_counts` does:
  // a trailing newline does not create an extra empty line.
  function splitLines(text) {
    var value = String(text === undefined || text === null ? "" : text);
    if (value === "") {
      return [];
    }
    var lines = value.split("\n");
    if (lines.length > 0 && lines[lines.length - 1] === "") {
      lines.pop();
    }
    return lines;
  }

  // Parses a unified diff (an `apply_patch` argument) into rows. The patch is
  // already a diff, so nothing is computed — only the markers are read.
  function parsePatch(patch) {
    var rows = [];
    var lines = splitLines(patch);
    for (var i = 0; i < lines.length; i += 1) {
      var line = lines[i];
      if (/^(\+\+\+|---|diff |index |@@)/.test(line)) {
        // Hunk headers and file markers are structure, not content.
        continue;
      }
      if (line.charAt(0) === "+") {
        rows.push({ kind: "add", text: line.slice(1) });
      } else if (line.charAt(0) === "-") {
        rows.push({ kind: "del", text: line.slice(1) });
      } else {
        rows.push({ kind: "ctx", text: line.charAt(0) === " " ? line.slice(1) : line });
      }
    }
    return rows;
  }

  // One change entry per tool call that touched a file. The shape is what the
  // panel renders; `counts` is what the cross-check compares.
  function changeFromTool(toolName, args) {
    var arguments_ = args || {};
    var path = typeof arguments_.path === "string" ? arguments_.path : null;
    if (toolName === "edit") {
      var before = splitLines(arguments_.old_string);
      var after = splitLines(arguments_.new_string);
      var rows = lineDiff(before, after);
      var counts = countRows(rows);
      return {
        tool: toolName,
        path: path || "(unnamed)",
        rows: rows,
        counts: counts,
        // The parameters hold ONLY the changed region: the rest of the file is
        // not on the wire, so the card must say so.
        partial: true,
        showRemoved: true
      };
    }
    if (toolName === "write") {
      var content = splitLines(arguments_.content);
      var body = content.map(function (text) {
        return { kind: "add", text: text };
      });
      return {
        tool: toolName,
        path: path || "(unnamed)",
        rows: body,
        counts: { added: body.length, removed: 0 },
        partial: true,
        // Whether the file existed before is unknown, so no `-M` is claimed.
        showRemoved: false
      };
    }
    if (toolName === "apply_patch") {
      var parsed = parsePatch(arguments_.patch);
      return {
        tool: toolName,
        path: path || "(patch)",
        rows: parsed,
        counts: countRows(parsed),
        partial: true,
        showRemoved: true
      };
    }
    return null;
  }

  // --- file panel: workspace tree + this session's changes ------------------

  function normalizePath(value) {
    var path = String(value || "").replace(/\\/g, "/");
    while (path.indexOf("./") === 0) {
      path = path.slice(2);
    }
    return path;
  }

  // Two paths name the same file when one is the other plus a `/` boundary.
  // Never compare bare basenames: `src/lib.rs` and `vendor/lib.rs` are two
  // files, and a tool argument may be absolute while the tree row is rooted at
  // the workspace.
  function samePath(a, b) {
    if (a === b) {
      return true;
    }
    if (a.length > b.length) {
      return a.slice(a.length - b.length - 1) === "/" + b;
    }
    return b.slice(b.length - a.length - 1) === "/" + a;
  }

  // One aggregate per file: cumulative counts, and the LATEST call id. A file
  // row has no single identity, so the most recent change is the one whose tool
  // card describes the file as it stands now.
  function changeIndex(changes) {
    var index = [];
    for (var i = 0; i < changes.length; i += 1) {
      var change = changes[i];
      var path = normalizePath(change.path);
      var row = null;
      for (var j = 0; j < index.length; j += 1) {
        if (samePath(index[j].path, path)) {
          row = index[j];
          break;
        }
      }
      if (row === null) {
        row = { path: path, added: 0, removed: 0, showRemoved: false, callId: null };
        index.push(row);
      }
      row.added += change.counts.added;
      if (change.showRemoved) {
        row.removed += change.counts.removed;
        row.showRemoved = true;
      }
      row.callId = change.callId;
    }
    return index;
  }

  function matchChange(index, path) {
    for (var i = 0; i < index.length; i += 1) {
      if (samePath(index[i].path, path)) {
        return index[i];
      }
    }
    return null;
  }

  /// Renders one change card. `rows` beyond `DIFF_FOLD_LINES` fold behind a
  /// button that names the full count (the reference implementation's shape).
  /// The head is a locator (design spec §3.16.3): a click asks the app to
  /// reveal the tool card of THIS call id. It stays a `div` when the entry has
  /// no call id, so a card without a target is not a dead button.
  function buildChangeCard(change, onLocateChange) {
    var card = document.createElement("div");
    card.className = "change-card";
    var locatable =
      typeof onLocateChange === "function" &&
      typeof change.callId === "string" &&
      change.callId !== "";
    var head = document.createElement(locatable ? "button" : "div");
    head.className = "change-head";
    if (locatable) {
      head.type = "button";
      head.addEventListener("click", function () {
        onLocateChange(change.callId);
      });
    }
    var badge = document.createElement("span");
    badge.className = "tool-badge edit";
    badge.textContent = change.tool;
    var path = document.createElement("span");
    path.className = "change-path";
    path.textContent = change.path;
    head.appendChild(badge);
    head.appendChild(path);
    var add = document.createElement("span");
    add.className = "change-add";
    add.textContent = "+" + change.counts.added;
    head.appendChild(add);
    if (change.showRemoved) {
      var del = document.createElement("span");
      del.className = "change-del";
      del.textContent = "-" + change.counts.removed;
      head.appendChild(del);
    }
    card.appendChild(head);

    var body = document.createElement("div");
    body.className = "change-body";
    card.appendChild(body);

    var folded = change.rows.length > DIFF_FOLD_LINES;
    renderRows(body, folded ? change.rows.slice(0, DIFF_FOLD_LINES) : change.rows);
    if (folded) {
      var more = document.createElement("button");
      more.type = "button";
      more.className = "change-more";
      more.textContent = t("rail.diff.expand", { count: change.rows.length });
      more.addEventListener("click", function () {
        body.textContent = "";
        renderRows(body, change.rows);
        more.remove();
      });
      card.appendChild(more);
    }
    if (change.partial) {
      var note = document.createElement("p");
      note.className = "change-note";
      note.textContent = t("rail.diff.partial");
      card.appendChild(note);
    }
    return card;
  }

  function renderRows(container, rows) {
    for (var i = 0; i < rows.length; i += 1) {
      var row = document.createElement("div");
      row.className = "diff-row " + rows[i].kind;
      var marker = rows[i].kind === "add" ? "+" : rows[i].kind === "del" ? "-" : " ";
      row.textContent = marker + " " + rows[i].text;
      container.appendChild(row);
    }
  }

  // The panel shell: a titled region with a body that either holds rows or an
  // empty-state line. An empty panel is a bug, not a state.
  function createPanel(id, title, emptyText) {
    var panel = document.createElement("section");
    panel.className = "rail-panel";
    panel.id = id;
    panel.setAttribute("aria-label", title);
    var head = document.createElement("h2");
    head.className = "rail-panel-title";
    head.textContent = title;
    panel.appendChild(head);
    var body = document.createElement("div");
    body.className = "rail-panel-body";
    panel.appendChild(body);
    var footer = document.createElement("p");
    footer.className = "rail-panel-foot";
    footer.textContent = emptyText;
    panel.appendChild(footer);
    return { panel: panel, body: body, footer: footer };
  }

  function create(options) {
    var opts = options || {};
    var state = { changes: [], output: [], files: null };

    function renderInto(target, items, build) {
      target.body.textContent = "";
      if (items.length === 0) {
        target.footer.hidden = false;
        return;
      }
      target.footer.hidden = true;
      for (var i = 0; i < items.length; i += 1) {
        target.body.appendChild(build(items[i]));
      }
    }

    // A directory is open when the reader opened it, or — by default — when it
    // holds a file this session changed. Only explicit toggles are stored, so a
    // change arriving later opens its ancestors but never re-opens a directory
    // the reader deliberately collapsed.
    var toggled = {};

    // Loaded directory levels, keyed by path ("" is the root). The panel walks
    // ONE level per request: an eager whole-repository fetch meets the server's
    // entry ceiling on any real project — measured, this repo is ~1,100 entries
    // at depth 4 against a 500 ceiling — so the panel rendered empty with a
    // `too_many_entries` notice. One level per request stays far inside the
    // ceiling and matches what the expand/collapse rows already imply.
    var levels = {};
    var requesting = {};
    var failed = {};

    function levelOf(path) {
      return Object.prototype.hasOwnProperty.call(levels, path) ? levels[path] : null;
    }

    // Dot-entries are the file browser's noise: `.git` alone is a directory
    // whose second level is thousands of hash-named subdirectories. Nothing in
    // this panel addresses them, so they are not offered.
    function visible(entries) {
      var out = [];
      for (var i = 0; i < entries.length; i += 1) {
        var name = String(entries[i].name || "");
        if (name !== "" && name.charAt(0) !== ".") {
          out.push(entries[i]);
        }
      }
      return out;
    }

    // Whether any file this session changed lives under `path`. Asked of the
    // CHANGE INDEX rather than of a loaded subtree: only one level is in hand,
    // and a directory holding a change must still open by default.
    function changeUnder(path, index) {
      if (path === "") {
        return index.length > 0;
      }
      for (var i = 0; i < index.length; i += 1) {
        if (index[i].path === path || index[i].path.indexOf(path + "/") === 0) {
          return true;
        }
      }
      return false;
    }

    function openState(path, index) {
      if (Object.prototype.hasOwnProperty.call(toggled, path)) {
        return toggled[path] === true;
      }
      return changeUnder(path, index);
    }

    // Asks for one level, at most once per directory. A failed level is not
    // retried on every render: the row reports its own failure instead of the
    // panel looping on a request that will fail again.
    function requestLevel(path) {
      if (
        levelOf(path) !== null ||
        requesting[path] === true ||
        failed[path] === true ||
        typeof opts.onLoadDir !== "function"
      ) {
        return;
      }
      requesting[path] = true;
      opts.onLoadDir(path);
    }

    function renderFileLevel(container, entries, prefix, index, panel) {
      for (var i = 0; i < entries.length; i += 1) {
        var entry = entries[i];
        var path = prefix === "" ? entry.name : prefix + "/" + entry.name;
        if (entry.kind === "dir") {
          var open = openState(path, index);
          var loaded = levelOf(path);
          var expandable = failed[path] !== true;
          container.appendChild(buildDirRow(entry, path, open, expandable, panel));
          if (open) {
            requestLevel(path);
            if (loaded !== null) {
              var group = document.createElement("div");
              group.className = "rail-file-group";
              group.setAttribute("data-parent", path);
              renderFileLevel(group, loaded, path, index, panel);
              container.appendChild(group);
            }
          }
        } else {
          container.appendChild(buildFileEntryRow(entry, path, index));
        }
      }
    }

    // Seeds directory levels from a response that already carries children
    // (the face still supports a deeper window), so an eager payload and the
    // one-level-at-a-time path share the same renderer.
    function seedLevels(entries, prefix) {
      for (var i = 0; i < entries.length; i += 1) {
        var entry = entries[i];
        if (entry.kind !== "dir") {
          continue;
        }
        var path = prefix === "" ? entry.name : prefix + "/" + entry.name;
        if (!Array.isArray(entry.children) || entry.children.length === 0) {
          continue;
        }
        var kids = visible(entry.children);
        if (levelOf(path) === null) {
          levels[path] = kids;
        }
        seedLevels(kids, path);
      }
    }

    function renderFiles(panel, entries) {
      var index = changeIndex(state.changes);
      panel.body.textContent = "";
      var shown = visible(entries || []);
      levels[""] = shown;
      seedLevels(shown, "");
      if (shown.length === 0) {
        panel.footer.hidden = false;
        return;
      }
      panel.footer.hidden = true;
      var tree = document.createElement("div");
      tree.className = "rail-file-tree";
      panel.body.appendChild(tree);
      renderFileLevel(tree, shown, "", index, panel);
    }

    // One bash command + its result, in the rail's own shape.
    function buildOutputRow(entry) {
      var row = document.createElement("div");
      row.className = "rail-output-row";
      var command = document.createElement("div");
      command.className = "rail-output-command";
      command.textContent = "$ " + entry.command;
      row.appendChild(command);
      var body = document.createElement("pre");
      body.className = "rail-output-body";
      var text = stripAnsi(entry.output);
      var lines = text === "" ? [] : text.split("\n");
      var folded = lines.length > 15;
      body.textContent = folded ? lines.slice(lines.length - 15).join("\n") : text;
      row.appendChild(body);
      if (folded) {
        var more = document.createElement("button");
        more.type = "button";
        more.className = "rail-output-more";
        more.textContent = t("rail.output.expand", { count: lines.length });
        more.addEventListener("click", function () {
          body.textContent = text;
          more.remove();
        });
        row.appendChild(more);
      }
      var status = document.createElement("span");
      status.className = "rail-output-status " + (entry.ok === false ? "fail" : "ok");
      status.textContent = entry.ok === false ? t("rail.output.failed") : t("tool.ok");
      row.appendChild(status);
      return row;
    }

    function buildDirRow(entry, path, open, expandable, panel) {
      var row;
      if (expandable) {
        row = document.createElement("button");
        row.type = "button";
        row.setAttribute("aria-expanded", open ? "true" : "false");
        row.addEventListener("click", function () {
          toggled[path] = !open;
          renderFiles(panel, state.files === null ? [] : state.files);
        });
      } else {
        row = document.createElement("div");
        row.setAttribute("data-load-failed", "true");
        row.setAttribute("title", t("rail.files.dirFailed"));
      }
      row.className = "rail-file-row";
      row.setAttribute("data-kind", "dir");
      row.setAttribute("data-path", path);
      row.setAttribute("data-open", open ? "true" : "false");
      var name = document.createElement("span");
      name.className = "rail-file-name";
      name.textContent = entry.name + "/";
      row.appendChild(name);
      return row;
    }

    function buildFileEntryRow(entry, path, index) {
      var hit = matchChange(index, path);
      var locate =
        hit !== null &&
        typeof opts.onLocateChange === "function" &&
        typeof hit.callId === "string" &&
        hit.callId !== "";
      var row = document.createElement(locate ? "button" : "div");
      row.className = "rail-file-row";
      row.setAttribute("data-kind", entry.kind || "file");
      row.setAttribute("data-path", path);
      if (locate) {
        row.type = "button";
        row.addEventListener("click", function () {
          opts.onLocateChange(hit.callId);
        });
      }
      var name = document.createElement("span");
      name.className = "rail-file-name";
      // The row identity is the full path (`data-path`), but the label is the
      // entry's own name: the parent directory rows above already spell the
      // path, so repeating it as a leaf label turns a tree into a list.
      name.textContent = entry.name;
      row.appendChild(name);
      if (hit !== null) {
        var add = document.createElement("span");
        add.className = "rail-file-add";
        add.textContent = "+" + hit.added;
        row.appendChild(add);
        if (hit.showRemoved) {
          var del = document.createElement("span");
          del.className = "rail-file-del";
          del.textContent = "-" + hit.removed;
          row.appendChild(del);
        }
      }
      return row;
    }

    return {
      state: state,
      // One place that decides what enters the rail: a tool call becomes a
      // change card (edit/write/apply_patch) and/or an output row (bash), and
      // nothing else does.
      noteToolCall: function (toolName, callId, args) {
        var change = changeFromTool(toolName, args);
        if (change !== null) {
          change.callId = callId;
          state.changes.push(change);
        }
        if (toolName === "bash" && args && typeof args.command === "string") {
          state.output.push({ callId: callId, command: args.command, output: "", ok: true });
        }
      },
      noteToolResult: function (callId, ok, text) {
        for (var i = state.output.length - 1; i >= 0; i -= 1) {
          if (state.output[i].callId === callId) {
            state.output[i].output = String(text || "");
            state.output[i].ok = ok !== false;
            return;
          }
        }
      },
      setFiles: function (entries) {
        state.files = entries;
      },
      // One loaded directory level (`""` is the root). The panel's own
      // expand/collapse drives when these arrive.
      setLevel: function (path, entries) {
        requesting[path] = false;
        failed[path] = false;
        levels[path] = Array.isArray(entries) ? entries : [];
        if (path === "") {
          state.files = levels[path];
        }
      },
      // A level that could not be loaded. Keeping the failure per directory
      // is what turns the old whole-panel `too_many_entries` into a row the
      // reader can see and click around.
      failLevel: function (path) {
        requesting[path] = false;
        failed[path] = true;
      },
      // The loaded rows of one directory (`null` when it has not been fetched
      // yet). The composer's `@` menu reads the SAME levels the panel does, so
      // a mention and a panel row always describe the same tree.
      filesAt: function (path) {
        return levelOf(path);
      },
      // Fetches one directory level on demand; `done` runs after the answer
      // lands (or fails), so the caller can re-render against it.
      loadDir: function (path, done) {
        if (levelOf(path) !== null) {
          if (typeof done === "function") {
            done(levelOf(path));
          }
          return;
        }
        if (typeof opts.onLoadDir !== "function") {
          return;
        }
        requesting[path] = true;
        opts.onLoadDir(path, function () {
          requesting[path] = false;
          if (typeof done === "function") {
            done(levelOf(path));
          }
        });
      },
      render: function (mount) {
        mount.textContent = "";
        var changes = createPanel(
          "rail-changes",
          t("rail.changes"),
          t("rail.changes.empty")
        );
        renderInto(changes, state.changes, function (change) {
          return buildChangeCard(change, opts.onLocateChange);
        });
        var files = createPanel("rail-files", t("rail.files"), t("rail.files.empty"));
        renderFiles(files, state.files === null ? [] : state.files);
        var output = createPanel(
          "rail-output",
          t("rail.output"),
          t("rail.output.empty")
        );
        renderInto(output, state.output, buildOutputRow);
        // The footer of the output panel carries the one sentence that stops
        // the reader from typing into it.
        output.footer.textContent = t("rail.output.footer");
        output.footer.hidden = false;
        mount.appendChild(changes.panel);
        mount.appendChild(files.panel);
        mount.appendChild(output.panel);
      }
    };
  }

  global.ShadowRail = {
    create: create,
    lineDiff: lineDiff,
    countRows: countRows,
    splitLines: splitLines,
    parsePatch: parsePatch,
    changeFromTool: changeFromTool,
    stripAnsi: stripAnsi,
    DIFF_FOLD_LINES: DIFF_FOLD_LINES
  };
})(window);
