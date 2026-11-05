// shadow Web UI — the pinned background band (TUI parity).
//
// One row per LIVE delegation, rendered outside the transcript so the turn
// window can never trim it away. This exists as its own module because the
// data has an unusual source: a DETACHED delegation's `subagent_start` record
// never reaches a client — the live channel is re-armed per tool segment, so a
// `background: true` call loses every record after its dispatch ack. The only
// honest source for "still running" is the runtime's own stop table, which the
// server polls onto the session summary. Pure render, zero I/O: same split as
// the rail and the timeline model.
(function (global) {
  "use strict";

  function t(key, params) {
    if (global.ShadowI18nText && typeof global.ShadowI18nText.t === "function") {
      return global.ShadowI18nText.t(key, params);
    }
    return key;
  }

  // Milliseconds → the same two faces the TUI's `format_duration_ms` uses:
  // one decimal second at or over a second, whole milliseconds under.
  function formatElapsed(ms) {
    var value = typeof ms === "number" && ms > 0 ? ms : 0;
    if (value >= 1000) {
      return Math.round(value / 100) / 10 + "s";
    }
    return Math.round(value) + "ms";
  }

  // Renders the band into `slot`. An empty set HIDES it (an idle session must
  // not keep an empty framed box on screen claiming nothing is running).
  function render(slot, delegations) {
    if (slot === null || slot === undefined) {
      return;
    }
    slot.textContent = "";
    var list = Array.isArray(delegations) ? delegations : [];
    if (list.length === 0) {
      slot.hidden = true;
      return;
    }
    slot.hidden = false;
    var head = document.createElement("div");
    head.className = "delegations-head";
    head.textContent = t("delegations.running", { count: list.length });
    slot.appendChild(head);
    for (var i = 0; i < list.length; i += 1) {
      var delegation = list[i] || {};
      var row = document.createElement("div");
      row.className = "delegation-row";
      row.setAttribute("data-subagent-id", String(delegation.subagent_id || ""));
      if (typeof delegation.parent_call_id === "string" && delegation.parent_call_id !== "") {
        // The binding the expanded `task` card uses to put this row under its
        // own call, exactly like the TUI's `parent_call_id` rows.
        row.setAttribute("data-parent-call-id", delegation.parent_call_id);
      }
      var name = document.createElement("span");
      name.className = "delegation-name";
      name.textContent = String(delegation.agent_name || "?");
      var meta = document.createElement("span");
      meta.className = "delegation-meta";
      meta.textContent = t("delegations.since", { duration: formatElapsed(delegation.elapsed_ms) });
      row.appendChild(name);
      row.appendChild(meta);
      slot.appendChild(row);
    }
  }

  // How many activity faces one subagent row keeps. The buffer is a LIVE tail
  // (the TUI caps its own streams for the same reason): a long child must not
  // grow the model without bound, and nobody reads further back than a
  // screenful.
  var ACTIVITY_CAP = 120;

  // Appends one face to a subagent row's activity tail, dropping the oldest
  // past the cap. Pure over the block's data: the caller passes the row's
  // `data`, so this is exercised without a DOM.
  function pushActivity(data, face, cap) {
    if (data === null || data === undefined || face === null || !face.text) {
      return data;
    }
    if (!Array.isArray(data.activity)) {
      data.activity = [];
    }
    data.activity.push(face);
    var limit = typeof cap === "number" && cap > 0 ? cap : ACTIVITY_CAP;
    if (data.activity.length > limit) {
      data.activity.splice(0, data.activity.length - limit);
    }
    return data;
  }

  global.ShadowDelegations = {
    render: render,
    formatElapsed: formatElapsed,
    pushActivity: pushActivity,
    ACTIVITY_CAP: ACTIVITY_CAP
  };
})(window);
