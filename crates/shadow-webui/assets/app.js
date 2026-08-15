// shadow remote Web UI (contract 029). Vanilla JS, zero build.
// Connects to the serve WebSocket on the same origin, sends user messages
// and renders the streamed session events (text_delta et al.).
(function () {
  "use strict";

  var state = document.getElementById("conn-state");
  var transcript = document.getElementById("transcript");
  var form = document.getElementById("composer");
  var input = document.getElementById("message");
  var ws = null;
  var reconnectDelayMs = 1000;
  // Streaming text_delta frames append into the CURRENT assistant block
  // (one DOM node per turn instead of one per delta) and the transcript is
  // capped so long sessions cannot grow the DOM unbounded.
  var MAX_NODES = 500;
  var currentAssistant = null;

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
    };

    ws.onmessage = function (frame) {
      var event;
      try {
        event = JSON.parse(frame.data);
      } catch (err) {
        return;
      }
      // Frames carry the discriminator at the top level (`type`) and the
      // payload nested under `kind` (the protocol Event shape).
      var kind = event.kind || {};
      if (event.type === "text_delta") {
        appendDelta(kind.text || "");
      } else if (event.type === "user_prompt") {
        // The server echoes the prompt; the composer already rendered it.
        closeAssistantBlock();
      } else if (event.type === "error") {
        appendEvent("error", (kind.kind || "error") + ": " + (kind.message || ""));
      } else if (event.type === "suspicious_content") {
        appendEvent(
          "info",
          "suspicious content from " + (kind.source || "?") + ": " + (kind.findings || []).join(", ")
        );
      } else if (event.seq !== undefined) {
        appendEvent("info", "[" + event.seq + "] " + event.type);
        closeAssistantBlock();
      }
    };

    ws.onclose = function () {
      setState("disconnected", false);
      setTimeout(connect, reconnectDelayMs);
      reconnectDelayMs = Math.min(reconnectDelayMs * 2, 15000);
    };
  }

  form.addEventListener("submit", function (ev) {
    ev.preventDefault();
    var text = input.value.trim();
    if (!text || !ws || ws.readyState !== WebSocket.OPEN) {
      return;
    }
    ws.send(JSON.stringify({ type: "user_input", text: text }));
    appendEvent("user", text);
    input.value = "";
  });

  connect();
})();
