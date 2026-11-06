// shadow Web UI — the settings panel.
//
// A dialog card anchored above the gear, with THREE close paths (the X, the
// mask, document Escape) and focus restoration to the trigger. The old page
// had no settings surface at all: the theme block existed in the stylesheet
// with no writer, and `ShadowI18n.set()` existed with no caller, so neither
// choice could be made by a reader.
//
// This module owns the PANEL (open/close/focus/ARIA) and the radio wiring. The
// three decisions themselves live in their own modules — `ShadowTheme` resolves
// a scheme, `ShadowLayout` owns the columns, `ShadowDensity` owns the tier —
// so the panel never becomes a second source of truth for any of them.
(function (global) {
  "use strict";

  var FOCUSABLE =
    'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

  function create(options) {
    var opts = options || {};
    var doc = opts.document || global.document;
    var panel = doc.getElementById("settings-panel");
    var mask = doc.getElementById("settings-mask");
    var trigger = doc.getElementById("settings-toggle");
    var close = doc.getElementById("settings-close");
    if (panel === null || mask === null || trigger === null) {
      return null;
    }

    var open = false;
    var lastFocus = null;

    function focusables() {
      return Array.prototype.filter.call(panel.querySelectorAll(FOCUSABLE), function (node) {
        return node.offsetParent !== null || node === doc.activeElement;
      });
    }

    function show() {
      if (open) {
        return;
      }
      open = true;
      lastFocus = doc.activeElement;
      mask.hidden = false;
      panel.hidden = false;
      trigger.setAttribute("aria-expanded", "true");
      var first = focusables()[0];
      if (first) {
        first.focus();
      }
    }

    function hide() {
      if (!open) {
        return;
      }
      open = false;
      mask.hidden = true;
      panel.hidden = true;
      trigger.setAttribute("aria-expanded", "false");
      // Focus returns to the control that opened the panel: a dialog that
      // drops focus to <body> loses the keyboard reader's place.
      var target = lastFocus !== null && lastFocus.isConnected ? lastFocus : trigger;
      if (typeof target.focus === "function") {
        target.focus();
      }
      lastFocus = null;
    }

    function toggle() {
      if (open) {
        hide();
      } else {
        show();
      }
    }

    trigger.addEventListener("click", toggle);
    if (close !== null) {
      close.addEventListener("click", hide);
    }
    mask.addEventListener("click", hide);

    panel.addEventListener("keydown", function (ev) {
      if (ev.key === "Escape") {
        ev.preventDefault();
        ev.stopPropagation();
        hide();
        return;
      }
      if (ev.key !== "Tab") {
        return;
      }
      // Focus trap: a modal dialog must not leak focus to the page behind it.
      var nodes = focusables();
      if (nodes.length === 0) {
        return;
      }
      var first = nodes[0];
      var last = nodes[nodes.length - 1];
      if (ev.shiftKey && doc.activeElement === first) {
        ev.preventDefault();
        last.focus();
      } else if (!ev.shiftKey && doc.activeElement === last) {
        ev.preventDefault();
        first.focus();
      }
    });

    // A radio group's state has one writer (the module that owns the
    // decision). This face only reflects it, so a change made elsewhere (a
    // restored preference, a keyboard shortcut) cannot leave the panel lying.
    function sync(name, value) {
      var inputs = panel.querySelectorAll('input[name="' + name + '"]');
      for (var i = 0; i < inputs.length; i += 1) {
        inputs[i].checked = inputs[i].value === value;
      }
    }

    function onChange(name, handler) {
      var inputs = panel.querySelectorAll('input[name="' + name + '"]');
      for (var i = 0; i < inputs.length; i += 1) {
        (function (input) {
          input.addEventListener("change", function () {
            if (input.checked) {
              handler(input.value);
            }
          });
        })(inputs[i]);
      }
    }

    return {
      show: show,
      hide: hide,
      toggle: toggle,
      isOpen: function () {
        return open;
      },
      sync: sync,
      onChange: onChange,
      panel: function () {
        return panel;
      }
    };
  }

  global.ShadowSettings = { create: create };
})(window);
