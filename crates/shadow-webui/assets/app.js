// shadow remote Web UI (contract 029). Vanilla JS, zero build.
// Connects to the serve WebSocket on the same origin, sends user messages
// and renders the streamed session events (text_delta et al.).
(function () {
  "use strict";

  var state = document.getElementById("conn-state");
  var marker = document.getElementById("profile-marker");
  var transcript = document.getElementById("transcript");
  var form = document.getElementById("composer");
  var input = document.getElementById("message");
  var sendButton = document.querySelector("#composer button[type=submit]");
  var ws = null;
  var pendingImages = [];
  var MAX_IMAGES = 4;
  var reconnectDelayMs = 1000;
  // Streaming text_delta frames append into the CURRENT assistant block
  // (one DOM node per turn instead of one per delta) and the transcript is
  // capped so long sessions cannot grow the DOM unbounded.
  var MAX_NODES = 500;
  var currentAssistant = null;
  // The open AskUserQuestion dialog (contract 189): rendered from the
  // streamed tool_call frame, answered with a question_answer frame.
  var questionDialog = null;
  // Contract 231 control-plane state: the turn-in-flight flag rides
  // turn_started / turn_completed, the stopping flag debounces a double
  // Stop click, and the pending approval card is the single open ask.
  var turnRunning = false;
  var stopPending = false;
  var pendingApproval = null;

  // Contract 231: the send/stop button is ONE element with four states —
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

  // Renders the question dialog from the tool_call frame's arguments. Each
  // question lists its options (radio for single-select, checkbox for
  // multiSelect) plus a free-text "Other" row; Submit sends the answered
  // outcome, Decline sends the declined one (contract 189 wire shape).
  function openQuestionDialog(callId, questions) {
    closeQuestionDialog();
    // The payload rides an untrusted tool_call frame (contract 189): a
    // non-array `questions` must not throw mid-render and leave a dead
    // body without a dialog (webui WU-5 revision). The guard answers with
    // a visible notice and keeps the session usable.
    if (!Array.isArray(questions)) {
      appendEvent("notice", "malformed question payload (questions is not an array)");
      return;
    }
    var dialog = document.createElement("div");
    dialog.className = "qdialog";
    questions.forEach(function (q, qIndex) {
      var block = document.createElement("div");
      block.className = "qquestion";
      var title = document.createElement("div");
      title.className = "qtitle";
      title.textContent = (qIndex + 1) + ". " + q.question;
      block.appendChild(title);
      q.options.forEach(function (opt) {
        var row = document.createElement("label");
        row.className = "qoption";
        var input = document.createElement("input");
        input.type = q.multiSelect ? "checkbox" : "radio";
        input.name = "q" + qIndex;
        input.value = opt.label;
        row.appendChild(input);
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

    // Raw per-question input (contract 189 revision): checked labels plus
    // the Other box state — the SERVER assembles the outcome through the
    // core single-source builder, so this face never re-implements the
    // answer-contract text.
    function collectAnswers() {
      var answers = [];
      questions.forEach(function (q, qIndex) {
        var picked = []
          .slice.call(dialog.querySelectorAll('input[name="q' + qIndex + '"]:checked'))
          .map(function (input) { return input.value; });
        var selected = picked.filter(function (value) {
          return value !== "__other__";
        });
        var otherSelected = picked.indexOf("__other__") >= 0;
        var otherText = dialog.querySelector(
          '.qquestion:nth-of-type(' + (qIndex + 1) + ') .qother-text'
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

    // One shared send face for both buttons (webui WU-6 revision): the
    // composer and the approval card both guard ws.readyState before
    // sending — a disconnected answer must fail LOUDLY here, not vanish
    // into a closed socket while the dialog closes over it.
    function sendQuestionAnswer(frame) {
      if (!ws || ws.readyState !== WebSocket.OPEN) {
        appendEvent("notice", "not connected — answer not sent");
        return false;
      }
      ws.send(JSON.stringify(frame));
      return true;
    }

    submit.addEventListener("click", function () {
      var answers = collectAnswers();
      if (!sendQuestionAnswer({
        type: "question_answer",
        call_id: questionDialog.callId,
        answers: answers
      })) {
        return;
      }
      appendEvent("user", "answered the questions");
      closeQuestionDialog();
    });
    decline.addEventListener("click", function () {
      if (!sendQuestionAnswer({
        type: "question_answer",
        call_id: questionDialog.callId,
        decline: true
      })) {
        return;
      }
      appendEvent("user", "declined the questions");
      closeQuestionDialog();
    });
  }

  function closeQuestionDialog() {
    if (questionDialog) {
      document.body.removeChild(questionDialog.root);
      questionDialog = null;
    }
  }

  // Contract 231: the inline approval card — inserted at the transcript end
  // (the request frame's arrival position), No / Yes buttons, and the
  // decision frame or the turn end flips it to its final state. The card
  // STAYS after the decision: the transcript keeps what was decided.
  function openApprovalCard(tool, permissionKind, text) {
    if (pendingApproval && !pendingApproval.settled) {
      // Single flight means at most one open ask; a second request frame
      // must never render a second undecided card. A SETTLED stale entry
      // (the F-3 revision) no longer blocks: after a disconnect settle the
      // slot is empty and a live pending ask re-renders a fresh card.
      return;
    }
    var card = document.createElement("div");
    card.className = "approval-card pending";
    // `root` rides the entry so the settle sink can flip the card's class
    // without re-resolving the DOM node (webui NU-6 revision).
    var root = card;
    var head = document.createElement("div");
    head.className = "approval-head";
    var name = document.createElement("span");
    name.className = "approval-tool";
    name.textContent = tool;
    var kindLabel = document.createElement("span");
    kindLabel.className = "approval-kind";
    kindLabel.textContent = permissionKind;
    var status = document.createElement("span");
    status.className = "approval-status";
    status.textContent = "pending";
    head.appendChild(name);
    head.appendChild(kindLabel);
    head.appendChild(status);
    var body = document.createElement("pre");
    body.className = "approval-text";
    body.textContent = text;
    var actions = document.createElement("div");
    actions.className = "approval-actions";
    var deny = document.createElement("button");
    deny.type = "button";
    deny.className = "approval-deny";
    deny.textContent = "No";
    var allow = document.createElement("button");
    allow.type = "button";
    allow.textContent = "Yes";
    actions.appendChild(deny);
    actions.appendChild(allow);
    card.appendChild(head);
    card.appendChild(body);
    card.appendChild(actions);
    transcript.appendChild(card);
    trimTranscript();
    transcript.scrollTop = transcript.scrollHeight;
    var entry = {
      tool: tool,
      root: root,
      status: status,
      actions: actions,
      // The 2026-10-03 F-1 revision: `sent` marks the answer frame going
      // out (buttons lock), `settled` marks the authoritative terminal
      // state. The decision frame settles a sent card too — with one
      // `decided` flag a self-answered card stayed "pending" forever.
      sent: false,
      settled: false
    };
    pendingApproval = entry;
    deny.addEventListener("click", function () {
      sendApprovalDecision(false);
    });
    allow.addEventListener("click", function () {
      sendApprovalDecision(true);
    });

    // The answer frame goes out once; the buttons lock until the
    // authoritative decision frame (another tab may have answered first)
    // settles the card to its final state.
    function sendApprovalDecision(allowDecision) {
      if (entry.sent || entry.settled || !ws || ws.readyState !== WebSocket.OPEN) {
        return;
      }
      entry.sent = true;
      Array.prototype.forEach.call(actions.querySelectorAll("button"), function (button) {
        button.disabled = true;
      });
      ws.send(JSON.stringify({ type: "approval", allow: allowDecision }));
    }
  }

  // Settles one card to its terminal state (single sink for the decision
  // frame and the fallback arms — the F-1 revision).
  function settleApprovalCard(entry, outcome) {
    entry.settled = true;
    entry.status.textContent = outcome;
    entry.status.className = "approval-status " + outcome;
    // The card keeps its transcript slot after the decision, but it is no
    // longer undecided: drop the `pending` class so the styling matches
    // the settled state (third-party review 2026-10-07, webui NU-6).
    entry.root.className = "approval-card";
    entry.actions.remove();
    pendingApproval = null;
  }

  // The decision frame settles the card — this tab's own answer included
  // (the F-1 revision; the frame is authoritative regardless of who sent
  // the approval frame first).
  function resolveApprovalCard(tool, allowed) {
    var entry = pendingApproval;
    if (!entry || entry.settled || entry.tool !== tool) {
      return;
    }
    settleApprovalCard(entry, allowed ? "allowed" : "denied");
  }

  // The turn ended (or the connection dropped) with an unsettled card: the
  // server already denied the parked ask (the cancel / disconnect fallback
  // arm), so the card settles to the same state the server took. The
  // disconnect arm is the contract's "对话框关闭" face (the F-3 revision).
  function expireApprovalCards() {
    var entry = pendingApproval;
    if (!entry || entry.settled) {
      return;
    }
    settleApprovalCard(entry, "denied");
  }

  // Contract 205: the session-meta face — show the minimal marker only
  // when the serve process runs the Minimal startup profile.
  function loadProfileMarker() {
    fetch("/meta")
      .then(function (r) { return r.ok ? r.json() : null; })
      .then(function (meta) {
        if (meta && meta.startup_profile === "minimal") {
          marker.hidden = false;
        }
      })
      .catch(function () { /* the marker is cosmetic; offline stays hidden */ });
  }

  function setState(label, connected) {
    state.textContent = label;
    state.className = "state " + (connected ? "connected" : "disconnected");
  }

  function trimTranscript() {
    while (transcript.children.length > MAX_NODES) {
      transcript.removeChild(transcript.firstChild);
    }
  }

  function appendEvent(kind, text) {
    var node = document.createElement("div");
    node.className = "event " + kind;
    node.textContent = text;
    transcript.appendChild(node);
    trimTranscript();
    transcript.scrollTop = transcript.scrollHeight;
  }

  // Consecutive deltas merge into one node: appending a text node does not
  // re-parse siblings and keeps one assistant block per turn.
  function appendDelta(text) {
    if (!currentAssistant) {
      currentAssistant = document.createElement("div");
      currentAssistant.className = "event assistant";
      transcript.appendChild(currentAssistant);
      trimTranscript();
    }
    currentAssistant.appendChild(document.createTextNode(text));
    transcript.scrollTop = transcript.scrollHeight;
  }

  // Ends the current assistant block; the next delta opens a fresh one.
  function closeAssistantBlock() {
    currentAssistant = null;
  }

  // Token comes from the URL query (?token=...) set by the operator; it is
  // only used for the handshake and never stored on disk.
  loadProfileMarker();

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
    };

    ws.onmessage = function (frame) {
      var event;
      try {
        event = JSON.parse(frame.data);
      } catch (err) {
        return;
      }
      // Contract 231: the session-state summary frame — a control frame
      // (no seq, not an Event) sent once per connection. It restores the
      // button state and re-renders a pending ask the connection missed.
      if (event.type === "session_state") {
        turnRunning = event.turn_in_flight === true;
        stopPending = false;
        renderSendButton();
        if (event.pending_approval) {
          openApprovalCard(
            event.pending_approval.tool,
            event.pending_approval.permission_kind,
            event.pending_approval.text
          );
        }
        if (event.pending_question && event.pending_question.questions) {
          openQuestionDialog(event.pending_question.call_id, event.pending_question.questions);
        }
        return;
      }
      // Frames carry the discriminator at the top level (`type`) and the
      // payload nested under `kind` (the protocol Event shape).
      var kind = event.kind || {};
      if (event.type === "turn_started") {
        // Contract 231: the running button state. The raw event line the
        // unlisted-type fallback used to render stays — only the CONTROL
        // face is new, the stream display is unchanged.
        turnRunning = true;
        stopPending = false;
        renderSendButton();
        appendEvent("info", "[" + event.seq + "] " + event.type);
      } else if (event.type === "turn_completed") {
        turnRunning = false;
        stopPending = false;
        renderSendButton();
        expireApprovalCards();
        // The turn boundary closes the current assistant block: the next
        // turn's text_delta opens a fresh node instead of merging into this
        // turn's text (third-party review 2026-10-07, webui NU-1 —
        // user_prompt / error / fallback arms already close it).
        closeAssistantBlock();
        appendEvent("info", "[" + event.seq + "] " + event.type);
      } else if (event.type === "permission_request" && kind.decision === "ask") {
        // Contract 231: the ask renders as an inline approval card. When
        // the card is already pending the re-sent frame re-renders nothing
        // and gets no second transcript line — one ask, one notice (webui
        // NU-6 revision).
        if (!pendingApproval || pendingApproval.settled) {
          appendEvent("info", "waiting for your approval: " + (kind.tool || "?"));
        }
        openApprovalCard(kind.tool || "?", kind.permission_kind || "", kind.text || "");
      } else if (event.type === "permission_granted") {
        resolveApprovalCard(kind.tool || "?", true);
      } else if (event.type === "permission_denied") {
        resolveApprovalCard(kind.tool || "?", false);
      } else if (event.type === "tool_call" && kind.tool_name === "AskUserQuestion") {
        // The question dialog renders from the ordinary tool_call frame —
        // zero dedicated downstream frames (contract 189).
        openQuestionDialog(kind.call_id, (kind.arguments || {}).questions || []);
        appendEvent("info", "the assistant is asking you a question");
      } else if (event.type === "tool_result" && questionDialog &&
                 kind.call_id === questionDialog.callId) {
        // The question this dialog serves has its result (another tab may
        // have answered): close so a stale dialog can never re-submit
        // (contract 189 revision, 2026-09-11 review fix).
        closeQuestionDialog();
      } else if (event.type === "tool_result") {
        // REQ-SHADOW-036: the tool result face. One line for the tool and
        // its ok state; a structured notice (the bash cwd-reset face, wire
        // v29) renders as its own line INSIDE the notice guard — no
        // notice, no row, never a silent raw-frame fallback.
        appendEvent(kind.ok === false ? "error" : "info",
                    "[" + event.seq + "] " + (kind.tool_name || "tool") +
                    (kind.ok === false ? " failed" : " ok"));
        if (kind.notice && kind.notice.kind === "cwd_reset") {
          appendEvent("info", "Shell cwd was reset to " + (kind.notice.dir || ""));
        }
      } else if (event.type === "text_delta") {
        appendDelta(kind.text || "");
      } else if (event.type === "user_prompt") {
        // The server echoes the prompt; the composer already rendered it.
        closeAssistantBlock();
      } else if (event.type === "error") {
        // Contract 189: the answer error frame closes the dialog it serves
        // (the tool_call's result arm closes it too; this is the error
        // path of the same rule). The question error vocabulary is
        // `kind.kind === "question"` and the server's rejection texts name
        // call_ids in backticks (the ParkQuestionGate resolve arms), so
        // the guard closes the open dialog when the message mentions its
        // id — a REFERRAL-by-text match, not an exact correlation: the
        // mismatch arm's message carries both ids and the stale-replace
        // arm resolves silently as Declined without any error frame (the
        // result-frame arm covers that face). Other error frames leave
        // the dialog open.
        if (questionDialog && kind.kind === "question" &&
            kind.message && kind.message.indexOf("`" + questionDialog.callId + "`") >= 0) {
          closeQuestionDialog();
        }
        appendEvent("error", (kind.kind || "error") + ": " + (kind.message || ""));
      } else if (event.seq !== undefined) {
        appendEvent("info", "[" + event.seq + "] " + event.type);
        closeAssistantBlock();
      }
    };

    ws.onclose = function () {
      setState("disconnected", false);
      // Contract 231: an unsettled approval card closes with the
      // connection (the 2026-10-03 F-3 revision) — the server's
      // disconnect fallback denied the parked ask, and a stale entry must
      // never block a live ask's card after the reconnect.
      expireApprovalCards();
      renderSendButton();
      setTimeout(connect, reconnectDelayMs);
      reconnectDelayMs = Math.min(reconnectDelayMs * 2, 15000);
    };
  }

  // Image attachments (contract 181): picked through the file input or
  // dropped onto the composer; each file base64-encodes locally and rides
  // one user_input_image frame at submit. Four images per message max.
  function renderAttachments() {
    var holder = document.getElementById("attachments");
    holder.textContent = "";
    pendingImages.forEach(function (img, index) {
      var chip = document.createElement("span");
      chip.className = "attachment";
      chip.textContent = img.name + " (" + Math.round(img.bytes.length * 0.75 / 1024) + " KB)";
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
        appendEvent("notice", "at most " + MAX_IMAGES + " images per message");
        return;
      }
      // The client gate mirrors the server's UPLOAD_MEDIA_TYPES whitelist
      // (webui NU-3 revision): the retired broad image-type prefix test
      // let heic/webm-style types through to a full read before the server
      // rejected them, and the server is the only place the four
      // provider-accepted types are named. The byte pre-check mirrors
      // UPLOAD_MAX_BYTES (3.75 MB raw).
      if (["image/png", "image/jpeg", "image/gif", "image/webp"].indexOf(file.type) < 0) {
        appendEvent("notice", file.name + ": unsupported type (allowed: png, jpeg, gif, webp)");
        return;
      }
      if (file.size > 3750000) {
        appendEvent("notice", file.name + ": exceeds the 3.75 MB size limit");
        return;
      }
      var reader = new FileReader();
      // The enqueue-point cap (webui WU-2 revision): the check above runs
      // synchronously for every file in a batch BEFORE any onload fires,
      // so a 10-file drop sailed 10 asynchronous reads past a 4-slot
      // limit and enqueued them all. The authoritative gate sits where
      // the push happens.
      reader.onload = function () {
        if (pendingImages.length >= MAX_IMAGES) {
          appendEvent("notice", "at most " + MAX_IMAGES + " images per message");
          return;
        }
        var dataUrl = String(reader.result || "");
        var base64 = dataUrl.slice(dataUrl.indexOf(",") + 1);
        pendingImages.push({ name: file.name, mediaType: file.type, bytes: base64 });
        renderAttachments();
      };
      // A failed read must be observable (webui NU-5 revision): the old
      // shape silently dropped the file and left the attachment tray
      // silently short of what the user dragged in.
      reader.onerror = function () {
        appendEvent("notice", file.name + ": could not be read");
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

  // Contract 231: the running button is Stop — its click sends the cancel
  // frame INSTEAD of submitting (the input keeps steering through the form
  // path). The transient stopping state debounces a double click; the
  // server side is idempotent anyway (the rpc agent.cancel discipline).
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
      ws.send(JSON.stringify({
        type: "user_input_image",
        text: text,
        images: pendingImages.map(function (img) {
          return { media_type: img.mediaType, data_base64: img.bytes };
        })
      }));
      appendEvent("user", text + " [" + pendingImages.length + " image(s) attached]");
      pendingImages = [];
      renderAttachments();
    } else {
      ws.send(JSON.stringify({ type: "user_input", text: text }));
      appendEvent("user", text);
    }
    input.value = "";
  });

  // Initial button state: not connected yet (connect() opens the socket
  // and onopen flips it back).
  renderSendButton();
  connect();
})();
