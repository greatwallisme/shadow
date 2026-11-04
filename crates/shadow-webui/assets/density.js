// shadow Web UI — presentation density tiers (design spec §3.2.1 / §3.17).
//
// Four tiers, each a DIFFERENT set of fold switches, not a font-size slider:
//
//   compact   fold completed turns; group steps; no live detail in titles
//   standard  fold completed turns; group steps; live detail shown
//   detailed  fold completed turns; group steps only for HISTORIC turns
//   verbose   fold nothing; no grouping
//
// The implementation is a container attribute plus CSS. Switching a tier does
// NOT re-render the timeline: it moves one attribute on `#transcript` and the
// stylesheet does the rest. That is what keeps a switch instant on a long
// transcript, and it is why the fold state lives on the DOM (`data-fold`)
// rather than in this module.
//
// Two rules that matter more than the tier table:
//
//  - a RUNNING turn never folds, at any tier (otherwise the reader cannot see
//    what the agent is doing);
//  - the reader's scroll position is preserved across a switch — being thrown
//    back to the top of a long transcript is the most common way a density
//    switch feels broken.
(function (global) {
  "use strict";

  var MODES = ["compact", "standard", "detailed", "verbose"];
  var DEFAULT_MODE = "standard";
  var STORAGE_KEY = "shadow.webui.mode";

  function isMode(value) {
    return MODES.indexOf(value) >= 0;
  }

  function create(options) {
    var opts = options || {};
    var transcript = document.getElementById("transcript");
    var storage = opts.storage || global.localStorage;
    var mode = readStored();

    function readStored() {
      try {
        var stored = storage.getItem(STORAGE_KEY);
        return isMode(stored) ? stored : DEFAULT_MODE;
      } catch (err) {
        // Storage can throw in a privacy mode; a tier preference is not worth
        // a broken page.
        return DEFAULT_MODE;
      }
    }

    function persist(next) {
      try {
        storage.setItem(STORAGE_KEY, next);
      } catch (err) {
        // Same reason: the switch still works for this page view.
      }
    }

    // The block id at the top of the viewport, before a switch disturbs layout.
    function anchorBlock() {
      if (transcript === null) {
        return null;
      }
      var turns = transcript.querySelectorAll(".turn");
      for (var i = 0; i < turns.length; i += 1) {
        var rect = turns[i].getBoundingClientRect();
        if (rect.bottom > transcript.getBoundingClientRect().top) {
          return turns[i];
        }
      }
      return null;
    }

    function restoreAnchor(node, offset) {
      if (node === null || transcript === null || !node.isConnected) {
        return;
      }
      var delta = node.getBoundingClientRect().top - transcript.getBoundingClientRect().top;
      transcript.scrollTop += delta - offset;
    }

    function apply(next) {
      if (!isMode(next)) {
        return mode;
      }
      var anchor = anchorBlock();
      var rect = anchor === null ? null : anchor.getBoundingClientRect();
      var offset = rect === null ? 0 : rect.top - transcript.getBoundingClientRect().top;
      mode = next;
      if (transcript !== null) {
        transcript.setAttribute("data-mode", mode);
      }
      if (anchor !== null) {
        restoreAnchor(anchor, offset);
      }
      persist(mode);
      if (typeof opts.onChange === "function") {
        opts.onChange(mode);
      }
      return mode;
    }

    if (transcript !== null) {
      transcript.setAttribute("data-mode", mode);
    }

    return {
      mode: function () {
        return mode;
      },
      modes: function () {
        return MODES.slice();
      },
      apply: apply
    };
  }

  global.ShadowDensity = { create: create, MODES: MODES, STORAGE_KEY: STORAGE_KEY };
})(window);
