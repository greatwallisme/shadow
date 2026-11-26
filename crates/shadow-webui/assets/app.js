// shadow remote Web UI. Vanilla JS, zero build.
//
// Wiring only: this file owns the WebSocket, the control plane (send/stop,
// question dialog, approval) and the mapping from wire frames to MODEL
// mutations. It does not build transcript DOM — `render.js` reconciles the
// DOM against the model, and `model.js` holds the data.
//
// The split is what fixes the old defect where control-plane state stored DOM
// nodes: "the card was trimmed away" was indistinguishable from "the ask is
// gone", so a long turn silently swallowed the next approval.
(function () {
  "use strict";

  // ---- language (design spec §3.18) ----
  //
  // Created before anything renders: the static text in `index.html` is filled
  // from `data-i18n` keys, and every later string goes through `t()`.
  var i18n = globalThis.ShadowI18n.create({
    tables: globalThis.ShadowI18nTables,
    query: new URLSearchParams(location.search).get("lang") || ""
  });
  // The rest of the page reaches the lookup through this one global, so a
  // module loaded earlier still resolves through the same table.
  globalThis.ShadowI18nText = i18n;

  // Fills the document's own text and attributes from their keys. Anything
  // without a key is left alone: a page whose scripts failed keeps the inline
  // fallback text that is already in the HTML.
  function localizeDocument() {
    var nodes = document.querySelectorAll("[data-i18n]");
    for (var i = 0; i < nodes.length; i += 1) {
      nodes[i].textContent = i18n.t(nodes[i].getAttribute("data-i18n"));
    }
    var attributed = document.querySelectorAll("[data-i18n-attr]");
    for (var j = 0; j < attributed.length; j += 1) {
      var spec = attributed[j].getAttribute("data-i18n-attr");
      spec.split(";").forEach(function (pair) {
        var parts = pair.split(":");
        if (parts.length === 2) {
          attributed[j].setAttribute(parts[0], i18n.t(parts[1]));
        }
      });
    }
    document.title = i18n.t("app.title");
  }

  // UI wording goes through the language table. The server sends CODES (event
  // kinds, decision words, notice kinds); this is where a code becomes a
  // sentence, and it is the only place that does so. The fallback (key shown)
  // is the same behaviour a missing translation gets.
  function t(key, params) {
    if (globalThis.ShadowI18nText && typeof globalThis.ShadowI18nText.t === "function") {
      return globalThis.ShadowI18nText.t(key, params);
    }
    return key;
  }

  // The server's error CLASS is a code (design spec §3.18.3). The table keys
  // are camelCase because the wire words are snake_case (`ws_transport`,
  // `context_overflow`); an unknown class falls back to the generic label,
  // never to an untranslated English word.
  var ERROR_KIND_KEYS = {
    provider: "error.kind.provider",
    timeout: "error.kind.timeout",
    interrupted: "error.kind.interrupted",
    empty: "error.kind.empty",
    context_overflow: "error.kind.contextOverflow",
    compaction_failed: "error.kind.compactionFailed",
    compaction_breaker_open: "error.kind.compactionBreakerOpen",
    stream_lagged: "error.kind.streamLagged",
    busy: "error.kind.busy",
    invalid_prompt: "error.kind.invalidPrompt",
    subagent: "error.kind.subagent",
    ssh_host_key: "error.kind.sshHostKey",
    probe: "error.kind.probe",
    question: "error.kind.question",
    approval: "error.kind.approval",
    ws_transport: "error.kind.wsTransport",
    ws_protocol: "error.kind.wsProtocol"
  };

  function errorKindKey(code) {
    if (typeof code === "string" && Object.prototype.hasOwnProperty.call(ERROR_KIND_KEYS, code)) {
      return ERROR_KIND_KEYS[code];
    }
    return "error.kind.unknown";
  }

  var marker = document.getElementById("profile-marker");
  var approvalSlot = document.getElementById("approval-slot");
  var form = document.getElementById("composer");
  var input = document.getElementById("message");
  var sendButton = document.querySelector("#composer button[type=submit]");
  var ws = null;
  var pendingImages = [];
  var MAX_IMAGES = 4;
  var reconnectDelayMs = 1000;

  // ---- composer completion (`/` commands, `@` file mentions) ----
  //
  // The candidate universes are the SERVER's: commands ride the session
  // summary, files ride `GET /api/workspace/tree` (one directory at a time,
  // the same face the file panel reads). Matching itself is pure and lives in
  // `complete.js`, mirroring the TUI's `complete.rs` split.
  var completionEl = document.getElementById("completion");
  var slashCatalog = [];
  var completion = { rows: [], selected: 0, context: null, entries: [], prefix: "" };

  // Turn-in-flight and stop debounce ride turn_started / turn_completed.
  var turnRunning = false;
  var stopPending = false;

  // The open AskUserQuestion dialog: rendered from the streamed tool_call
  // frame, answered with a question_answer frame. It lives on <body>, outside
  // the transcript, so the turn window never affects it.
  var questionDialog = null;

  // CONTROL PLANE — pure data. The approval card is rendered into
  // #approval-slot (outside the scrollable transcript), so the turn window
  // cannot take it away; `sent` / `settled` are the F-1 split (an answer
  // frame going out is not the authoritative decision).
  var pendingApproval = null;

  var model = ShadowModel.create();
  var renderer = ShadowRender.create({
    onLoadEarlier: function () {
      loadEarlier();
    },
    onRetryTurn: function (turn) {
      retryTurn(turn);
    }
  });
  // The presentation tier: one container attribute, CSS does the folding.
  var density = ShadowDensity.create({
    onChange: function (mode) {
      syncDensityButtons(mode);
      // The tier is TWO things at once: a container attribute (the stylesheet
      // decides the fold's look) and a renderer input (it decides WHICH turns
      // fold, which tool bodies open by default). Writing only the attribute
      // was why three of the four tiers looked identical (measured: identical
      // visible-turn counts under compact/standard/detailed).
      if (typeof renderer !== "undefined" && renderer !== null) {
        renderer.setTier(mode);
      }
      if (settings !== null && settings !== undefined) {
        settings.sync("mode", mode);
      }
    }
  });

  // The switcher is a segmented control: `aria-pressed` on the active tier is
  // both the visual state and the accessible one.
  function syncDensityButtons(mode) {
    var buttons = document.querySelectorAll("#density-switch button");
    for (var i = 0; i < buttons.length; i += 1) {
      buttons[i].setAttribute("aria-pressed", buttons[i].getAttribute("data-mode") === mode ? "true" : "false");
    }
  }

  Array.prototype.forEach.call(
    document.querySelectorAll("#density-switch button"),
    function (button) {
      button.addEventListener("click", function () {
        density.apply(button.getAttribute("data-mode"));
      });
    }
  );
  syncDensityButtons(density.mode());
  renderer.setTier(density.mode());

  // ---- layout ----------------------------------------------------------
  // Two independently closable columns, with the reader's choice persisted
  // and the viewport supplying only a default.
  var layout = ShadowLayout.create();

  // ---- settings panel --------------------------------------------------
  // The three decisions live in their own modules; the panel only reflects
  // them. `null` when the markup is missing (an older cached page), in which
  // case every `settings.*` call below is a no-op.
  var settings = ShadowSettings.create();

  // ---- theme -----------------------------------------------------------
  // Three preferences, one resolved scheme. `ShadowTheme` writes BOTH the
  // token attribute and `color-scheme`; the second is what keeps native chrome
  // (scrollbars, radios) in the same scheme as the palette.
  var theme = ShadowTheme.create({
    // `onChange` fires once DURING creation, before the assignment above
    // completes — so it must use its own arguments, never the `theme` binding
    // (reading it there is a ReferenceError-shaped crash that blanks the page).
    onChange: function (scheme, preference) {
      if (settings !== null) {
        settings.sync("theme", preference);
      }
      themeScheme = scheme;
    }
  });
  var themeScheme = "";

  // The fold timing: when a finished turn collapses. `completion` is the
  // default; `next_input` keeps the newest turn open until the operator sends
  // the next message, so the last answer can be read in place.
  var FOLD_TIMING_KEY = "shadow.webui.foldTiming";
  var foldTiming = "completion";
  try {
    var storedFold = globalThis.localStorage.getItem(FOLD_TIMING_KEY);
    if (storedFold === "next_input") {
      foldTiming = storedFold;
    }
  } catch (err) {
    // A privacy mode can throw; the default stands.
  }
  function persistFoldTiming(value) {
    try {
      globalThis.localStorage.setItem(FOLD_TIMING_KEY, value);
    } catch (err) {
      // Same reason.
    }
  }
  renderer.setFoldTiming(foldTiming);

  // The panel's initial state and its four change handlers. One writer per
  // decision: the panel reflects the module, never the other way round.
  if (settings !== null) {
    settings.sync("lang", i18n.lang());
    settings.sync("mode", density.mode());
    settings.sync("fold", foldTiming);
    settings.onChange("theme", function (value) {
      theme.set(value);
    });
    settings.onChange("lang", function (value) {
      switchLanguage(value);
    });
    settings.onChange("mode", function (value) {
      density.apply(value);
    });
    settings.onChange("fold", function (value) {
      foldTiming = value;
      persistFoldTiming(value);
      renderer.setFoldTiming(value);
    });
  }

  // Language switching is a RE-RENDER, not a reload: a reload would drop the
  // draft and the expanded turns. Order matters — the tables are swapped
  // first, then every face that holds text is rebuilt from the model.
  function switchLanguage(next) {
    i18n.set(next);
    localizeDocument();
    // `localizeDocument` writes every `data-i18n-attr` from its static key, so
    // the two column switches — whose label depends on whether the column is
    // open — are left saying "collapse" on a collapsed column. The layout
    // re-applies its own state to them.
    layout.refreshLabels();
    if (settings !== null) {
      settings.sync("lang", i18n.lang());
    }
    sessions.render();
    renderRail();
    renderComposerModel(currentModelName);
    renderComposerEffort(currentEffort);
    renderApproval();
    renderQueue();
    renderAttachments();
    renderSendButton();
    syncConnState(connectedState);
    // `schedule` (not `draw`): every rendered label lives in the model, and a
    // schedule is what re-reads it. A bare `draw()` would find no pending
    // model and silently leave the timeline in the old language.
    renderer.schedule(model);
  }

  var currentModelName = "";
  var currentEffort = "";
  var connectedState = "disconnected";
  // The token rides the URL query (?token=...), the same one the WS handshake
  // uses. Every history request goes through the sessions module, so there is
  // one place that builds a URL — and therefore one place that adds the token.
  var serveToken = new URLSearchParams(location.search).get("token") || "";
  // The right rail: changes/files/output. It is fed from the SAME frame path
  // as the transcript (tool_call / tool_result), so the two can never disagree
  // about what a turn did. A change card's head locates its tool card
  // (design spec §3.16.3): the model owns the call id → block mapping.
  var rail = ShadowRail.create({
    onLocateChange: function (callId) {
      var block = model.findToolBlock(callId);
      if (block !== null) {
        renderer.locate(model, block.id);
      }
    },
    // The file panel walks one directory at a time: expanding a row asks for
    // exactly that level. A directory that cannot be listed (a permission
    // error, or one level past the server's entry ceiling) marks ITS OWN row,
    // so the rest of the tree stays usable.
    onLoadDir: function (path, done) {
      function settled() {
        renderRail();
        if (typeof done === "function") {
          done();
        }
      }
      sessions
        .tree(path, {
          onError: function () {
            rail.failLevel(path);
            settled();
          }
        })
        .then(function (body) {
          if (body === null) {
            return null;
          }
          rail.setLevel(path, Array.isArray(body.entries) ? body.entries : []);
          settled();
          return null;
        });
    }
  });

  function renderRail() {
    var mount = document.getElementById("rail-body");
    if (mount !== null) {
      rail.render(mount);
      applyRailTab();
    }
  }

  // The tab strip selects a panel by putting `data-active` on it. Panels are
  // all built once (so each keeps its own scroll), only one is displayed.
  var activeRailPanel = "rail-changes";
  function applyRailTab() {
    var panels = document.querySelectorAll("#rail-body > .rail-panel");
    for (var i = 0; i < panels.length; i += 1) {
      panels[i].setAttribute("data-active", panels[i].id === activeRailPanel ? "true" : "false");
    }
  }


  // The topbar heading names the session being read. The label comes from the
  // SIDEBAR's own projection (`displayTitle`), never a second derivation: the
  // first prompt is often a harness envelope, and a heading that re-derived
  // the raw string read `<skill name="init"> # init …` where the list said
  // "Skill: init".
  function renderHeading(text) {
    var heading = document.getElementById("session-heading");
    if (heading === null) {
      return;
    }
    var label = typeof text === "string" ? text : "";
    heading.textContent = label === "" ? t("app.brand") : label;
    heading.setAttribute("title", heading.textContent);
  }

  var sessions = ShadowSessions.create({
    token: serveToken,
    onOpen: function (sessionId) {
      return replay(sessionId);
    },
    onHeading: function (title) {
      renderHeading(title);
    },
    onError: function (error) {
      pushNotice(t("notice.sessionListFailed", { reason: (error && error.code) || "unavailable" }), "notice");
    }
  });

  // Every mutation lands in the model, then one batched reconciliation runs.
  function flush() {
    renderer.schedule(model);
  }

  function pushNotice(text, level) {
    model.push("notice", { text: text, level: level || "info" });
    flush();
  }

  // Projects one injected `<system-reminder>` body onto the operator's view:
  // the envelope exists so the MODEL can tell harness injections from the
  // reader's own words, and rendering it put `<system-reminder>` and
  // `Contents of hook feedback from …:` into a transcript whose only reader is
  // a person.
  //
  // Mirrors `shadow_protocol::display_reminder_body` — the Rust side owns the
  // authoritative projection (the TUI consumes it); this is the same three
  // stems, kept here because the browser has no way to call into Rust and a
  // second round trip per event would be worse than the duplication. A body
  // with no envelope passes through unchanged, so text that merely MENTIONS
  // the tag is never mutilated.
  var REMINDER_OPEN = "<system-reminder>\nContents of ";
  var REMINDER_CLOSE = "\n</system-reminder>";

  function unpackReminder(content) {
    var text = typeof content === "string" ? content : "";
    if (text.indexOf(REMINDER_OPEN) !== 0) {
      return { label: null, body: text };
    }
    var rest = text.slice(REMINDER_OPEN.length);
    if (rest.slice(-REMINDER_CLOSE.length) === REMINDER_CLOSE) {
      rest = rest.slice(0, -REMINDER_CLOSE.length);
    }
    var label = null;
    var body = rest;
    var feedbackStem = "hook feedback from ";
    var contextStem = "hook context from ";
    var hookSuffix = " hook:";
    if (rest.indexOf(feedbackStem) === 0) {
      var afterFeedback = rest.slice(feedbackStem.length);
      var at = afterFeedback.indexOf(hookSuffix);
      if (at >= 0) {
        label = afterFeedback.slice(0, at);
        body = afterFeedback.slice(at + hookSuffix.length);
      } else {
        body = afterFeedback;
      }
    } else if (rest.indexOf(contextStem) === 0) {
      var afterContext = rest.slice(contextStem.length);
      var ctxAt = afterContext.indexOf(hookSuffix);
      if (ctxAt >= 0) {
        label = afterContext.slice(0, ctxAt);
        body = afterContext.slice(ctxAt + hookSuffix.length);
      } else {
        // The `user_prompt_submit` additional-context face spells the stem
        // `… from <label>:<body>` (colon, no space). Split at the FIRST colon:
        // that is the label/body delimiter for every current label
        // (`module#hook`, `config`), so the body's own colons survive. Mirrors
        // the Rust `display_reminder_body` exactly.
        var colon = afterContext.indexOf(":");
        if (colon >= 0) {
          label = afterContext.slice(0, colon);
          body = afterContext.slice(colon + 1);
        } else {
          body = afterContext;
        }
      }
    } else {
      // The lazy instruction channel: `<path>:\n\n<body>`.
      var nl = rest.indexOf(":\n");
      if (nl >= 0) {
        label = rest.slice(0, nl);
        body = rest.slice(nl + 2);
      }
    }
    return { label: label, body: body.replace(/^\n+/, "").replace(/\s+$/, "") };
  }

  // One hook's feedback: the plugin attribution plus the body's own lines.
  // A one-line body keeps its text on the headline; a multi-line body (a
  // `code-quality` run's findings) becomes a headline naming the count and one
  // notice row per line — the same shape the TUI's notice details render.
  function pushHookFeedbackNotice(kind) {
    var unpacked = unpackReminder(kind.content);
    var attribution = unpacked.label || kind.hook || "?";
    var lines = unpacked.body === "" ? [] : unpacked.body.split("\n");
    lines = lines.filter(function (line) {
      return line.trim() !== "";
    });
    if (lines.length === 0) {
      pushNotice(t("notice.hookFeedback", { hook: attribution }));
      return;
    }
    if (lines.length === 1) {
      pushNotice(
        t("notice.hookFeedback", { hook: attribution }) + " — " + lines[0]
      );
      return;
    }
    pushNotice(
      t("notice.hookFeedbackLines", { hook: attribution, count: lines.length })
    );
    for (var i = 0; i < lines.length; i += 1) {
      pushNotice(lines[i]);
    }
  }

  // A frame this client has no face for. It is a protocol detail, so it rides
  // the debug drawer (when one is open and the session emits rows) instead of
  // becoming a transcript line the reader has to scroll past.
  function traceEvent(event) {
    if (!debugAvailable || !debugOpen) {
      return;
    }
    appendDebugRow("event  " + (event.seq === undefined ? "-" : event.seq) + "  " + event.type);
  }

  // The ONE live region (design spec §7): state changes are announced, the
  // streaming text never is. Announcing per-token makes the session unusable
  // with a screen reader, which is why the transcript carries no `aria-live`.
  function announce(key, params) {
    var node = document.getElementById("live-status");
    if (node === null) {
      return;
    }
    node.textContent = t(key, params);
  }

  // The send/stop button is ONE element with four states —
  // idle (Send), running (Stop), stopping (Stop… disabled), disconnected
  // (Send disabled). The state rides the event stream and the connection;
  // the input stays editable in every state (an in-turn submit is a steer).
  // The steer strip: one queued interjection at a time (the server's own slot
  // semantics), visible until the next provider request consumes it.
  var queuedSteer = null;

  function renderQueue() {
    var queue = document.getElementById("queue");
    if (queue === null) {
      return;
    }
    if (queuedSteer === null) {
      queue.textContent = "";
      queue.hidden = true;
      return;
    }
    queue.hidden = false;
    queue.textContent = "";
    var label = document.createElement("span");
    label.className = "queue-label";
    label.textContent = t("queue.label");
    var text = document.createElement("span");
    text.className = "queue-text";
    text.textContent = queuedSteer;
    var note = document.createElement("span");
    note.className = "queue-note";
    note.textContent = t("queue.note");
    queue.appendChild(label);
    queue.appendChild(text);
    queue.appendChild(note);
  }

  // ONE button with four states, drawn as icons: a paper plane (idle) and a
  // stop square (running). The label lives in `aria-label` and `title` — a
  // 32px square with the word 发送 in it was both wider than it looked and the
  // reason the toolbar read as two different control weights.
  function renderSendButton() {
    var connected = ws && ws.readyState === WebSocket.OPEN;
    var state = "idle";
    var key = "composer.sendAria";
    if (!connected) {
      state = "disabled";
      key = "composer.sendAria";
    } else if (stopPending) {
      state = "stopping";
      key = "composer.stoppingAria";
    } else if (turnRunning) {
      state = "running";
      key = "composer.stopAria";
    }
    sendButton.disabled = state === "disabled" || state === "stopping";
    sendButton.setAttribute("data-state", state);
    var label = t(key);
    sendButton.setAttribute("aria-label", label);
    sendButton.setAttribute("title", label);
    var hidden = sendButton.querySelector(".visually-hidden");
    if (hidden !== null) {
      hidden.textContent = t(state === "running" ? "composer.stop" : state === "stopping" ? "composer.stopping" : "composer.send");
    }
  }

  // ---- approval card (control plane, rendered outside the transcript) ----

  // Draws #approval-slot from `pendingApproval`. Pure projection: the data is
  // the only state, so a re-render (reconnect, settle) cannot lose it.
  function renderApproval() {
    if (approvalSlot === null) {
      return;
    }
    approvalSlot.textContent = "";
    if (pendingApproval === null) {
      return;
    }
    var entry = pendingApproval;
    var card = document.createElement("div");
    card.className = entry.settled ? "approval-card" : "approval-card pending";
    var head = document.createElement("div");
    head.className = "approval-head";
    var name = document.createElement("span");
    name.className = "approval-tool";
    name.textContent = entry.tool;
    var kindLabel = document.createElement("span");
    kindLabel.className = "approval-kind";
    kindLabel.textContent = entry.permissionKind;
    var status = document.createElement("span");
    status.className = entry.settled ? "approval-status " + entry.outcome : "approval-status";
    status.textContent = entry.settled
      ? t("approval." + entry.outcome)
      : t("approval.pending");
    if (!entry.settled) {
      // The strip says WHY the card is here, not just that it is pending:
      // "等待" alone reads as a status pill, not an instruction.
      approvalSlot.setAttribute("data-pending", "true");
      head.setAttribute("aria-label", t("approval.needsYou"));
    } else {
      approvalSlot.removeAttribute("data-pending");
    }
    head.appendChild(name);
    head.appendChild(kindLabel);
    head.appendChild(status);
    card.appendChild(head);
    var body = document.createElement("pre");
    body.className = "approval-text";
    body.textContent = entry.text;
    card.appendChild(body);
    if (!entry.settled) {
      var actions = document.createElement("div");
      actions.className = "approval-actions";
      var deny = document.createElement("button");
      deny.type = "button";
      deny.className = "approval-deny";
      deny.textContent = t("approval.deny");
      var allow = document.createElement("button");
      allow.type = "button";
      allow.textContent = t("approval.allow");
      deny.addEventListener("click", function () {
        sendApprovalDecision(false);
      });
      allow.addEventListener("click", function () {
        sendApprovalDecision(true);
      });
      actions.appendChild(deny);
      actions.appendChild(allow);
      card.appendChild(actions);
      // Keyboard face (design spec §3.13): Enter allows, Esc denies, Tab
      // cycles BETWEEN these two buttons. It rides the same send path as the
      // clicks — a second, parallel path would eventually diverge. Tab is
      // trapped because a card that hands focus back to the page makes
      // "answer this" optional, and the parked turn waits forever.
      card.addEventListener("keydown", function (ev) {
        if (pendingApproval === null || pendingApproval.settled) {
          return;
        }
        if (ev.key === "Enter") {
          ev.preventDefault();
          sendApprovalDecision(true);
        } else if (ev.key === "Escape") {
          ev.preventDefault();
          sendApprovalDecision(false);
        } else if (ev.key === "Tab") {
          ev.preventDefault();
          var next = document.activeElement === deny ? allow : deny;
          next.focus();
        }
      });
      // Focus the deny button first: the safe default is the focused one.
      deny.focus();
    }
    approvalSlot.appendChild(card);
  }

  // The answer frame goes out once; the buttons lock until the authoritative
  // decision frame settles the card (another tab may have answered first).
  function sendApprovalDecision(allowDecision) {
    if (
      pendingApproval === null ||
      pendingApproval.sent ||
      pendingApproval.settled ||
      !ws ||
      ws.readyState !== WebSocket.OPEN
    ) {
      return;
    }
    pendingApproval.sent = true;
    renderApproval();
    ws.send(JSON.stringify({ type: "approval", allow: allowDecision }));
  }

  // The single settle sink for the decision frame and both fallback arms.
  function settleApprovalCard(outcome) {
    if (pendingApproval === null) {
      return;
    }
    pendingApproval.settled = true;
    pendingApproval.outcome = outcome;
    renderApproval();
    pendingApproval = null;
  }

  // Opens the single open ask. A SETTLED stale entry no longer blocks a live
  // ask's card (the F-3 revision).
  function openApprovalCard(tool, permissionKind, text) {
    if (pendingApproval && !pendingApproval.settled) {
      // Single flight means at most one open ask; a second request frame
      // must never render a second undecided card.
      return;
    }
    pendingApproval = {
      tool: tool,
      permissionKind: permissionKind,
      text: text,
      sent: false,
      settled: false,
      outcome: ""
    };
    renderApproval();
  }

  // The decision frame settles the card — this tab's own answer included.
  function resolveApprovalCard(tool, allowed) {
    var entry = pendingApproval;
    if (!entry || entry.settled || entry.tool !== tool) {
      return;
    }
    settleApprovalCard(allowed ? "allowed" : "denied");
  }

  // The turn ended (or the connection dropped) with an unsettled card: the
  // server already denied the parked ask, so the card settles to the same
  // state the server took.
  function expireApprovalCards() {
    var entry = pendingApproval;
    if (!entry || entry.settled) {
      return;
    }
    settleApprovalCard("denied");
  }

  // ---- question dialog (body-level modal, outside the transcript) ----

  function openQuestionDialog(callId, questions) {
    closeQuestionDialog();
    // The payload rides an untrusted tool_call frame: a non-array `questions`
    // must not throw mid-render and leave a dead body without a dialog.
    if (!Array.isArray(questions)) {
      pushNotice(t("notice.malformedQuestion"), "notice");
      return;
    }
    var dialog = document.createElement("div");
    dialog.className = "qdialog";
    // Dialog semantics: announced as a modal, focus enters the first option,
    // Tab cycles inside, Escape is Decline (the same frame the button sends).
    dialog.setAttribute("role", "dialog");
    dialog.setAttribute("aria-modal", "true");
    dialog.setAttribute("aria-label", t("question.label"));
    // The question body is its own scroll container: `.qdialog` caps its
    // height and never scrolls, so the action row stays put while a long
    // payload scrolls. Without this split a maximum payload grows past the
    // top of the viewport and the first questions cannot be reached at all.
    var body = document.createElement("div");
    body.className = "qbody";
    questions.forEach(function (q, qIndex) {
      // The inner options list is model-produced raw JSON validated only when
      // the tool runs, so a non-array here must degrade to a notice like the
      // outer guard.
      if (!Array.isArray(q.options)) {
        pushNotice(t("notice.malformedQuestion"), "notice");
        return;
      }
      var block = document.createElement("div");
      block.className = "qquestion";
      var title = document.createElement("div");
      title.className = "qtitle";
      title.textContent = qIndex + 1 + ". " + q.question;
      block.appendChild(title);
      q.options.forEach(function (opt) {
        var row = document.createElement("label");
        row.className = "qoption";
        var radio = document.createElement("input");
        radio.type = q.multiSelect ? "checkbox" : "radio";
        radio.name = "q" + qIndex;
        radio.value = opt.label;
        row.appendChild(radio);
        var text = document.createElement("span");
        text.textContent = opt.label + " — " + opt.description;
        row.appendChild(text);
        block.appendChild(row);
      });
      var other = document.createElement("label");
      other.className = "qoption qother";
      var otherInput = document.createElement("input");
      otherInput.type = q.multiSelect ? "checkbox" : "radio";
      otherInput.name = "q" + qIndex;
      otherInput.value = "__other__";
      other.appendChild(otherInput);
      var otherText = document.createElement("input");
      otherText.type = "text";
      otherText.className = "qother-text";
      otherText.placeholder = t("question.otherPlaceholder");
      other.appendChild(otherText);
      block.appendChild(other);
      body.appendChild(block);
    });
    dialog.appendChild(body);
    var actions = document.createElement("div");
    actions.className = "qactions";
    // The queue can hold more than one parked ask (a parent turn and a
    // subagent share the gate); the badge names the advertised front.
    var pendingTotal = 0;
    questions.forEach(function (q) {
      if (Array.isArray(q.options)) {
        pendingTotal += 1;
      }
    });
    var backlog = document.createElement("div");
    backlog.className = "qbacklog";
    backlog.textContent = t("question.backlog", { total: pendingTotal });
    actions.appendChild(backlog);
    var submit = document.createElement("button");
    submit.type = "button";
    submit.textContent = t("question.submit");
    var decline = document.createElement("button");
    decline.type = "button";
    decline.className = "qdecline";
    decline.textContent = t("question.decline");
    actions.appendChild(submit);
    actions.appendChild(decline);
    dialog.appendChild(actions);
    document.body.appendChild(dialog);
    questionDialog = { callId: callId, questions: questions, root: dialog };

    // Raw per-question input: the SERVER assembles the outcome through the
    // core single-source builder, so this face never re-implements the text.
    function collectAnswers() {
      var answers = [];
      questions.forEach(function (q, qIndex) {
        if (!Array.isArray(q.options)) {
          return;
        }
        var picked = []
          .slice.call(dialog.querySelectorAll('input[name="q' + qIndex + '"]:checked'))
          .map(function (node) {
            return node.value;
          });
        var selected = picked.filter(function (value) {
          return value !== "__other__";
        });
        var otherSelected = picked.indexOf("__other__") >= 0;
        var otherText = dialog.querySelector(
          ".qquestion:nth-of-type(" + (qIndex + 1) + ") .qother-text"
        );
        var otherValue = otherText ? otherText.value : "";
        if (selected.length || otherSelected || otherValue.trim()) {
          answers.push({
            question: q.question,
            selected: selected,
            other_selected: otherSelected,
            other_text: otherValue
          });
        }
      });
      return answers;
    }

    // One shared send face for both buttons: the dialog and the approval card
    // both guard ws.readyState, so a disconnected answer fails LOUDLY instead
    // of vanishing into a closed socket.
    function sendQuestionAnswer(frame) {
      if (!ws || ws.readyState !== WebSocket.OPEN) {
        pushNotice(t("notice.notConnected"), "notice");
        return false;
      }
      ws.send(JSON.stringify(frame));
      return true;
    }

    submit.addEventListener("click", function () {
      var answers = collectAnswers();
      if (
        !sendQuestionAnswer({
          type: "question_answer",
          call_id: questionDialog.callId,
          answers: answers
        })
      ) {
        return;
      }
      model.push("user", { text: t("notice.questionAnswered") });
      flush();
      closeQuestionDialog();
    });
    decline.addEventListener("click", function () {
      if (
        !sendQuestionAnswer({
          type: "question_answer",
          call_id: questionDialog.callId,
          decline: true
        })
      ) {
        return;
      }
      model.push("user", { text: t("notice.questionDeclined") });
      flush();
      closeQuestionDialog();
    });

    // Focus enters the first option; Tab cycles; Escape routes to Decline —
    // one code path, so the disconnected notice matches the click exactly.
    var focusables = dialog.querySelectorAll("input, button");
    if (focusables.length) {
      focusables[0].focus();
    }
    dialog.addEventListener("keydown", function (ev) {
      if (ev.key === "Escape") {
        ev.preventDefault();
        decline.click();
      } else if (ev.key === "Tab") {
        var at = Array.prototype.indexOf.call(focusables, document.activeElement);
        if (at < 0) {
          focusables[0].focus();
        } else if (!ev.shiftKey && at === focusables.length - 1) {
          focusables[0].focus();
        } else if (ev.shiftKey && at === 0) {
          focusables[focusables.length - 1].focus();
        } else {
          return;
        }
        ev.preventDefault();
      }
    });
  }

  function closeQuestionDialog() {
    if (questionDialog) {
      document.body.removeChild(questionDialog.root);
      questionDialog = null;
    }
  }

  // ---- tool blocks (model-backed; no node handles in the control plane) ----

  function openToolCard(callId, toolName, toolArguments) {
    // One card per call_id: a duplicate tool_call frame must not orphan the
    // first card as an eternal "running" badge.
    if (callId && model.findToolBlock(callId) !== null) {
      return;
    }
    model.closeStreaming();
    model.push("tool", {
      callId: callId || "",
      toolName: toolName,
      arguments: toolArguments,
      status: "running",
      durationMs: null,
      resultRows: []
    });
    flush();
  }

  // Settles the block one call_id maps to. False means "no block": the frame's
  // caller falls back to a plain notice line.
  // The raw result text for a face that shows the whole body (the rail's
  // output panel). Unlike the transcript's preview rows this is NOT truncated:
  // the panel does its own fold, and a truncated body there would be a lie.
  function toolResultText(kind) {
    var reference = kind.reference;
    if (typeof reference === "string") {
      return reference;
    }
    if (reference && typeof reference === "object") {
      if (typeof reference.path === "string") {
        return reference.path;
      }
      if (typeof reference.media_type === "string") {
        return "[" + reference.media_type + "]";
      }
    }
    return "";
  }

  function settleToolCard(callId, kind) {
    var block = callId ? model.findToolBlock(callId) : null;
    if (block === null) {
      return false;
    }
    var ok = kind.ok !== false;
    block.data.status = ok ? "ok" : "failed";
    block.data.durationMs = typeof kind.duration_ms === "number" ? kind.duration_ms : null;
    block.data.resultRows = toolResultRows(kind.reference);
    return true;
  }

  // The result body's three wire forms: an inline string previews head-only,
  // a spilled object names its file path, an image object names its media
  // type. No reference: no rows.
  var TOOL_RESULT_PREVIEW_LINES = 10;
  function toolResultRows(reference) {
    if (typeof reference === "string") {
      var lines = reference.split("\n");
      // A trailing newline is the common shape of command output, not an
      // extra line.
      if (lines.length > 1 && lines[lines.length - 1] === "") {
        lines.pop();
      }
      if (lines.length > TOOL_RESULT_PREVIEW_LINES) {
        var rest = lines.length - TOOL_RESULT_PREVIEW_LINES;
        return lines
          .slice(0, TOOL_RESULT_PREVIEW_LINES)
          .concat([t("tool.result.moreLines", { count: rest })]);
      }
      return lines;
    }
    if (reference && reference.type === "image") {
      return [t("tool.result.image", { mediaType: reference.media_type || "image" })];
    }
    if (reference && reference.path) {
      return [t("tool.result.spilled", { path: reference.path })];
    }
    return [];
  }

  // The turn-end sweep: a card still running at the boundary missed its
  // result frame — settle it to the honest interrupted state instead of an
  // eternal badge. Deliberately NOT fired on disconnect: the turn may still be
  // live server-side.
  function sweepRunningToolCards(turn) {
    if (turn === null) {
      return;
    }
    turn.blocks.forEach(function (block) {
      if (block.kind === "tool" && block.data.status === "running") {
        block.data.status = "interrupted";
      }
    });
  }

  // ---- session meta / connection state ----

  // The session-meta face. Three facts ride it:
  //   - `startup_profile`, for the minimal marker;
  //   - `debug_level`, which decides whether the debug entry exists AT ALL;
  //   - `project_lock`, the OTHER live writable shadow processes on this
  //     project (REQ-SHADOW-052).
  //
  // A debug button that can only ever say "this session emits no debug rows"
  // is noise in every session nobody is debugging (the default level is
  // `silent`). `trace` / `verbose` are the levels that emit rows, so those are
  // the levels that get an entry — the same rule the debug channel itself
  // follows (`debug: None` at silent/off).
  function loadMeta() {
    fetch("/meta")
      .then(function (r) {
        return r.ok ? r.json() : null;
      })
      .then(function (meta) {
        if (!meta) {
          return;
        }
        if (meta.startup_profile === "minimal") {
          marker.hidden = false;
        }
        applyDebugAvailability(meta.debug_level);
        applyProjectLock(meta.project_lock);
        // The meta face is a fetch, so everything it drives settles later
        // than `load`. This marker is how a caller (and the browser gate)
        // knows the settled state was reached instead of racing it.
        document.body.dataset.metaLoaded = "true";
      })
      .catch(function () {
        /* the marker is cosmetic; offline stays hidden */
      });
  }

  // `debugAvailable` gates three things: the topbar entry, the settings row,
  // and the `[seq] type` rows that used to land in the transcript as noise.
  var debugAvailable = false;

  function applyDebugAvailability(level) {
    var available = level === "trace" || level === "verbose";
    debugAvailable = available;
    if (debugToggle !== null) {
      debugToggle.hidden = !available;
    }
    var group = document.getElementById("settings-debug-group");
    if (group !== null) {
      group.hidden = !available;
    }
    var levelNode = document.getElementById("settings-debug-level");
    if (levelNode !== null) {
      levelNode.textContent = typeof level === "string" ? "debug.level = " + level : "";
    }
  }

  // REQ-SHADOW-052: the project-lock banner. `/meta` sends structured holders
  // (`pid` / `surface` / `mode` / `started_at`), never a sentence, so the
  // wording and the language stay on this side. An empty or absent list means
  // this process is alone — the banner stays hidden and costs no layout.
  function applyProjectLock(holders) {
    var node = document.getElementById("project-lock");
    if (node === null) {
      return;
    }
    if (!Array.isArray(holders) || holders.length === 0) {
      node.textContent = "";
      node.hidden = true;
      return;
    }
    var described = holders.map(function (holder) {
      return t("lock.holder", {
        pid: holder.pid,
        surface: holder.surface,
        mode: holder.mode,
        started: holder.started_at
      });
    });
    node.textContent =
      described.length === 1
        ? t("lock.banner.one", { holder: described[0] })
        : t("lock.banner.many", { count: described.length, holders: described.join("; ") });
    node.hidden = false;
  }

  // The connection state is a DOT with an accessible name (operator request):
  // the word cost 49px of a 280px column to say what the colour says. The
  // button stays clickable — clicking it requests an immediate reconnect.
  //
  // Three states, not two: a drop that is being retried is not the same fact
  // as a drop that needs an operator action, and the retry delay is up to 15s.
  function syncConnState(state) {
    connectedState = state;
    var node = document.getElementById("conn-state");
    if (node === null) {
      return;
    }
    node.setAttribute("data-state", state);
    var key = "conn." + state;
    var text = t(key);
    node.setAttribute("aria-label", text);
    node.setAttribute("title", text);
    var visible = document.getElementById("conn-label");
    if (visible !== null) {
      visible.textContent = text;
    }
  }

  function setState(state) {
    syncConnState(state);
  }

  // Clicking the dot retries immediately instead of waiting for the backoff.
  // A socket that is already open has nothing to retry: a click then just
  // re-renders, which is honest (the state did not change).
  function requestReconnect() {
    if (ws !== null && (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING)) {
      return;
    }
    if (reconnectTimer !== null) {
      globalThis.clearTimeout(reconnectTimer);
      reconnectTimer = null;
    }
    // A socket still in CLOSING cannot be reused, and its `onclose` would arm
    // a SECOND backoff after this call already opened a replacement — two
    // live sockets, both writing the same model. Detach it first.
    if (ws !== null) {
      ws.onopen = null;
      ws.onmessage = null;
      ws.onclose = null;
      try {
        ws.close();
      } catch (err) {
        // Already closed: nothing to release.
      }
    }
    reconnectDelayMs = 1000;
    connect();
  }

  // A connection failure has THREE causes, and the old UI showed one word for
  // all of them ("disconnected"): a bad token, a serve that is not running,
  // and a transient drop. The first two need an operator action, so they get
  // their own notice instead of an endless retry loop that looks like a hang.
  //
  // The distinction comes from the HTTP surface, not the socket: an
  // unauthenticated `/api/sessions` answers 401 while an absent server refuses
  // the connection outright.
  var authProbeDone = false;
  // The reconnect timer. A manual retry (clicking the dot) must cancel the
  // pending backoff, or the two paths open two sockets (measured once).
  var reconnectTimer = null;

  function showNotice(kind, text) {
    var node = document.getElementById("history-notice");
    if (node === null) {
      return;
    }
    node.textContent = text;
    node.hidden = false;
    node.setAttribute("data-kind", kind);
  }

  function probeFailure() {
    if (authProbeDone) {
      return Promise.resolve(null);
    }
    authProbeDone = true;
    return fetch("/api/sessions", { credentials: "omit" })
      .then(function (response) {
        if (response.status === 401) {
          showNotice("auth", t("conn.authFailed"));
        }
        return null;
      })
      .catch(function () {
        showNotice("unreachable", t("conn.unreachable"));
        return null;
      });
  }

  var connButton = document.getElementById("conn-state");
  if (connButton !== null) {
    connButton.addEventListener("click", requestReconnect);
  }
  // A viewport change re-applies the layout DEFAULTS for a reader who never
  // chose; a pinned column keeps the reader's own choice.
  var relayoutTimer = null;
  globalThis.addEventListener("resize", function () {
    if (relayoutTimer !== null) {
      globalThis.clearTimeout(relayoutTimer);
    }
    relayoutTimer = globalThis.setTimeout(function () {
      relayoutTimer = null;
      layout.relayout();
    }, 120);
  });

  // ---- debug panel ----

  var debugToggle = document.getElementById("debug-toggle");
  var debugPanel = document.getElementById("debug-panel");
  var debugState = document.getElementById("debug-state");
  var debugRows = document.getElementById("debug-rows");
  var MAX_DEBUG_ROWS = 200;
  var debugWs = null;
  var debugOpen = false;

  function setDebugState(label, connected) {
    if (!debugState) {
      return;
    }
    debugState.textContent = label;
    debugState.className = "state " + (connected ? "connected" : "disconnected");
  }

  function appendDebugRow(text, gap) {
    if (!debugRows || !debugPanel || debugPanel.hidden) {
      return;
    }
    var row = document.createElement("li");
    if (gap) {
      row.className = "gap";
    }
    row.textContent = text;
    debugRows.appendChild(row);
    while (debugRows.childElementCount > MAX_DEBUG_ROWS) {
      debugRows.removeChild(debugRows.firstElementChild);
    }
    debugRows.scrollTop = debugRows.scrollHeight;
  }

  function closeDebugSocket() {
    if (debugWs) {
      debugWs.onclose = null;
      debugWs.close();
      debugWs = null;
    }
    setDebugState(t("debug.closed"), false);
  }

  function openDebugSocket() {
    var proto = location.protocol === "https:" ? "wss:" : "ws:";
    var url = proto + "//" + location.host + "/ws/debug";
    var token = new URLSearchParams(location.search).get("token");
    if (token) {
      url += "?token=" + encodeURIComponent(token);
    }
    setDebugState(t("debug.connecting"), false);
    debugWs = new WebSocket(url);
    debugWs.onopen = function () {
      setDebugState(t("debug.connected"), true);
    };
    debugWs.onmessage = function (frame) {
      var row;
      try {
        row = JSON.parse(frame.data);
      } catch (err) {
        return;
      }
      if (row.type === "debug_gap") {
        appendDebugRow(t("debug.gap", { count: row.dropped }), true);
        return;
      }
      if (row.type === "debug_unavailable") {
        appendDebugRow(row.reason || t("debug.unavailable"), true);
        return;
      }
      if (row.type !== "debug") {
        return;
      }
      var fields = "";
      if (row.fields && row.fields.length) {
        fields =
          " " +
          row.fields
            .map(function (f) {
              return f.key + "=" + f.value;
            })
            .join(" ");
      }
      appendDebugRow(row.channel + " " + row.message + fields, false);
    };
    debugWs.onclose = function () {
      // A silent session closes right after its explanation; say so instead
      // of flipping to "closed" the way a real failure would.
      setDebugState(t("debug.closed"), false);
    };
  }

  // Three close paths — the header X, the mask, and Escape — plus focus
  // restoration. The old panel had NONE of them: it was a fixed drawer that
  // covered the right rail, and the only exit was the same topbar button,
  // which is exactly what a reader stops seeing once the drawer is open.
  var debugMask = document.getElementById("debug-mask");
  var debugClose = document.getElementById("debug-close");
  var debugTrigger = null;

  function openDebug(trigger) {
    if (!debugPanel) {
      return;
    }
    debugTrigger = trigger || debugToggle || null;
    debugOpen = true;
    debugPanel.hidden = false;
    if (debugMask !== null) {
      debugMask.hidden = false;
    }
    if (debugToggle !== null) {
      debugToggle.setAttribute("aria-expanded", "true");
    }
    if (debugClose !== null) {
      debugClose.focus();
    }
    openDebugSocket();
  }

  function closeDebug() {
    if (!debugPanel || !debugOpen) {
      return;
    }
    debugOpen = false;
    debugPanel.hidden = true;
    if (debugMask !== null) {
      debugMask.hidden = true;
    }
    if (debugToggle !== null) {
      debugToggle.setAttribute("aria-expanded", "false");
    }
    closeDebugSocket();
    // A trigger inside a hidden subtree (the settings row, when the drawer was
    // opened from there and the settings panel closed itself) cannot take
    // focus: fall back to the topbar entry instead of dropping the reader on
    // <body>.
    var target = debugTrigger;
    if (target === null || !target.isConnected || target.offsetParent === null) {
      target = debugToggle !== null && debugToggle.offsetParent !== null ? debugToggle : null;
    }
    if (target !== null) {
      target.focus();
    }
    debugTrigger = null;
  }

  if (debugToggle && debugPanel) {
    debugToggle.addEventListener("click", function () {
      if (debugOpen) {
        closeDebug();
      } else {
        openDebug(debugToggle);
      }
    });
  }
  if (debugClose !== null) {
    debugClose.addEventListener("click", closeDebug);
  }
  if (debugMask !== null) {
    debugMask.addEventListener("click", closeDebug);
  }
  // Opening the debug drawer from the settings row closes the settings panel
  // first: two dialogs stacked on a phone leave no way back to the page.
  var settingsOpenDebug = document.getElementById("settings-open-debug");
  if (settingsOpenDebug !== null) {
    settingsOpenDebug.addEventListener("click", function () {
      if (settings !== null) {
        settings.hide();
      }
      openDebug(settingsOpenDebug);
    });
  }
  // One document-level Escape handler for every layer, outermost first. The
  // settings panel stops its own Escape while it holds focus; this covers the
  // debug drawer and the completion menu.
  document.addEventListener("keydown", function (ev) {
    if (ev.key !== "Escape") {
      return;
    }
    if (debugOpen) {
      ev.preventDefault();
      closeDebug();
      return;
    }
    if (completionOpen()) {
      ev.preventDefault();
      closeCompletion();
    }
  });

  // The pinned background band (see `delegations.js`): a detached child's
  // start record never reaches a client, so this is fed by the summary poll.
  function renderDelegations(delegations) {
    ShadowDelegations.render(document.getElementById("delegations"), delegations);
  }

  // ---- wire frames → model ----

  function handleSessionState(event) {
    if (Array.isArray(event.delegations)) {
      // The pinned background band (TUI parity): a DETACHED delegation's own
      // `subagent_start` record never reaches a client, so this poll is the
      // only place a background child is visible. Rendered outside the
      // transcript, so the turn window can never trim it away.
      renderDelegations(event.delegations);
    }
    if (Array.isArray(event.slash)) {
      // The server's own catalog: the `/` menu lists exactly what `submit`
      // can dispatch, so an offered row can always run.
      slashCatalog = event.slash;
    }
    if (event.context && typeof event.context === "object") {
      renderContextRing(event.context.used, event.context.window);
    }
    renderComposerEffort(event.effort);
    turnRunning = event.turn_in_flight === true;
    stopPending = false;
    renderSendButton();
    if (event.turn_in_flight === true) {
      // Reconnecting into a running turn: its first half is broadcast-only
      // until the batch lands at turn end, so say so instead of showing a
      // silently truncated turn.
      historyNotice(t("history.runningTurn"));
    } else {
      historyNotice("");
    }
    if (event.pending_approval) {
      openApprovalCard(
        event.pending_approval.tool,
        event.pending_approval.permission_kind,
        event.pending_approval.text
      );
    }
    if (typeof event.pending_approval_count === "number" && event.pending_approval_count > 1) {
      pushNotice(t("notice.queueBacklog", { count: event.pending_approval_count }));
    }
    if (event.pending_question && event.pending_question.questions) {
      openQuestionDialog(event.pending_question.call_id, event.pending_question.questions);
    }
    if (typeof event.pending_question_count === "number" && event.pending_question_count > 1) {
      pushNotice(t("notice.questionBacklog", { count: event.pending_question_count }));
    }
  }

  // One frame → model mutations. The chain keeps the wire vocabulary in one
  // place; every arm ends in `flush()` so a frame never leaves the DOM behind
  // the model.
  //
  // `replay` is true while the timeline is being rebuilt from a session file.
  // Two rules differ there:
  //   - a `user_prompt` DOES render (live, the composer already drew it);
  //   - an event this client has no face for is SKIPPED, not reported — a
  //     replayed window carries the whole vocabulary, and the old
  //     `[seq] type` fallback turned one replay into a wall of noise.

  // A child-origin payload frame belongs to the subagent row, never to the
  // parent timeline: rendering it inline would interleave two conversations,
  // and the child's payload never persists, so a reload would silently
  // disagree with the live view. The row keeps a bounded activity tail plus
  // the two counters the design names (`read` = "files read"; any other call
  // adds to the tool-call count).
  //
  // Projects one child event onto the TUI's semantic faces (contract 213's
  // `stream_face_lines`): the markers are the same glyphs, so the two faces
  // describe a child identically.
  function subagentFace(event, kind) {
    switch (event.type) {
      case "text_delta":
      case "assistant_text":
        return kind.text ? { face: "text", text: String(kind.text) } : null;
      case "reasoning_delta":
      case "reasoning_text":
        return kind.text ? { face: "reasoning", text: String(kind.text) } : null;
      case "tool_call":
        return {
          face: "action",
          text: String(kind.tool_name || "tool") + (toolArgumentHint(kind.arguments) || "")
        };
      case "tool_result":
        return {
          face: "result",
          text: String(kind.tool_name || "tool") + " " + (kind.ok === false ? "failed" : "ok")
        };
      case "error":
        return { face: "failure", text: String(kind.message || "error") };
      default:
        return null;
    }
  }

  // One short argument hint for an action face: the command for bash, the
  // path for a file tool. Never the whole JSON — this is a one-line row.
  function toolArgumentHint(args) {
    if (args === null || typeof args !== "object") {
      return "";
    }
    if (typeof args.command === "string") {
      return " " + args.command.slice(0, 80);
    }
    if (typeof args.path === "string") {
      return " " + args.path.slice(0, 80);
    }
    if (typeof args.pattern === "string") {
      return " " + args.pattern.slice(0, 80);
    }
    return "";
  }

  function noteSubagentActivity(subagentId, event, kind) {
    var block = model.findSubagentBlock(subagentId);
    if (block === null) {
      return;
    }
    var data = block.data;
    if (event.type === "tool_call") {
      data.counted = true;
      data.toolCalls = (data.toolCalls || 0) + 1;
      if (kind.tool_name === "read") {
        data.filesRead = (data.filesRead || 0) + 1;
      }
    }
    ShadowDelegations.pushActivity(data, subagentFace(event, kind));
    flush();
  }

  function handleEvent(event, replay) {
    var kind = event.kind || {};
    // The single source for "which turn is this frame in": a child frame's
    // `turn_id` is the child's own id, so it must not open a turn (contract
    // 187; see `ShadowModel::frameTurnId`).
    var turnId = ShadowModel.frameTurnId(event);
    // Child attribution (contract 187): a subagent's payload — text, tool
    // calls, errors — is live-only and never reaches the session file. It
    // belongs to the subagent ROW (counts), not to the parent timeline;
    // rendering it inline would interleave two conversations and, worse, the
    // same history would look different after a reload. Lifecycle and usage
    // frames are the exception: they persist and they build the row.
    var origin = event.origin !== null && typeof event.origin === "object" ? event.origin : null;
    var childOriginId = ShadowModel.childOriginId(event);
    if (
      childOriginId !== "" &&
      event.type !== "subagent_start" &&
      event.type !== "subagent_stop" &&
      event.type !== "subagent_usage"
    ) {
      noteSubagentActivity(childOriginId, event, kind);
      return;
    }
    if (event.type === "turn_started") {
      turnRunning = true;
      stopPending = false;
      renderSendButton();
      if (!replay) {
        announce("status.turnStarted");
      }
      model.startTurn(turnId, event.seq);
    } else if (event.type === "turn_completed") {
      turnRunning = false;
      stopPending = false;
      // The boundary means any queued interjection has been consumed (or the
      // turn ended without one); leaving the strip up would claim a pending
      // message that no longer exists.
      if (queuedSteer !== null) {
        queuedSteer = null;
        renderQueue();
      }
      renderSendButton();
      if (!replay) {
        announce("status.turnEnded");
      }
      historyNotice("");
      expireApprovalCards();
      if (!replay) {
        // The turn's batch is on disk now: replace the live-rendered blocks
        // with the file version (a reconnect mid-turn only saw the broadcast
        // half). No-op when nothing is past the anchor.
        topUp();
      }
      var settled = model.settleTurn(turnId, event.seq);
      // The turn boundary sweeps unresolved tool cards to "interrupted" and
      // closes the streaming block so the next turn opens a fresh one.
      sweepRunningToolCards(settled);
      model.closeStreaming();
    } else if (event.type === "permission_request" && kind.decision === "ask" && !replay) {
        // A replayed ask is history, not a live question: opening the slot for
        // it would show a pending-looking card for a decision already made.
      if (!pendingApproval || pendingApproval.settled) {
        pushNotice(t("notice.waitingApproval", { tool: kind.tool || "?" }));
      }
      announce("status.waitingApproval", { tool: kind.tool || "?" });
      openApprovalCard(kind.tool || "?", kind.permission_kind || "", kind.text || "");
    } else if (event.type === "permission_granted" && !replay) {
      resolveApprovalCard(kind.tool || "?", true);
    } else if (event.type === "permission_denied" && !replay) {
      resolveApprovalCard(kind.tool || "?", false);
    } else if (event.type === "tool_call" && kind.tool_name === "AskUserQuestion" && !replay) {
      openQuestionDialog(kind.call_id, (kind.arguments || {}).questions || []);
      announce("status.waitingQuestion");
      pushNotice(t("notice.askingQuestion"));
    } else if (event.type === "tool_call") {
      openToolCard(kind.call_id || "", kind.tool_name || "tool", kind.arguments);
      if (!replay) {
        // A replayed tool call is already represented by its (persisted)
        // result rows; re-deriving the rail from history would duplicate every
        // card. The rail follows LIVE calls only, plus the replay's file list.
        rail.noteToolCall(kind.tool_name || "", kind.call_id || "", kind.arguments);
        renderRail();
      }
    } else if (event.type === "tool_call_started") {
      // A live card already shows the running state, so the frame is
      // consumed by it. With no card there is nothing to draw: the frame is a
      // protocol detail, not something the reader asked to see.
      if (!kind.call_id || model.findToolBlock(kind.call_id) === null) {
        traceEvent(event);
        model.closeStreaming();
      }
    } else if (
      event.type === "tool_result" &&
      questionDialog &&
      kind.call_id === questionDialog.callId
    ) {
      // The question this dialog serves has its result (another tab may have
      // answered): close so a stale dialog can never re-submit.
      closeQuestionDialog();
    } else if (event.type === "tool_result") {
      rail.noteToolResult(kind.call_id, kind.ok, toolResultText(kind));
      renderRail();
      if (!settleToolCard(kind.call_id, kind)) {
        // The result's own card is not on screen (its call came from an
        // earlier window, or from before this client connected). Say THAT —
        // in the reader's language and without a wire sequence number.
        if (kind.ok === false) {
          pushNotice(
            t("notice.orphanToolFailure", { tool: kind.tool_name || "tool" }),
            "error"
          );
        }
        traceEvent(event);
      }
      if (kind.notice && kind.notice.kind === "cwd_reset") {
        pushNotice(t("notice.cwdReset", { dir: kind.notice.dir || "" }));
      }
    } else if (event.type === "reasoning_delta") {
      // Reasoning is a first-class block (design spec §3.8): every delta
      // grows one collapsible row instead of becoming its own transcript
      // line, which is what flooded the timeline before.
      model.appendText("reasoning", kind.text || "", turnId);
    } else if (event.type === "reasoning_text") {
      // The whole-block form a replay or a provider that reports reasoning
      // once delivers; same face, same row.
      model.push("reasoning", { text: kind.text || "", open: false }, turnId);
    } else if (event.type === "steer") {
      // The server accepted the interjection. Show WHICH text landed: a
      // message typed mid-turn otherwise looks identical to a sent one, and
      // the reader cannot tell whether it took effect.
      queuedSteer = kind.instruction || "";
      renderQueue();
    } else if (event.type === "turn_usage") {
      // Cache-hit rate is this repository's headline invariant, so the usage
      // report becomes turn metadata (a tail pill), never a transcript block:
      // a block would fold away with the body.
      model.setUsage(
        {
          prompt_cache_hit_tokens: kind.prompt_cache_hit_tokens,
          prompt_cache_miss_tokens: kind.prompt_cache_miss_tokens,
          completion_tokens: kind.completion_tokens
        },
        turnId
      );
    } else if (event.type === "text_delta") {
      model.appendText("assistant", kind.text || "", turnId);
    } else if (event.type === "assistant_text") {
      // The whole-block form. This is what a session FILE holds: contract 155
      // merges a contiguous delta run into one `assistant_text` line at the
      // write boundary, so replay never sees `text_delta`. Without this arm a
      // replayed turn shows the prompts and no answers.
      model.push("assistant", { text: kind.text || "", open: false }, turnId);
      model.closeStreaming();
    } else if (event.type === "user_prompt") {
      // Live, the server echoes a prompt the composer already rendered. On
      // replay there is no composer paint to rely on: the prompt IS the turn's
      // first block. `display_text` is the display face; `text` is the model
      // face (a prompt can carry harness-only prefixes).
      if (replay) {
        var shown = typeof kind.display_text === "string" && kind.display_text !== ""
          ? kind.display_text
          : kind.text || "";
        // The clock the bubble shows is the PROMPT's own time, not the
        // replay's: an old conversation must not read as this morning's.
        var promptedAt = typeof event.ts === "string" ? Date.parse(event.ts) : NaN;
        model.push(
          "user",
          isNaN(promptedAt) ? { text: shown } : { text: shown, at: promptedAt },
          turnId
        );
      }
      model.closeStreaming();
    } else if (event.type === "error") {
      // The answer error frame closes the dialog it serves; the server's
      // rejection texts name call_ids in backticks, so the guard closes the
      // open dialog when the message mentions its id.
      if (
        questionDialog &&
        kind.kind === "question" &&
        kind.message &&
        kind.message.indexOf("`" + questionDialog.callId + "`") >= 0
      ) {
        closeQuestionDialog();
      }
      model.closeStreaming();
      // The CLASS is a code (design spec §3.18.3) and gets translated; the
      // message is the provider's own words and stays exactly as received —
      // translating an error body would hide the string an operator greps
      // for in the provider's docs.
      var errorLabel = t(errorKindKey(kind.kind));
      model.push(
        "error",
        {
          text: errorLabel + ": " + (kind.message || ""),
          // Without the raw code the reader cannot tell an upstream failure
          // from a client-side one once the label is translated.
          code: typeof kind.kind === "string" ? kind.kind : ""
        },
        turnId
      );
    } else if (event.type === "subagent_start") {
      var startedId = kind.subagent_id || childOriginId;
      if (startedId !== "" && model.findSubagentBlock(startedId) === null) {
        model.push(
          "subagent",
          {
            agentName: kind.agent_name || "?",
            subagentId: startedId,
            depth: typeof kind.depth === "number" ? kind.depth : 0,
            status: "running",
            usage: null,
            counted: false,
            filesRead: 0,
            toolCalls: 0,
            activity: []
          },
          turnId
        );
      }
    } else if (event.type === "subagent_usage") {
      // Usage carries no id of its own: it rides the child's origin and is
      // emitted right before the stop. A detached child's start may be
      // missing from this client's window, so the row is opened here if
      // needed rather than dropping the rollup.
      var usageId = childOriginId;
      var usageBlock = usageId === "" ? null : model.findSubagentBlock(usageId);
      if (usageBlock === null) {
        usageBlock = model.push(
          "subagent",
          {
            agentName: (origin && origin.agent_name) || "?",
            subagentId: usageId,
            depth: (origin && origin.depth) || 0,
            status: "running",
            usage: null,
            counted: false,
            filesRead: 0,
            toolCalls: 0,
            activity: []
          },
          turnId
        );
      }
      usageBlock.data.usage = {
        rounds: typeof kind.rounds === "number" ? kind.rounds : 0,
        durationMs: typeof kind.duration_ms === "number" ? kind.duration_ms : 0
      };
    } else if (event.type === "subagent_stop") {
      var stopId = kind.subagent_id || childOriginId;
      var stopBlock = stopId === "" ? null : model.findSubagentBlock(stopId);
      if (stopBlock !== null) {
        stopBlock.data.status = kind.ok === false ? "failed" : "ok";
      }
    } else if (event.type === "hook_context_injected") {
      // A hook (Lua plugin or config) injected context the model received.
      // Before this arm the whole kind fell through to `traceEvent`, so the
      // Web UI could not tell a configured plugin from a silent one — the
      // exact question a reader opens the transcript to answer. The body is
      // model-facing (`<system-reminder>`-wrapped); the visible line carries
      // the plugin and what it said, never the envelope.
      pushHookFeedbackNotice(kind);
    } else if (event.type === "lsp_diagnostics_injected") {
      // The language server reported findings into the model's next request.
      // Same reasoning as the hook arm: without this row a project with a
      // misconfigured server and one with no server look identical.
      var lspHeadline =
        typeof kind.summary === "string" && kind.summary !== ""
          ? t("notice.lspDiagnostics", {
              server: kind.server || "?",
              summary: kind.summary
            })
          : t("notice.lspDiagnosticsBare", { server: kind.server || "?" });
      pushNotice(lspHeadline);
      if (Array.isArray(kind.preview)) {
        for (var pi = 0; pi < kind.preview.length; pi += 1) {
          pushNotice(String(kind.preview[pi]));
        }
      }
    } else if (event.type === "lua_run_report") {
      // The plugin tool's cost shape ONLY. The wire carries the error body and
      // the script's terminal text too, and the TUI contract forbids either
      // from becoming timeline content (they stay in the session JSONL where a
      // post-mortem reads them).
      var runOutcome =
        kind.ok === true
          ? "ok"
          : typeof kind.error_kind === "string"
            ? kind.error_kind + " failure"
            : "failed";
      var cpu =
        typeof kind.cpu_ms === "number" ? " · cpu " + kind.cpu_ms + "ms" : "";
      pushNotice(
        typeof kind.wall_ms === "number" && kind.wall_ms > 0
          ? t("notice.pluginRunCost", {
              tool: kind.tool || "?",
              outcome: runOutcome,
              wall: kind.wall_ms,
              cpu: cpu
            })
          : t("notice.pluginRun", { tool: kind.tool || "?", outcome: runOutcome })
      );
    } else if (event.type === "hook_failed") {
      // A hook raised, timed out or returned a bad type. The operation's own
      // outcome flowed elsewhere, so this row exists only to make the failure
      // itself visible.
      pushNotice(
        t("notice.hookFailed", {
          hook: kind.hook || "?",
          event: kind.event || "?",
          reason: kind.reason || ""
        }),
        "error"
      );
    } else if (event.seq !== undefined && !replay) {
      // Not consumed by a dedicated face. It goes to the DEBUG drawer, never
      // into the transcript: `[1847] bash failed` is a protocol line with zero
      // information for a reader, and the design spec forbids the transcript
      // becoming a protocol dump. With no debug drawer open it is dropped —
      // silently, because a reader who did not ask to debug does not need to
      // be told that an internal frame had no face.
      traceEvent(event);
      model.closeStreaming();
    }
    flush();
  }

  // ---- history replay (design spec Phase 3, proposal §4.2 方案 B) ----
  //
  // A page load or a reconnect starts with an EMPTY timeline, and the session
  // file is the only complete record of what happened. Two steps, in order:
  //
  //   1. replay the newest window (`?limit=200`, no anchor) and rebuild;
  //   2. keep appending live frames, and top up from the file when a turn
  //      completes — a reconnect MID-turn only saw the frames that were
  //      broadcast, and the file version of that turn is authoritative.
  //
  // The cursor is the FILE seq (`first_seq` / `last_seq` from the response),
  // never a wire seq: the server renumbers frames on the way out, so a wire
  // seq used as a paging anchor requests a window that does not exist.
  var replayAnchor = null;
  var replayInFlight = false;
  // Frames that arrived while a replay was rebuilding the timeline.
  var pendingFrames = [];

  // The loaded history window, oldest first. Paging prepends a page to it and
  // rebuilds from the whole list: the model has no "insert turns at the
  // front" face, and a rebuild is the only way to keep block order honest.
  var historyEvents = [];
  var historyFirstSeq = null;
  var historyHasMoreBefore = false;
  var EARLIER_STEP = 30;
  var earlierInFlight = false;

  function historyNotice(text) {
    var node = document.getElementById("history-notice");
    if (node === null) {
      return;
    }
    if (typeof text === "string" && text !== "") {
      node.textContent = text;
      node.hidden = false;
    } else {
      node.textContent = "";
      node.hidden = true;
    }
  }

  // Replays one window's events into the model. `events` are `Event` JSON
  // (file shape: the discriminator is `kind.type`); live frames carry a
  // flattened top-level `type` as well, so normalizing here lets both feed the
  // same handler.
  function applyEvents(events) {
    for (var i = 0; i < events.length; i += 1) {
      var event = events[i];
      if (event === null || typeof event !== "object") {
        continue;
      }
      if (typeof event.type !== "string" && event.kind && typeof event.kind.type === "string") {
        event.type = event.kind.type;
      }
      handleEvent(event, true);
    }
  }

  // Rebuilds the whole timeline from the newest window of `sessionId`.
  function replay(sessionId) {
    if (typeof sessionId !== "string" || sessionId === "") {
      return Promise.resolve(null);
    }
    replayInFlight = true;
    return sessions
      .window(sessionId, null)
      .then(function (body) {
        // The id names the conversation: the renderer keys its disclosure
        // overrides by it, because turn ids restart at `turn-1` per session.
        model.reset(sessionId);
        expireApprovalCards();
        historyEvents = Array.isArray(body.events) ? body.events : [];
        applyEvents(historyEvents);
        replayAnchor = typeof body.last_seq === "number" ? body.last_seq : null;
        historyFirstSeq = typeof body.first_seq === "number" ? body.first_seq : null;
        historyHasMoreBefore = body.has_more_before === true;
        renderer.setEarlierAvailable(historyHasMoreBefore);
        replayAnchor = typeof body.last_seq === "number" ? body.last_seq : null;
        // The rebuilt timeline may end mid-turn (a crash, or a reconnect into
        // a running turn): keep the streaming affordances honest.
        turnRunning = false;
        renderSendButton();
        flush();
        return body;
      })
      .catch(function (error) {
        replayAnchor = null;
        model.reset(sessionId);
        flush();
        historyNotice(
          error && error.code === "no_session_store"
            ? t("history.unavailable")
            : t("history.loadFailed", { reason: (error && error.code) || "error" })
        );
        return null;
      })
      .then(function (body) {
        replayInFlight = false;
        // Drain in arrival order. The reset already ran, so these land on top
        // of the rebuilt timeline exactly as they would have live.
        drainPending();
        return body;
      });
  }

  // Applies the frames buffered while a rebuild was in flight, in arrival
  // order. A timer cannot guarantee that order; this can.
  function drainPending() {
    while (pendingFrames.length > 0) {
      handleEvent(pendingFrames.shift());
    }
  }

  // The "earlier turns" action's NETWORK stage (design spec §5, P1-4):
  // revealing turns already in memory is the renderer's own job, so reaching
  // here means the window is fully open and the store still has more.
  function loadEarlier() {
    if (!historyHasMoreBefore || historyFirstSeq === null || earlierInFlight) {
      return;
    }
    loadOlderPage();
  }

  // Prepends one page of older events. The cursor is the file's `first_seq`
  // (never a wire seq), and the model is rebuilt from the whole loaded list:
  // blocks must stay in file order, and the model has no front-insertion face.
  function loadOlderPage() {
    var sessionId = sessions.currentId();
    if (sessionId === null) {
      return;
    }
    earlierInFlight = true;
    replayInFlight = true;
    var running = model.timeline.current;
    var carried = model.timeline.turns.slice();
    var before = historyFirstSeq;
    sessions
      .window(sessionId, { before: before, limit: 200 })
      .then(function (body) {
        var older = Array.isArray(body.events) ? body.events : [];
        if (older.length === 0) {
          historyHasMoreBefore = false;
          renderer.setEarlierAvailable(false);
          return;
        }
        var known = {};
        historyEvents.forEach(function (event) {
          if (event && typeof event.turn_id === "string") {
            known[event.turn_id] = true;
          }
        });
        var added = 0;
        older.forEach(function (event) {
          if (event && typeof event.turn_id === "string" && known[event.turn_id] !== true) {
            known[event.turn_id] = true;
            added += 1;
          }
        });
        historyEvents = older.concat(historyEvents);
        if (typeof body.first_seq === "number") {
          historyFirstSeq = body.first_seq;
        }
        historyHasMoreBefore = body.has_more_before === true;
        model.reset();
        applyEvents(historyEvents);
        // A turn rendered live but not yet on disk (the running one, or a turn
        // written after the replay anchor) is not in the file page; dropping
        // it would erase what the reader is watching.
        var rebuilt = {};
        historyEvents.forEach(function (event) {
          if (event && typeof event.turn_id === "string" && event.turn_id !== "") {
            rebuilt[event.turn_id] = true;
          }
        });
        carried.forEach(function (turn) {
          if (rebuilt[turn.id] !== true) {
            model.timeline.turns.push(turn);
          }
        });
        if (running !== null && model.findTurn(running.id) === running) {
          // It was carried (not on disk) and it is still the newest turn: the
          // streaming affordances keep pointing at it.
          model.timeline.current = running;
        }
        // The turns just loaded must be VISIBLE: growing the window by the
        // number of new turns keeps everything already on screen on screen.
        model.expandWindow(added > 0 ? added : EARLIER_STEP);
        renderer.setEarlierAvailable(historyHasMoreBefore);
        flush();
      })
      .catch(function (error) {
        historyNotice(t("history.loadFailed", { reason: (error && error.code) || "error" }));
      })
      .then(function () {
        earlierInFlight = false;
        replayInFlight = false;
        drainPending();
      });
  }

  // Replaces the live-rendered blocks of the turns in `events` with the file
  // version. Grouped by turn id and appended in file order: these are the
  // newest events, so appending keeps the timeline sorted.
  function topUpApply(events) {
    var groups = [];
    var index = {};
    events.forEach(function (event) {
      var turnId = typeof event.turn_id === "string" ? event.turn_id : "";
      if (turnId === "") {
        return;
      }
      if (!Object.prototype.hasOwnProperty.call(index, turnId)) {
        index[turnId] = groups.length;
        groups.push({ id: turnId, events: [] });
      }
      groups[index[turnId]].events.push(event);
    });
    groups.forEach(function (group) {
      model.removeTurn(group.id);
      applyEvents(group.events);
    });
  }

  // `?after=<anchor>` — everything the file holds past what we replayed. Runs
  // after a turn boundary, because that is when the turn's batch lands on disk
  // (the batch is written at turn end, not per event).
  function topUp() {
    var sessionId = sessions.currentId();
    if (sessionId === null || replayAnchor === null) {
      return;
    }
    sessions
      .window(sessionId, { after: replayAnchor, limit: 500 })
      .then(function (body) {
        var events = Array.isArray(body.events) ? body.events : [];
        if (events.length > 0) {
          topUpApply(events);
        }
        if (typeof body.last_seq === "number") {
          replayAnchor = body.last_seq;
        }
        flush();
        if (body.has_more_after === true) {
          // More than one page landed while we were away: keep going, bounded
          // by the same page size (each response advances the anchor).
          topUp();
        }
      })
      .catch(function () {
        // A failed top-up leaves the live-rendered blocks in place; the next
        // replay (reconnect or reload) rebuilds from the file anyway.
      });
  }

  function connect() {
    var proto = location.protocol === "https:" ? "wss:" : "ws:";
    var url = proto + "//" + location.host + "/ws";
    var token = new URLSearchParams(location.search).get("token");
    if (token) {
      url += "?token=" + encodeURIComponent(token);
    }
    ws = new WebSocket(url);
    // Attempting a connection is a third state: not "connected", and not the
    // "disconnected" that asks the reader to do something.
    setState("connecting");

    ws.onopen = function () {
      setState("connected");
      reconnectDelayMs = 1000;
      // A successful handshake clears a stale failure notice (the operator may
      // have restarted serve, or fixed the token).
      var notice = document.getElementById("history-notice");
      if (notice !== null && notice.getAttribute("data-kind") !== null) {
        notice.hidden = true;
        notice.textContent = "";
        notice.removeAttribute("data-kind");
      }
      renderSendButton();
      // Order matters: the list first (so the sidebar and `currentId` exist),
      // then the replay. Live frames arriving during the fetch are applied on
      // top and the replay's `reset()` would drop them, so the replay is
      // issued before any frame is processed — `replayInFlight` makes the
      // frame path wait for it instead of racing it.
      sessions.load().then(function () {
        var current = sessions.current();
        if (current !== null) {
          renderComposerModel(current.model);
        }
        return replay(sessions.currentId());
      });
    };

    ws.onmessage = function (frame) {
      var event;
      try {
        event = JSON.parse(frame.data);
      } catch (err) {
        return;
      }
      // The session-state summary frame — a control frame (no seq, not an
      // Event) sent once per connection. It restores the button state and
      // re-renders a pending ask the connection missed.
      if (event.type === "session_state") {
        handleSessionState(event);
        return;
      }
      if (replayInFlight) {
        // A frame arriving while the timeline is being rebuilt would be wiped
        // by the replay's `reset()` (or drawn twice). Buffer it and drain in
        // arrival order when the replay lands: the whole design rests on
        // "history first, then live", and a timer would not guarantee it (a
        // timer can fire before a pending fetch resolves).
        pendingFrames.push(event);
        return;
      }
      handleEvent(event);
    };

    ws.onclose = function () {
      setState("disconnected");
      // A queued steer lives on the dead connection's turn: the strip must not
      // outlive it and pretend the message is still on its way.
      queuedSteer = null;
      renderQueue();
      // An unsettled approval card closes with the connection: the server's
      // disconnect fallback denied the parked ask.
      expireApprovalCards();
      // The question dialog rides the same face: its answer needs a live
      // socket. The authoritative pending state re-renders from the
      // reconnect's session_state.
      if (questionDialog) {
        closeQuestionDialog();
        pushNotice(t("notice.questionClosed"), "notice");
      }
      renderSendButton();
      // Probe once per page: a wrong token or a dead server will not fix
      // itself, and retrying in silence is exactly the "hang" the old UI
      // showed.
      probeFailure();
      // The retry is armed, so the honest state is "reconnecting", not
      // "disconnected": the reader is told whether to wait or to act, and the
      // probe's notice (bad token / serve not running) is what names the
      // action when there is one.
      setState("connecting");
      reconnectTimer = setTimeout(function () {
        reconnectTimer = null;
        connect();
      }, reconnectDelayMs);
      reconnectDelayMs = Math.min(reconnectDelayMs * 2, 15000);
    };
  }

  // ---- composer ----

  // Image attachments: picked through the file input or dropped onto the
  // composer; each file base64-encodes locally and rides one
  // user_input_image frame at submit. Four images per message max.
  // A chip is a filename, a size and a REMOVE ICON (a typed "x" reads as a
  // character of the filename at 12px, not as a control).
  var SVG_NS = "http://www.w3.org/2000/svg";

  function removeIcon() {
    var svg = document.createElementNS(SVG_NS, "svg");
    svg.setAttribute("viewBox", "0 0 16 16");
    svg.setAttribute("fill", "none");
    svg.setAttribute("stroke", "currentColor");
    svg.setAttribute("stroke-width", "1.5");
    svg.setAttribute("aria-hidden", "true");
    svg.setAttribute("focusable", "false");
    var path = document.createElementNS(SVG_NS, "path");
    path.setAttribute("d", "M4 4l8 8M12 4l-8 8");
    svg.appendChild(path);
    return svg;
  }

  function renderAttachments() {
    var holder = document.getElementById("attachments");
    if (holder === null) {
      return;
    }
    holder.textContent = "";
    pendingImages.forEach(function (img, index) {
      var chip = document.createElement("span");
      chip.className = "attachment";
      var name = document.createElement("span");
      name.className = "attachment-name";
      name.textContent = img.name + " (" + Math.round((img.bytes.length * 0.75) / 1024) + " KB)";
      var remove = document.createElement("button");
      remove.type = "button";
      remove.className = "attachment-remove";
      remove.appendChild(removeIcon());
      remove.setAttribute("aria-label", t("composer.removeImage", { name: img.name }));
      remove.setAttribute("title", t("composer.removeImage", { name: img.name }));
      remove.addEventListener("click", function () {
        pendingImages.splice(index, 1);
        renderAttachments();
      });
      chip.appendChild(name);
      chip.appendChild(remove);
      holder.appendChild(chip);
    });
  }

  function addFiles(files) {
    Array.prototype.forEach.call(files, function (file) {
      if (pendingImages.length >= MAX_IMAGES) {
        pushNotice(t("notice.images.max", { count: MAX_IMAGES }), "notice");
        return;
      }
      // The client gate mirrors the server's UPLOAD_MEDIA_TYPES whitelist:
      // the retired broad image-type prefix test let heic/webm-style types
      // through to a full read before the server rejected them. The byte
      // pre-check mirrors UPLOAD_MAX_BYTES (3.75 MB raw).
      if (["image/png", "image/jpeg", "image/gif", "image/webp"].indexOf(file.type) < 0) {
        pushNotice(t("notice.image.unsupported", { name: file.name }), "notice");
        return;
      }
      if (file.size > 3750000) {
        pushNotice(t("notice.image.tooLarge", { name: file.name }), "notice");
        return;
      }
      var reader = new FileReader();
      // The enqueue-point cap: the check above runs synchronously for every
      // file in a batch BEFORE any onload fires, so a 10-file drop would sail
      // asynchronous reads past a 4-slot limit without this second gate.
      reader.onload = function () {
        if (pendingImages.length >= MAX_IMAGES) {
          pushNotice(t("notice.images.max", { count: MAX_IMAGES }), "notice");
          return;
        }
        var dataUrl = String(reader.result || "");
        var base64 = dataUrl.slice(dataUrl.indexOf(",") + 1);
        pendingImages.push({ name: file.name, mediaType: file.type, bytes: base64 });
        renderAttachments();
      };
      // A failed read must be observable: the old shape silently dropped the
      // file and left the tray short of what the user dragged in.
      reader.onerror = function () {
        pushNotice(t("notice.image.unreadable", { name: file.name }), "notice");
      };
      reader.readAsDataURL(file);
    });
  }

  // ---- composer input (design spec §3.15) ----
  //
  // Three behaviours, each of which the old single-line <input> made
  // impossible:
  //   - Enter sends, Shift+Enter inserts a newline;
  //   - an Enter DURING IME composition confirms a candidate, never submits
  //     (a Chinese-input user would otherwise send half a sentence);
  //   - the field grows with its content up to the CSS cap.

  var imeComposing = false;
  // WebKit sends one extra `compositionend` + Enter pair with
  // `isComposing === false` right after a candidate is confirmed. Trusting the
  // flag alone sends half a sentence on macOS Safari/Chrome, so the guard is
  // a short window after composition ends — the same 500ms the design spec
  // names (and the same window the reference client uses).
  var imeJustEnded = 0;
  var IME_GUARD_MS = 500;

  function imeBlocking(ev) {
    if (imeComposing || ev.isComposing) {
      return true;
    }
    return Date.now() - imeJustEnded < IME_GUARD_MS;
  }

  input.addEventListener("compositionstart", function () {
    imeComposing = true;
  });
  input.addEventListener("compositionend", function () {
    imeComposing = false;
    imeJustEnded = Date.now();
  });

  function autoGrow() {
    // Reset first: `scrollHeight` only reflects content when the box is not
    // already stretched beyond it.
    input.style.height = "auto";
    input.style.height = input.scrollHeight + "px";
  }

  input.addEventListener("input", function () {
    autoGrow();
    refreshCompletion();
  });

  // ---- completion menu -------------------------------------------------
  //
  // One listbox over the composer. The caret's token decides everything:
  // `/` opens the command catalog the server advertised, `@` opens one
  // directory of the workspace tree. Navigation keys are claimed only while
  // the menu is open, so ordinary typing is untouched.

  function completionOpen() {
    return completion.rows.length > 0 && completionEl !== null && completionEl.hidden === false;
  }

  function closeCompletion() {
    completion.rows = [];
    completion.selected = 0;
    completion.context = null;
    input.removeAttribute("aria-activedescendant");
    if (completionEl !== null) {
      completionEl.hidden = true;
      completionEl.textContent = "";
    }
  }

  function renderCompletion() {
    if (completionEl === null) {
      return;
    }
    completionEl.textContent = "";
    if (completion.rows.length === 0) {
      completionEl.hidden = true;
      return;
    }
    for (var i = 0; i < completion.rows.length; i += 1) {
      var row = completion.rows[i];
      var option = document.createElement("div");
      option.className = "completion-row" + (i === completion.selected ? " selected" : "");
      option.setAttribute("role", "option");
      option.setAttribute("aria-selected", i === completion.selected ? "true" : "false");
      var label = document.createElement("span");
      label.className = "completion-label";
      label.textContent = row.label;
      option.appendChild(label);
      if (row.description) {
        var description = document.createElement("span");
        description.className = "completion-description";
        description.textContent = row.description;
        option.appendChild(description);
      }
      option.id = "completion-row-" + i;
      (function (index) {
        option.addEventListener("mousedown", function (ev) {
          // `mousedown`, not `click`: the click would land after the
          // textarea blurred, and the blur closes the menu.
          ev.preventDefault();
          completion.selected = index;
          applyCompletion();
        });
      })(i);
      completionEl.appendChild(option);
    }
    completionEl.hidden = false;
    syncCompletionSelection();
  }

  // Two things the old menu was missing, and both were measured against a
  // 12-row list inside a 264px scroller:
  //
  //   - the SELECTED row must be scrolled into view. Focus stays in the
  //     textarea (combobox pattern), so the browser never scrolls anything on
  //     its own: pressing ArrowDown eleven times moved the highlight to a row
  //     135px BELOW the menu's bottom edge, invisible and unreachable.
  //   - `aria-activedescendant` names the highlighted row, because the listbox
  //     never holds focus and a screen reader has no other way to follow it.
  function syncCompletionSelection() {
    if (completionEl === null) {
      return;
    }
    var rows = completionEl.querySelectorAll(".completion-row");
    for (var i = 0; i < rows.length; i += 1) {
      var selected = i === completion.selected;
      rows[i].classList.toggle("selected", selected);
      rows[i].setAttribute("aria-selected", selected ? "true" : "false");
    }
    var active = rows[completion.selected];
    if (!active) {
      input.removeAttribute("aria-activedescendant");
      return;
    }
    input.setAttribute("aria-activedescendant", active.id);
    active.scrollIntoView({ block: "nearest" });
  }

  // Recomputes the candidate list from the caret. Called on every input and
  // after each accepted row, so the menu never shows a stale prefix.
  function refreshCompletion() {
    var context = ShadowComplete.contextOf(input.value, input.selectionStart);
    if (context === null) {
      closeCompletion();
      return;
    }
    if (context.kind === "command") {
      completion.context = context;
      completion.rows = ShadowComplete.matchCommands(slashCatalog, context.query);
      completion.selected = 0;
      renderCompletion();
      return;
    }
    // `@`: the path typed so far may name directories; walk them through the
    // already-loaded levels, asking for the next one only when it is missing.
    var typed = context.query;
    var slash = typed.lastIndexOf("/");
    var dir = slash < 0 ? "" : typed.slice(0, slash);
    var query = slash < 0 ? typed : typed.slice(slash + 1);
    var entries = rail.filesAt(dir);
    if (entries === null) {
      // Not loaded yet: ask for it and let the answer re-run this refresh.
      rail.loadDir(dir, function () {
        refreshCompletion();
      });
      closeCompletion();
      return;
    }
    completion.context = context;
    completion.entries = entries;
    completion.prefix = dir;
    completion.rows = ShadowComplete.matchFiles(entries, dir, query);
    completion.selected = 0;
    renderCompletion();
  }

  function applyCompletion() {
    if (completion.rows.length === 0) {
      return;
    }
    var row = completion.rows[completion.selected];
    var applied = ShadowComplete.applyTo(input.value, completion.context, row.apply);
    input.value = applied.text;
    input.setSelectionRange(applied.caret, applied.caret);
    autoGrow();
    // A directory mention keeps descending: refresh against the new caret so
    // the next level's entries are offered without another keystroke.
    refreshCompletion();
  }

  input.addEventListener("keydown", function (ev) {
    if (!completionOpen()) {
      return;
    }
    // Every key the menu consumes is stopped here: the submit listener below
    // is a SECOND listener on the same element, and `preventDefault` alone
    // does not keep it from firing — the menu applying a row would submit it
    // in the same keystroke.
    if (ev.key === "ArrowDown" || ev.key === "ArrowUp" || ev.key === "PageDown" || ev.key === "PageUp" || ev.key === "Home" || ev.key === "End") {
      ev.preventDefault();
      ev.stopImmediatePropagation();
      var count = completion.rows.length;
      var next = completion.selected;
      if (ev.key === "ArrowDown") {
        next = (completion.selected + 1) % count;
      } else if (ev.key === "ArrowUp") {
        next = (completion.selected + count - 1) % count;
      } else if (ev.key === "PageDown") {
        next = Math.min(count - 1, completion.selected + 5);
      } else if (ev.key === "PageUp") {
        next = Math.max(0, completion.selected - 5);
      } else if (ev.key === "Home") {
        next = 0;
      } else {
        next = count - 1;
      }
      completion.selected = next;
      syncCompletionSelection();
      return;
    }
    if (ev.key === "Tab") {
      ev.preventDefault();
      ev.stopImmediatePropagation();
      applyCompletion();
      return;
    }
    if (ev.key === "Escape") {
      ev.preventDefault();
      ev.stopImmediatePropagation();
      closeCompletion();
      return;
    }
    if (ev.key === "Enter" && !imeBlocking(ev) && !ev.shiftKey) {
      // Enter takes the highlighted candidate; the NEXT Enter submits. Two
      // steps, because a command usually takes an argument the operator
      // wants to type first.
      ev.preventDefault();
      ev.stopImmediatePropagation();
      applyCompletion();
      return;
    }
    if (ev.key === "Enter" && ev.shiftKey) {
      // A newline ends the token the menu was filtering on.
      closeCompletion();
    }
  });

  // Enter submits, Shift+Enter breaks. The form's own submit handler (below)
  // does the actual send, so this only decides whether to send at all.
  input.addEventListener("keydown", function (ev) {
    if (ev.key !== "Enter") {
      return;
    }
    if (imeBlocking(ev)) {
      // Confirming an IME candidate: the keystroke belongs to the input method.
      return;
    }
    if (ev.shiftKey) {
      // Default behaviour inserts the newline; let it, then re-measure.
      globalThis.setTimeout(autoGrow, 0);
      return;
    }
    ev.preventDefault();
    if (typeof form.requestSubmit === "function") {
      form.requestSubmit();
    } else {
      form.dispatchEvent(new Event("submit", { cancelable: true }));
    }
  });

  // Pasting an image attaches it, exactly like picking the file. This is the
  // most common way a screenshot gets into a message, and the old composer
  // dropped it silently.
  input.addEventListener("paste", function (ev) {
    var items = ev.clipboardData ? ev.clipboardData.items : null;
    if (!items) {
      return;
    }
    var files = [];
    for (var i = 0; i < items.length; i += 1) {
      if (items[i].kind === "file") {
        var file = items[i].getAsFile();
        if (file !== null) {
          files.push(file);
        }
      }
    }
    if (files.length === 0) {
      return;
    }
    ev.preventDefault();
    addFiles(files);
  });

  document.getElementById("attach").addEventListener("click", function () {
    document.getElementById("image-input").click();
  });
  document.getElementById("image-input").addEventListener("change", function (ev) {
    addFiles(ev.target.files);
    ev.target.value = "";
  });
  form.addEventListener("dragover", function (ev) {
    ev.preventDefault();
  });
  form.addEventListener("drop", function (ev) {
    ev.preventDefault();
    if (ev.dataTransfer) {
      addFiles(ev.dataTransfer.files);
    }
  });

  // The running button is Stop — its click sends the cancel frame INSTEAD of
  // submitting (the input keeps steering through the form path). The
  // transient stopping state debounces a double click; the server side is
  // idempotent anyway.
  sendButton.addEventListener("click", function (ev) {
    if (ws && ws.readyState === WebSocket.OPEN && turnRunning && !stopPending) {
      ev.preventDefault();
      ws.send(JSON.stringify({ type: "cancel" }));
      stopPending = true;
      renderSendButton();
    }
  });

  form.addEventListener("submit", function (ev) {
    ev.preventDefault();
    var text = input.value.trim();
    if ((!text && !pendingImages.length) || !ws || ws.readyState !== WebSocket.OPEN) {
      return;
    }
    if (pendingImages.length) {
      ws.send(
        JSON.stringify({
          type: "user_input_image",
          text: text,
          images: pendingImages.map(function (img) {
            return { media_type: img.mediaType, data_base64: img.bytes };
          })
        })
      );
      model.push("user", { text: text + " [" + pendingImages.length + " image(s) attached]" });
      pendingImages = [];
      renderAttachments();
    } else {
      ws.send(JSON.stringify({ type: "user_input", text: text }));
      model.push("user", { text: text });
    }
    flush();
    input.value = "";
    closeCompletion();
  });

  // The context ring (design spec §3.15). `window === 0` is "not published
  // yet" — drawing 0% would claim a fresh context the agent never reported.
  // The thresholds are the TUI's (`ctx_warn` > 70%, `ctx_error` > 90%), so
  // the two faces cannot disagree about when a session is getting full.
  function compactTokens(value) {
    if (value >= 1000000) {
      return Math.round(value / 100000) / 10 + "M";
    }
    if (value >= 1000) {
      return Math.round(value / 1000) + "k";
    }
    return String(value);
  }

  function renderContextRing(used, window) {
    var ring = document.getElementById("context-ring");
    var text = document.getElementById("context-text");
    if (ring === null || text === null) {
      return;
    }
    // A zero WINDOW means "the agent has not published a reading" and the ring
    // stays hidden. `used === 0` is a different, truthful fact (an empty
    // context) and must still render as 0% of the real window.
    if (typeof window !== "number" || window <= 0) {
      ring.hidden = true;
      return;
    }
    var ratio = Math.min(1, Math.max(0, (typeof used === "number" ? used : 0) / window));
    ring.hidden = false;
    ring.style.setProperty("--ctx-ratio", String(ratio));
    ring.setAttribute(
      "data-level",
      ratio > 0.9 ? "error" : ratio > 0.7 ? "warn" : "ok"
    );
    text.textContent = t("composer.contextUsage", {
      percent: Math.round(ratio * 100) + "%",
      used: compactTokens(used),
      window: compactTokens(window)
    });
  }

  // Quick-start cards (design spec §5): a card that only LOOKS clickable is
  // worse than no card, so each one fills the composer and focuses it — the
  // operator still edits the prompt before sending.
  Array.prototype.forEach.call(
    document.querySelectorAll(".empty-card"),
    function (card) {
      card.addEventListener("click", function () {
        var key = card.getAttribute("data-prompt-key");
        if (key !== null && key !== "") {
          input.value = t(key);
        }
        input.focus();
        autoGrow();
      });
    }
  );

  // The read-only composer facts (design spec §3.15). The model comes from the
  // session list row (the store's own resolution), the effort from the
  // summary frame. Neither is a control: switching them needs a wire face and
  // a mid-session model swap, which would invalidate the cache prefix.
  function renderComposerModel(modelName) {
    var chip = document.getElementById("composer-model");
    if (chip === null) {
      return;
    }
    if (typeof modelName !== "string" || modelName === "") {
      chip.hidden = true;
      return;
    }
    chip.hidden = false;
    currentModelName = modelName;
    chip.textContent = t("composer.model", { model: modelName });
  }

  function renderComposerEffort(level) {
    var chip = document.getElementById("composer-effort");
    if (chip === null) {
      return;
    }
    if (typeof level !== "string" || level === "") {
      // An unconfigured effort renders no empty shell.
      chip.hidden = true;
      chip.textContent = "";
      return;
    }
    chip.hidden = false;
    currentEffort = level;
    chip.textContent = t("composer.effort", { level: level });
  }

  // Re-submits a settled turn's own prompt. Zero wire change: it is the same
  // `user_input` the composer sends. Refused while disconnected or with a
  // turn in flight — a retry with nowhere to go must not look like it worked.
  function retryTurn(turn) {
    if (!ws || ws.readyState !== WebSocket.OPEN || turnRunning) {
      pushNotice(t("notice.retryUnavailable"), "notice");
      return;
    }
    var prompt = null;
    for (var i = 0; i < turn.blocks.length; i += 1) {
      if (turn.blocks[i].kind === "user") {
        prompt = turn.blocks[i].data.text;
        break;
      }
    }
    if (typeof prompt !== "string" || prompt === "") {
      pushNotice(t("notice.retryUnavailable"), "notice");
      return;
    }
    ws.send(JSON.stringify({ type: "user_input", text: prompt }));
    model.push("user", { text: prompt });
    flush();
  }

  // ---- new session -----------------------------------------------------
  // The one action a first-time visitor wants and the old page could not
  // offer at all: starting a conversation required restarting `serve`.
  var newSessionButton = document.getElementById("new-session");
  function createNewSession() {
    if (newSessionButton === null || newSessionButton.disabled) {
      return;
    }
    newSessionButton.disabled = true;
    sessions
      .createSession()
      .then(function (body) {
        model.reset();
        historyEvents = [];
        historyFirstSeq = null;
        historyHasMoreBefore = false;
        replayAnchor = null;
        renderer.setEarlierAvailable(false);
        flush();
        // The server already switched the driven session; the replay lands on
        // an empty file, and the composer is where the operator starts.
        var fresh = body && body.current_session_id;
        if (typeof fresh === "string" && fresh !== "") {
          return replay(fresh);
        }
        return null;
      })
      .catch(function (error) {
        // A busy server (a turn in flight) refuses the create: say so and
        // leave the reader in the conversation they were already in.
        pushNotice(
          t(
            error && error.code === "busy" ? "notice.newSessionBusy" : "notice.newSessionFailed",
            { reason: (error && error.code) || "error" }
          ),
          "notice"
        );
        return null;
      })
      .then(function () {
        newSessionButton.disabled = false;
        input.focus();
      });
  }
  if (newSessionButton !== null) {
    newSessionButton.addEventListener("click", createNewSession);
  }

  // Ctrl/Cmd+N is the platform's "new" binding. It must not fire with Shift or
  // Alt (those are a browser's own new-window/window-menu).
  document.addEventListener("keydown", function (ev) {
    if ((ev.ctrlKey || ev.metaKey) && !ev.shiftKey && !ev.altKey && (ev.key === "n" || ev.key === "N")) {
      ev.preventDefault();
      createNewSession();
    }
  });

  // ---- right rail tabs (keyboard) -------------------------------------
  // A tablist is expected to move with the arrow keys and to hold ONE tab
  // stop. The old markup left all three tabs in the tab order and ignored the
  // arrows entirely (measured: ArrowRight did not change focus).
  var railTabs = document.querySelectorAll("#rail .rail-tabs button");
  function selectRailTab(index, focus) {
    for (var i = 0; i < railTabs.length; i += 1) {
      var selected = i === index;
      railTabs[i].setAttribute("aria-selected", selected ? "true" : "false");
      railTabs[i].tabIndex = selected ? 0 : -1;
    }
    if (focus) {
      railTabs[index].focus();
    }
    activeRailPanel = railTabs[index].getAttribute("data-panel");
    applyRailTab();
  }
  Array.prototype.forEach.call(railTabs, function (tab, index) {
    tab.tabIndex = index === 0 ? 0 : -1;
    tab.addEventListener("click", function () {
      selectRailTab(index, false);
    });
    tab.addEventListener("keydown", function (ev) {
      if (ev.key === "ArrowRight") {
        ev.preventDefault();
        selectRailTab((index + 1) % railTabs.length, true);
      } else if (ev.key === "ArrowLeft") {
        ev.preventDefault();
        selectRailTab((index + railTabs.length - 1) % railTabs.length, true);
      } else if (ev.key === "Home") {
        ev.preventDefault();
        selectRailTab(0, true);
      } else if (ev.key === "End") {
        ev.preventDefault();
        selectRailTab(railTabs.length - 1, true);
      }
    });
  });

  // Token comes from the URL query (?token=...) set by the operator; it is
  // only used for the handshake and never stored on disk.
  localizeDocument();
  loadMeta();
  renderApproval();
  // The sidebar does not need the socket: render it as soon as the page opens
  // so a stalled handshake still shows where you are.
  sessions.load().then(function () {
    var current = sessions.current();
    if (current !== null) {
      renderComposerModel(current.model);
    }
  });
  // The file panel reads the workspace tree once at startup; a failure leaves
  // the panel's empty state in place rather than blanking the rail. Depth 1:
  // expanding a directory asks for that level (see `onLoadDir`), so no single
  // request can cross the server's entry ceiling on a real repository.
  sessions
    .tree(".", {
      onError: function (error) {
        pushNotice(
          t("notice.filesLoadFailed", { reason: (error && error.code) || "unavailable" }),
          "notice"
        );
      }
    })
    .then(function (body) {
      if (body !== null) {
        rail.setFiles(Array.isArray(body.entries) ? body.entries : []);
        renderRail();
      }
      return null;
    });
  renderRail();
  // Initial button state: not connected yet (connect() opens the socket and
  // onopen flips it back).
  renderSendButton();
  connect();
})();
