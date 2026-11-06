// shadow Web UI — theme resolution and application.
//
// Three preferences, one resolved scheme:
//
//   system  follow `prefers-color-scheme` (and keep following it live)
//   light   always light
//   dark    always dark
//
// The resolved scheme is written to TWO places, and both are load-bearing:
//
//   - `html[data-theme]` selects the token palette in style.css;
//   - `documentElement.style.colorScheme` makes the UA paint native chrome
//     (scrollbars, radio buttons, the caret) in the same scheme. Writing only
//     the attribute is what produced dark system scrollbars on a white page
//     (measured under a dark OS), because `:root { color-scheme: light dark }`
//     tells the UA to follow the OS regardless of the palette.
//
// The module owns no UI: the settings panel calls `set()` and `current()`, and
// the storage key is exported so a test can pin persistence.
(function (global) {
  "use strict";

  var STORAGE_KEY = "shadow.webui.theme";
  var PREFERENCES = ["system", "light", "dark"];
  var DEFAULT_PREFERENCE = "light";

  function isPreference(value) {
    return PREFERENCES.indexOf(value) >= 0;
  }

  // Pure: the one place a preference becomes a scheme. `systemDark` is passed
  // in rather than read here so the decision is testable without a browser
  // media query.
  function resolve(preference, systemDark) {
    var pref = isPreference(preference) ? preference : DEFAULT_PREFERENCE;
    if (pref === "system") {
      return systemDark === true ? "dark" : "light";
    }
    return pref;
  }

  function create(options) {
    var opts = options || {};
    var storage = opts.storage || global.localStorage;
    var root = opts.root || (global.document ? global.document.documentElement : null);
    var media =
      typeof global.matchMedia === "function"
        ? global.matchMedia("(prefers-color-scheme: dark)")
        : null;
    var preference = readStored();
    var scheme = resolve(preference, media !== null && media.matches);

    function readStored() {
      try {
        var stored = storage.getItem(STORAGE_KEY);
        return isPreference(stored) ? stored : DEFAULT_PREFERENCE;
      } catch (err) {
        // A privacy mode can throw; a theme preference is not worth a broken
        // page.
        return DEFAULT_PREFERENCE;
      }
    }

    function persist(next) {
      try {
        storage.setItem(STORAGE_KEY, next);
      } catch (err) {
        // Same reason: the switch still works for this page view.
      }
    }

    function apply() {
      scheme = resolve(preference, media !== null && media.matches);
      if (root !== null) {
        root.setAttribute("data-theme", scheme);
        root.style.colorScheme = scheme;
      }
      if (typeof opts.onChange === "function") {
        opts.onChange(scheme, preference);
      }
      return scheme;
    }

    // A system flip while the preference is `system` must repaint at once —
    // that is the difference between "follows the system" and "was light when
    // the page loaded".
    if (media !== null && typeof media.addEventListener === "function") {
      media.addEventListener("change", function () {
        if (preference === "system") {
          apply();
        }
      });
    }

    apply();

    return {
      preference: function () {
        return preference;
      },
      scheme: function () {
        return scheme;
      },
      set: function (next) {
        if (!isPreference(next)) {
          return preference;
        }
        preference = next;
        persist(preference);
        apply();
        return preference;
      },
      refresh: apply
    };
  }

  global.ShadowTheme = {
    create: create,
    resolve: resolve,
    isPreference: isPreference,
    PREFERENCES: PREFERENCES,
    DEFAULT_PREFERENCE: DEFAULT_PREFERENCE,
    STORAGE_KEY: STORAGE_KEY
  };
})(window);
