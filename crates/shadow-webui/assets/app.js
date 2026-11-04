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

  var marker = document.getElementById("profile-marker");
  var approvalSlot = document.getElementById("approval-slot");
  var form = document.getElementById("composer");
  var input = document.getElementById("message");
  var sendButton = document.querySelector("#composer button[type=submit]");
  var ws = null;
  var pendingImages = [];
  var MAX_IMAGES = 4;
  var reconnectDelayMs = 1000;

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
  var renderer = ShadowRender.create();
  // The token rides the URL query (?token=...), the same one the WS handshake
  // uses. Every history request goes through the sessions module, so there is
  // one place that builds a URL — and therefore one place that adds the token.
  var serveToken = new URLSearchParams(location.search).get("token") || "";
  var sessions = ShadowSessions.create({
    token: serveToken,
    onOpen: function (sessionId) {
      return replay(sessionId);
    },
    onError: function (error) {
      pushNotice("session list: " + ((error && error.code) || "unavailable"), "notice");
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

  // The send/stop button is ONE element with four states —
  // idle (Send), running (Stop), stopping (Stop… disabled), disconnected
  // (Send disabled). The state rides the event stream and the connection;
  // the input stays editable in every state (an in-turn submit is a steer).
  function renderSendButton() {
    var connected = ws && ws.readyState === WebSocket.OPEN;
    if (!connected) {
      sendButton.textContent = "Send";
      sendButton.disabled = true;
      sendButton.setAttribute("aria-label", "Send message");
      return;
    }
    if (stopPending) {
      sendButton.textContent = "Stop…";
      sendButton.disabled = true;
      sendButton.setAttribute("aria-label", "Stopping");
      return;
    }
    if (turnRunning) {
      sendButton.textContent = "Stop";
      sendButton.disabled = false;
      sendButton.setAttribute("aria-label", "Stop generating");
      return;
    }
    sendButton.textContent = "Send";
    sendButton.disabled = false;
    sendButton.setAttribute("aria-label", "Send message");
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
    status.textContent = entry.settled ? entry.outcome : "pending";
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
      deny.textContent = "No";
      var allow = document.createElement("button");
      allow.type = "button";
      allow.textContent = "Yes";
      deny.addEventListener("click", function () {
        sendApprovalDecision(false);
      });
      allow.addEventListener("click", function () {
        sendApprovalDecision(true);
      });
      actions.appendChild(deny);
      actions.appendChild(allow);
      card.appendChild(actions);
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
      pushNotice("malformed question payload (questions is not an array)", "notice");
      return;
    }
    var dialog = document.createElement("div");
    dialog.className = "qdialog";
    // Dialog semantics: announced as a modal, focus enters the first option,
    // Tab cycles inside, Escape is Decline (the same frame the button sends).
    dialog.setAttribute("role", "dialog");
    dialog.setAttribute("aria-modal", "true");
    dialog.setAttribute("aria-label", "Assistant question");
    questions.forEach(function (q, qIndex) {
      // The inner options list is model-produced raw JSON validated only when
      // the tool runs, so a non-array here must degrade to a notice like the
      // outer guard.
      if (!Array.isArray(q.options)) {
        pushNotice("malformed question payload (options is not an array)", "notice");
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
      otherText.placeholder = "Other: type something";
      other.appendChild(otherText);
      block.appendChild(other);
      dialog.appendChild(block);
    });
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
    backlog.textContent = "question 1/" + pendingTotal;
    actions.appendChild(backlog);
    var submit = document.createElement("button");
    submit.type = "button";
    submit.textContent = "Submit";
    var decline = document.createElement("button");
    decline.type = "button";
    decline.className = "qdecline";
    decline.textContent = "Decline";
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
        pushNotice("not connected — answer not sent", "notice");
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
      model.push("user", { text: "answered the questions" });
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
      model.push("user", { text: "declined the questions" });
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
          .concat(["... " + rest + " more lines"]);
      }
      return lines;
    }
    if (reference && reference.type === "image") {
      return ["[image " + (reference.media_type || "image") + "]"];
    }
    if (reference && reference.path) {
      return ["result spilled to " + reference.path];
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

  // The session-meta face — show the minimal marker only when the serve
  // process runs the Minimal startup profile.
  function loadProfileMarker() {
    fetch("/meta")
      .then(function (r) {
        return r.ok ? r.json() : null;
      })
      .then(function (meta) {
        if (meta && meta.startup_profile === "minimal") {
          marker.hidden = false;
        }
      })
      .catch(function () {
        /* the marker is cosmetic; offline stays hidden */
      });
  }

  function setState(label, connected) {
    var state = document.getElementById("conn-state");
    if (state === null) {
      return;
    }
    state.textContent = label;
    state.className = "state " + (connected ? "connected" : "disconnected");
  }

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
    setDebugState("closed", false);
  }

  function openDebugSocket() {
    var proto = location.protocol === "https:" ? "wss:" : "ws:";
    var url = proto + "//" + location.host + "/ws/debug";
    var token = new URLSearchParams(location.search).get("token");
    if (token) {
      url += "?token=" + encodeURIComponent(token);
    }
    setDebugState("connecting", false);
    debugWs = new WebSocket(url);
    debugWs.onopen = function () {
      setDebugState("connected", true);
    };
    debugWs.onmessage = function (frame) {
      var row;
      try {
        row = JSON.parse(frame.data);
      } catch (err) {
        return;
      }
      if (row.type === "debug_gap") {
        appendDebugRow("… " + row.dropped + " rows dropped (the socket fell behind)", true);
        return;
      }
      if (row.type === "debug_unavailable") {
        appendDebugRow(row.reason || "debug is off for this session", true);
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
      setDebugState("closed", false);
    };
  }

  if (debugToggle && debugPanel) {
    debugToggle.addEventListener("click", function () {
      debugOpen = !debugOpen;
      debugPanel.hidden = !debugOpen;
      debugToggle.setAttribute("aria-expanded", debugOpen ? "true" : "false");
      if (debugOpen) {
        openDebugSocket();
      } else {
        closeDebugSocket();
      }
    });
  }

  // ---- wire frames → model ----

  function handleSessionState(event) {
    turnRunning = event.turn_in_flight === true;
    stopPending = false;
    renderSendButton();
    if (event.turn_in_flight === true) {
      // Reconnecting into a running turn: its first half is broadcast-only
      // until the batch lands at turn end, so say so instead of showing a
      // silently truncated turn.
      historyNotice("a turn is running — its earlier output is completed when it ends");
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
      pushNotice(
        event.pending_approval_count +
          " approvals waiting — answering the front does not drain the queue"
      );
    }
    if (event.pending_question && event.pending_question.questions) {
      openQuestionDialog(event.pending_question.call_id, event.pending_question.questions);
    }
    if (typeof event.pending_question_count === "number" && event.pending_question_count > 1) {
      pushNotice(
        event.pending_question_count +
          " questions waiting — answering the front does not drain the queue"
      );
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
  function handleEvent(event, replay) {
    var kind = event.kind || {};
    var turnId = typeof event.turn_id === "string" ? event.turn_id : "";
    if (event.type === "turn_started") {
      turnRunning = true;
      stopPending = false;
      renderSendButton();
      model.startTurn(turnId, event.seq);
    } else if (event.type === "turn_completed") {
      turnRunning = false;
      stopPending = false;
      renderSendButton();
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
        pushNotice("waiting for your approval: " + (kind.tool || "?"));
      }
      openApprovalCard(kind.tool || "?", kind.permission_kind || "", kind.text || "");
    } else if (event.type === "permission_granted" && !replay) {
      resolveApprovalCard(kind.tool || "?", true);
    } else if (event.type === "permission_denied" && !replay) {
      resolveApprovalCard(kind.tool || "?", false);
    } else if (event.type === "tool_call" && kind.tool_name === "AskUserQuestion" && !replay) {
      openQuestionDialog(kind.call_id, (kind.arguments || {}).questions || []);
      pushNotice("the assistant is asking you a question");
    } else if (event.type === "tool_call") {
      openToolCard(kind.call_id || "", kind.tool_name || "tool", kind.arguments);
    } else if (event.type === "tool_call_started") {
      // A live card already shows the running state, so the frame is
      // consumed by it; with no card it reports the frame.
      if (!kind.call_id || model.findToolBlock(kind.call_id) === null) {
        pushNotice("[" + event.seq + "] " + event.type);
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
      if (!settleToolCard(kind.call_id, kind)) {
        pushNotice(
          "[" + event.seq + "] " + (kind.tool_name || "tool") + (kind.ok === false ? " failed" : " ok"),
          kind.ok === false ? "error" : "info"
        );
      }
      if (kind.notice && kind.notice.kind === "cwd_reset") {
        pushNotice("Shell cwd was reset to " + (kind.notice.dir || ""));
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
        model.push("user", { text: shown }, turnId);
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
      model.push("error", { text: (kind.kind || "error") + ": " + (kind.message || "") }, turnId);
    } else if (event.seq !== undefined && !replay) {
      // Not yet consumed by a dedicated face (Phase 4 owns the remaining
      // event vocabulary). Reported as a line rather than dropped silently —
      // LIVE only: a replay must not manufacture rows for the 38 kinds it does
      // not render yet.
      pushNotice("[" + event.seq + "] " + event.type);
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
        model.reset();
        expireApprovalCards();
        applyEvents(Array.isArray(body.events) ? body.events : []);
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
        model.reset();
        flush();
        historyNotice(
          error && error.code === "no_session_store"
            ? "this serve instance has no session store — history is unavailable"
            : "history could not be loaded (" + ((error && error.code) || "error") + ")"
        );
        return null;
      })
      .then(function (body) {
        replayInFlight = false;
        // Drain in arrival order. The reset already ran, so these land on top
        // of the rebuilt timeline exactly as they would have live.
        while (pendingFrames.length > 0) {
          handleEvent(pendingFrames.shift());
        }
        return body;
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

    ws.onopen = function () {
      setState("connected", true);
      reconnectDelayMs = 1000;
      renderSendButton();
      // Order matters: the list first (so the sidebar and `currentId` exist),
      // then the replay. Live frames arriving during the fetch are applied on
      // top and the replay's `reset()` would drop them, so the replay is
      // issued before any frame is processed — `replayInFlight` makes the
      // frame path wait for it instead of racing it.
      sessions.load().then(function () {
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
      setState("disconnected", false);
      // An unsettled approval card closes with the connection: the server's
      // disconnect fallback denied the parked ask.
      expireApprovalCards();
      // The question dialog rides the same face: its answer needs a live
      // socket. The authoritative pending state re-renders from the
      // reconnect's session_state.
      if (questionDialog) {
        closeQuestionDialog();
        pushNotice("question dialog closed (connection lost)", "notice");
      }
      renderSendButton();
      setTimeout(connect, reconnectDelayMs);
      reconnectDelayMs = Math.min(reconnectDelayMs * 2, 15000);
    };
  }

  // ---- composer ----

  // Image attachments: picked through the file input or dropped onto the
  // composer; each file base64-encodes locally and rides one
  // user_input_image frame at submit. Four images per message max.
  function renderAttachments() {
    var holder = document.getElementById("attachments");
    holder.textContent = "";
    pendingImages.forEach(function (img, index) {
      var chip = document.createElement("span");
      chip.className = "attachment";
      chip.textContent = img.name + " (" + Math.round((img.bytes.length * 0.75) / 1024) + " KB)";
      var remove = document.createElement("button");
      remove.type = "button";
      remove.textContent = "x";
      remove.setAttribute("aria-label", "remove " + img.name);
      remove.addEventListener("click", function () {
        pendingImages.splice(index, 1);
        renderAttachments();
      });
      chip.appendChild(remove);
      holder.appendChild(chip);
    });
  }

  function addFiles(files) {
    Array.prototype.forEach.call(files, function (file) {
      if (pendingImages.length >= MAX_IMAGES) {
        pushNotice("at most " + MAX_IMAGES + " images per message", "notice");
        return;
      }
      // The client gate mirrors the server's UPLOAD_MEDIA_TYPES whitelist:
      // the retired broad image-type prefix test let heic/webm-style types
      // through to a full read before the server rejected them. The byte
      // pre-check mirrors UPLOAD_MAX_BYTES (3.75 MB raw).
      if (["image/png", "image/jpeg", "image/gif", "image/webp"].indexOf(file.type) < 0) {
        pushNotice(file.name + ": unsupported type (allowed: png, jpeg, gif, webp)", "notice");
        return;
      }
      if (file.size > 3750000) {
        pushNotice(file.name + ": exceeds the 3.75 MB size limit", "notice");
        return;
      }
      var reader = new FileReader();
      // The enqueue-point cap: the check above runs synchronously for every
      // file in a batch BEFORE any onload fires, so a 10-file drop would sail
      // asynchronous reads past a 4-slot limit without this second gate.
      reader.onload = function () {
        if (pendingImages.length >= MAX_IMAGES) {
          pushNotice("at most " + MAX_IMAGES + " images per message", "notice");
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
        pushNotice(file.name + ": could not be read", "notice");
      };
      reader.readAsDataURL(file);
    });
  }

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
  });

  // Token comes from the URL query (?token=...) set by the operator; it is
  // only used for the handshake and never stored on disk.
  loadProfileMarker();
  renderApproval();
  // The sidebar does not need the socket: render it as soon as the page opens
  // so a stalled handshake still shows where you are.
  sessions.load();
  // Initial button state: not connected yet (connect() opens the socket and
  // onopen flips it back).
  renderSendButton();
  connect();
})();
