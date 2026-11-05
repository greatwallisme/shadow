// shadow Web UI — composer completion (`/` commands and `@` file mentions).
//
// Pure matching and menu state, zero DOM, zero I/O: the same split the TUI
// makes between `crates/shadow-tui/src/complete.rs` and its host. Two
// algorithms coexist for the same reason they do there — a filename is matched
// by a score table over path STRUCTURE (an exact basename beats a substring
// anywhere in a long path), while command names are matched as a subsequence
// (a user remembering `/comp` for `/compact` is normal; a user remembering
// `sion` for `src/session.rs` is not).
//
// The menu never invents candidates: commands come from the server summary
// (`session_state.slash`) and files come from `GET /api/workspace/tree`, the
// face the file panel already reads.
(function (global) {
  "use strict";

  // Rows in one menu page. A longer list is unscrollable in a composer popup
  // and useless — the typed prefix is the filter.
  var MAX_ITEMS = 12;

  function isWhite(ch) {
    return ch === " " || ch === "\t" || ch === "\n" || ch === "\r";
  }

  // Case-insensitive subsequence score: every query character must appear in
  // order. Adjacent hits score better, a hit right after a separator scores
  // best, and a gap between hits costs. `null` means "no match", which is what
  // keeps the filter honest rather than ranking everything.
  function fuzzyScore(name, query) {
    var lowerName = String(name || "").toLowerCase();
    var lowerQuery = String(query || "").toLowerCase();
    if (lowerQuery === "") {
      return 0;
    }
    var score = 0;
    var cursor = 0;
    var prev = -1;
    for (var i = 0; i < lowerQuery.length; i += 1) {
      var hit = lowerName.indexOf(lowerQuery.charAt(i), cursor);
      if (hit < 0) {
        return null;
      }
      if (prev >= 0) {
        if (hit === prev + 1) {
          score -= 5;
        } else {
          score += 2 * (hit - prev - 1);
        }
      }
      if (hit === 0 || lowerName.charAt(hit - 1) === "/" || lowerName.charAt(hit - 1) === "-") {
        score -= 10;
      }
      prev = hit;
      cursor = hit + 1;
    }
    return score;
  }

  // Path score for one query: an exact file name beats a name prefix, which
  // beats a name substring, which beats a match anywhere in the path. Zero or
  // below means "not a candidate" — the same cutoff the TUI uses, so a menu
  // cannot fill with rows that share one stray character.
  function scorePath(path, query) {
    var lowerPath = String(path || "").toLowerCase();
    var lowerQuery = String(query || "").toLowerCase();
    if (lowerQuery === "") {
      return 1;
    }
    var slash = lowerPath.lastIndexOf("/");
    var name = slash < 0 ? lowerPath : lowerPath.slice(slash + 1);
    if (name === lowerQuery) {
      return 100;
    }
    if (name.indexOf(lowerQuery) === 0) {
      return 80;
    }
    if (name.indexOf(lowerQuery) >= 0) {
      return 60;
    }
    if (lowerPath.indexOf(lowerQuery) >= 0) {
      return 40;
    }
    var fuzzy = fuzzyScore(name, lowerQuery);
    return fuzzy === null ? 0 : 20 + fuzzy;
  }

  // Which completion the caret is inside, if any.
  //
  // `@` wins over `/` when both appear, because a path may contain a slash
  // (`@src/lib`) while a command name may not contain an `@`. Only the token
  // UNDER the caret counts: a `/` earlier in the paragraph must not keep the
  // menu open after a space.
  function contextOf(text, caret) {
    var value = typeof text === "string" ? text : "";
    var at = typeof caret === "number" ? caret : value.length;
    var start = at;
    while (start > 0 && !isWhite(value.charAt(start - 1))) {
      start -= 1;
    }
    var token = value.slice(start, at);
    if (token === "") {
      return null;
    }
    var mention = token.lastIndexOf("@");
    if (mention >= 0 && (mention === 0 || isWhite(value.charAt(start + mention - 1)))) {
      return {
        kind: "file",
        query: token.slice(mention + 1),
        start: start + mention,
        end: at
      };
    }
    if (token.charAt(0) === "/") {
      return { kind: "command", query: token.slice(1), start: start, end: at };
    }
    return null;
  }

  // Ranked command candidates. `catalog` is the server's list of
  // `{name, description}`; an entry the server cannot run never reaches here,
  // so the menu and the dispatcher cannot disagree.
  function matchCommands(catalog, query) {
    var rows = [];
    var entries = Array.isArray(catalog) ? catalog : [];
    for (var i = 0; i < entries.length; i += 1) {
      var entry = entries[i] || {};
      var name = String(entry.name || "");
      if (name === "") {
        continue;
      }
      var score = query === "" ? 0 : fuzzyScore(name, query);
      if (score === null) {
        continue;
      }
      rows.push({
        kind: "command",
        // Empty query keeps the catalog order (the server's own listing).
        score: query === "" ? -i : score,
        label: "/" + name,
        name: name,
        description: String(entry.description || ""),
        apply: "/" + name
      });
    }
    rows.sort(function (a, b) {
      return b.score - a.score || a.name.localeCompare(b.name);
    });
    return rows.slice(0, MAX_ITEMS);
  }

  // Ranked file candidates under one already-loaded directory level.
  // `entries` are the tree rows for `prefix`; `query` is the text after `@`
  // (which may itself contain a directory part: `@src/li` filters within
  // `src/`).
  function matchFiles(entries, prefix, query) {
    var rows = [];
    var list = Array.isArray(entries) ? entries : [];
    var base = prefix === "" ? "" : prefix + "/";
    for (var i = 0; i < list.length; i += 1) {
      var entry = list[i] || {};
      var name = String(entry.name || "");
      if (name === "") {
        continue;
      }
      var path = base + name;
      var score = scorePath(path, query);
      if (score <= 0) {
        continue;
      }
      rows.push({
        kind: entry.kind === "dir" ? "dir" : "file",
        score: score,
        label: name + (entry.kind === "dir" ? "/" : ""),
        path: path,
        // A directory mentions its own path WITH the trailing slash, so the
        // next keystroke keeps descending instead of closing the menu.
        apply: path + (entry.kind === "dir" ? "/" : "")
      });
    }
    rows.sort(function (a, b) {
      return b.score - a.score || a.path.localeCompare(b.path);
    });
    return rows.slice(0, MAX_ITEMS);
  }

  // Replaces the token under the caret with `apply`, plus one trailing space
  // for a command (the next keystroke is usually its argument).
  function applyTo(text, context, apply) {
    var value = typeof text === "string" ? text : "";
    if (context === null || typeof context.start !== "number") {
      return { text: value, caret: value.length };
    }
    var inserted = context.kind === "command" ? apply + " " : apply;
    var next = value.slice(0, context.start) + inserted + value.slice(context.end);
    return { text: next, caret: context.start + inserted.length };
  }

  global.ShadowComplete = {
    MAX_ITEMS: MAX_ITEMS,
    fuzzyScore: fuzzyScore,
    scorePath: scorePath,
    contextOf: contextOf,
    matchCommands: matchCommands,
    matchFiles: matchFiles,
    applyTo: applyTo
  };
})(window);
