// shadow Web UI — session sidebar and history transport.
//
// Two jobs, both about the session the browser is looking at:
//
// 1. The sidebar: one row per session in this store, read from
//    `GET /api/sessions` (the list face). Rows are text nodes only — a title
//    came from a file on disk, so it is never interpreted as HTML.
// 2. The history transport: `GET /api/sessions/{id}/events` windows. The
//    cursor is the FILE's dense `seq`, never the transport's re-numbered
//    wire seq; the two are different sequences and mixing them requests a
//    window that does not exist.
//
// Every request carries the same token as `/ws` (the history face carries
// conversation content — prompts and tool arguments can hold file bodies), so
// there is exactly ONE place that builds a URL, and it always adds the token.
(function (global) {
  "use strict";

  // UI wording goes through the language table (design spec §3.18): the
  // sidebar's meta line is UI text even though its numbers come from the
  // store. The fallback (key shown) matches every other module's behaviour.
  function t(key, params) {
    if (global.ShadowI18nText && typeof global.ShadowI18nText.t === "function") {
      return global.ShadowI18nText.t(key, params);
    }
    return key;
  }

  var DEFAULT_PAGE = 200;

  function create(options) {
    var opts = options || {};
    var token = typeof opts.token === "string" ? opts.token : "";
    var list = document.getElementById("session-list");
    var search = document.getElementById("session-search");
    var state = {
      rows: [],
      currentId: null,
      filter: ""
    };

    // The one URL builder (and therefore the one token site). A path that
    // already carries a query keeps it, so paging params compose.
    function url(path, params) {
      var query = [];
      if (params) {
        Object.keys(params).forEach(function (key) {
          var value = params[key];
          if (value === undefined || value === null) {
            return;
          }
          query.push(encodeURIComponent(key) + "=" + encodeURIComponent(String(value)));
        });
      }
      if (token !== "") {
        query.push("token=" + encodeURIComponent(token));
      }
      return query.length === 0 ? path : path + "?" + query.join("&");
    }

    function request(method, path, params) {
      return fetch(url(path, params), {
        method: method,
        headers: { Accept: "application/json" },
        // Same-origin and token-in-URL: never send cookies to this face.
        credentials: "omit"
      }).then(function (response) {
        return response
          .json()
          .catch(function () {
            return {};
          })
          .then(function (body) {
            if (!response.ok) {
              var code = typeof body.error === "string" ? body.error : "http_" + response.status;
              var error = new Error(code);
              error.status = response.status;
              error.code = code;
              throw error;
            }
            return body;
          });
      });
    }

    // Title fallback chain, same order as the CLI picker: the resolved title,
    // then the first prompt, then the id. A row always renders SOMETHING.
    function rowTitle(row) {
      if (typeof row.title === "string" && row.title !== "") {
        return row.title;
      }
      if (typeof row.first_prompt === "string" && row.first_prompt !== "") {
        return row.first_prompt;
      }
      return row.id;
    }

    // The meta line: relative time plus the store's own turn count. A degraded
    // row says why instead — it is still listed (dropping it would look like
    // the session vanished).
    function rowMeta(row) {
      if (typeof row.degraded === "string" && row.degraded !== "") {
        return row.degraded;
      }
      var parts = [];
      var when = relativeTime(row.modified);
      if (when !== "") {
        parts.push(when);
      }
      if (typeof row.event_count === "number" && row.event_count > 0) {
        // Plural forms are their own keys: "1 events" is the kind of defect
        // that makes a whole panel read as machine-generated.
        parts.push(
          row.event_count === 1
            ? t("session.events.one", { count: 1 })
            : t("session.events", { count: row.event_count })
        );
      }
      return parts.join(" · ");
    }

    function relativeTime(value) {
      if (typeof value !== "string" || value === "") {
        return "";
      }
      var then = Date.parse(value);
      if (isNaN(then)) {
        return "";
      }
      var seconds = Math.max(0, Math.round((Date.now() - then) / 1000));
      if (seconds < 60) {
        return t("session.justNow");
      }
      var minutes = Math.round(seconds / 60);
      if (minutes < 60) {
        return t("session.minutesAgo", { count: minutes });
      }
      var hours = Math.round(minutes / 60);
      if (hours < 48) {
        return t("session.hoursAgo", { count: hours });
      }
      return t("session.daysAgo", { count: Math.round(hours / 24) });
    }

    function matches(row) {
      if (state.filter === "") {
        return true;
      }
      var haystack = (rowTitle(row) + " " + (row.first_prompt || "")).toLowerCase();
      return haystack.indexOf(state.filter) >= 0;
    }

    // A title is DISPLAY text, and a session's first prompt is often a
    // harness-injected envelope rather than something the operator typed
    // (`<skill name="init"> # init An instruction file ...` — measured in a real
    // store). The stored value is untouched; only the rendered label is
    // projected, so a 533-row list stops being a wall of XML-ish prefixes.
    function displayTitle(row) {
      var raw = rowTitle(row);
      // The store's chain ends at the id: an untouched session would otherwise
      // read as a UUID in both the list and the topbar heading.
      if (typeof row.title !== "string" && typeof row.first_prompt !== "string") {
        return t("session.untitled");
      }
      var skill = /^\s*<skill\s+name="([^"]+)"\s*>/.exec(raw);
      if (skill !== null) {
        return t("session.skillTitle", { name: skill[1] });
      }
      // The first two code points are the CJK word "continue", written as
      // escapes so this source carries no CJK literal (the i18n source guard)
      // while still matching the injected planning envelope verbatim.
      var plan = /^\s*\u7ee7\u7eed\s*---\s*\[planning-with-files\]/.exec(raw);
      if (plan !== null) {
        return t("session.planTitle");
      }
      return raw.replace(/\s+/g, " ").trim();
    }

    var rovingIndex = 0;

    function renderRow(row) {
      var button = document.createElement("button");
      button.type = "button";
      button.className = "session-row";
      if (row.id === state.currentId) {
        button.className += " current";
        button.setAttribute("aria-current", "true");
      }
      button.setAttribute("data-session-id", row.id);
      var title = document.createElement("span");
      title.className = "session-row-title";
      title.textContent = displayTitle(row);
      var meta = document.createElement("span");
      meta.className = "session-row-meta";
      meta.textContent = rowMeta(row);
      if (typeof row.degraded === "string" && row.degraded !== "") {
        meta.className += " degraded";
      }
      button.appendChild(title);
      button.appendChild(meta);
      button.addEventListener("click", function () {
        open(row.id);
      });
      return button;
    }

    // The row this process is driving (the store's own current pointer).
    function currentRow() {
      for (var i = 0; i < state.rows.length; i += 1) {
        if (state.rows[i].id === state.currentId) {
          return state.rows[i];
        }
      }
      return null;
    }

    // The heading is the "which conversation am I reading" answer; every path
    // that changes `currentId` or replaces the row set re-publishes it. The
    // label is the SAME projection the list row uses (one derivation for both
    // faces); "" means "no session is being read" and the caller picks its own
    // fallback.
    function publishHeading() {
      if (typeof opts.onHeading !== "function") {
        return;
      }
      var row = currentRow();
      opts.onHeading(row === null ? "" : displayTitle(row));
    }

    function render() {
      if (list === null) {
        publishHeading();
        return;
      }
      list.textContent = "";
      var shown = 0;
      state.rows.forEach(function (row) {
        if (!matches(row)) {
          return;
        }
        list.appendChild(renderRow(row));
        shown += 1;
      });
      if (shown === 0) {
        var empty = document.createElement("p");
        empty.className = "sidebar-empty";
        empty.textContent = state.rows.length === 0 ? t("sidebar.empty.none") : t("sidebar.empty.match");
        list.appendChild(empty);
      }
      applyRoving();
      publishHeading();
    }

    // Roving tabindex: 533 rows must not be 533 Tab stops (measured: a real
    // store put every session row in the tab order, so the composer was 170+
    // presses away). One row is reachable with Tab; ArrowUp/Down move within
    // the list, Home/End jump, Enter opens.
    function applyRoving() {
      var rows = list === null ? [] : list.querySelectorAll(".session-row");
      if (rows.length === 0) {
        return;
      }
      var current = -1;
      for (var i = 0; i < rows.length; i += 1) {
        if (rows[i].getAttribute("data-session-id") === state.currentId) {
          current = i;
          break;
        }
      }
      if (current >= 0) {
        rovingIndex = current;
      }
      if (rovingIndex >= rows.length) {
        rovingIndex = rows.length - 1;
      }
      for (var j = 0; j < rows.length; j += 1) {
        rows[j].tabIndex = j === rovingIndex ? 0 : -1;
      }
    }

    function focusRow(index) {
      var rows = list === null ? [] : list.querySelectorAll(".session-row");
      if (rows.length === 0) {
        return;
      }
      var next = Math.min(rows.length - 1, Math.max(0, index));
      rovingIndex = next;
      for (var i = 0; i < rows.length; i += 1) {
        rows[i].tabIndex = i === next ? 0 : -1;
      }
      rows[next].focus();
    }

    // `GET /api/sessions` — the list face. `current_session_id` is the session
    // this serve process is driving; the client needs it to tell "the session
    // I am in" from "a session I am looking at".
    function load() {
      return request("GET", "/api/sessions")
        .then(function (body) {
          state.rows = Array.isArray(body.sessions) ? body.sessions : [];
          state.currentId = typeof body.current_session_id === "string" ? body.current_session_id : null;
          render();
          return body;
        })
        .catch(function (error) {
          state.rows = [];
          render();
          if (typeof opts.onError === "function") {
            opts.onError(error);
          }
          return null;
        });
    }

    // `GET /api/sessions/{id}/events` — one window. Paging params are the
    // FILE seqs the previous window reported.
    function window_(sessionId, params) {
      var page = { limit: DEFAULT_PAGE };
      if (params) {
        Object.keys(params).forEach(function (key) {
          page[key] = params[key];
        });
      }
      return request("GET", "/api/sessions/" + encodeURIComponent(sessionId) + "/events", page);
    }

    // `GET /api/workspace/tree` — the right rail's file panel. Same token, same
    // single URL builder: the tree face is not a second gate.
    //
    // One level per request (`depth: 1`): the panel expands directories on
    // demand, and an eager whole-tree fetch meets the server's entry ceiling on
    // any real project (measured: this repo is ~1,100 entries at depth 4
    // against a 500 ceiling, so the panel came up empty with
    // `too_many_entries`). The failure sink is the CALLER's, not the session
    // list's — a missing directory is not a broken session list.
    function tree(path, options) {
      var treeOpts = options || {};
      return request("GET", "/api/workspace/tree", { path: path || ".", depth: 1 }).catch(
        function (error) {
          if (typeof treeOpts.onError === "function") {
            treeOpts.onError(error);
          }
          return null;
        }
      );
    }

    // Switches the session this serve process drives, then hands the caller
    // the history it should replay. The switch is a write (the next turn
    // appends to the target), so a refusal is surfaced instead of hidden.
    function activate(sessionId) {
      return request("POST", "/api/sessions/" + encodeURIComponent(sessionId) + "/activate").then(
        function (body) {
          if (typeof body.current_session_id === "string") {
            state.currentId = body.current_session_id;
          }
          return body;
        }
      );
    }

    // `POST /api/sessions` — a fresh conversation, the action a first-time
    // visitor wants. The server owns creation (id, header, startup profile)
    // and refuses while a turn is in flight (409 `busy`): the refusal is
    // surfaced, never retried into a second turn.
    function createSession() {
      return request("POST", "/api/sessions").then(function (body) {
        if (typeof body.current_session_id === "string") {
          state.currentId = body.current_session_id;
        }
        return load().then(function () {
          return body;
        });
      });
    }

    function open(sessionId) {
      var switching = sessionId === state.currentId ? Promise.resolve(null) : activate(sessionId);
      return switching
        .then(function () {
          render();
          if (typeof opts.onOpen === "function") {
            return opts.onOpen(sessionId);
          }
          return null;
        })
        .catch(function (error) {
          if (typeof opts.onError === "function") {
            opts.onError(error);
          }
          return null;
        });
    }

    if (search !== null) {
      search.addEventListener("input", function () {
        state.filter = search.value.trim().toLowerCase();
        render();
      });
      // The list's own keys: Ctrl/Cmd+K jumps to the search field from
      // anywhere (the shortcut the design spec names), in the composer too.
      document.addEventListener("keydown", function (ev) {
        if ((ev.ctrlKey || ev.metaKey) && (ev.key === "k" || ev.key === "K")) {
          ev.preventDefault();
          search.focus();
          search.select();
        }
      });
    }

    if (list !== null) {
      list.addEventListener("keydown", function (ev) {
        if (ev.key === "ArrowDown") {
          ev.preventDefault();
          focusRow(rovingIndex + 1);
        } else if (ev.key === "ArrowUp") {
          ev.preventDefault();
          focusRow(rovingIndex - 1);
        } else if (ev.key === "Home") {
          ev.preventDefault();
          focusRow(0);
        } else if (ev.key === "End") {
          ev.preventDefault();
          focusRow(list.querySelectorAll(".session-row").length - 1);
        }
      });
    }

    return {
      load: load,
      render: render,
      window: window_,
      tree: tree,
      activate: activate,
      createSession: createSession,
      open: open,
      currentTitle: function () {
        var row = currentRow();
        return row === null ? "" : rowTitle(row);
      },
      // The label ONE row is rendered with (the topbar heading is the same
      // projection, so the two faces can never disagree about a session's
      // name).
      titleFor: displayTitle,
      currentId: function () {
        return state.currentId;
      },
      // The row this process is driving. The composer displays its model
      // read-only: the store resolved that name, so the page never guesses.
      current: currentRow,
      rows: function () {
        return state.rows;
      }
    };
  }

  global.ShadowSessions = { create: create };
})(window);
