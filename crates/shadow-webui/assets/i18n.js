// shadow Web UI — UI text lookup (design spec §3.18).
//
// The server never sends translated sentences: it sends structured CODES
// (`kind`, `decision`, `notice.kind`, error classes). This module is the only
// place that turns those codes, and the UI's own wording, into a sentence.
//
// Lookup order: current language → fallback chain (`zh-CN` → `zh`) → `common`
// → the key itself. Showing the key (not an empty string) is deliberate: a
// missing translation must be findable, never a blank space.
//
// What is NOT translated (design spec §3.18.3): tool NAMES (`bash`, `read`,
// `grep` — the reader searches for these and matches them against docs), JSON
// field names, command text, file content, user input, model output, session
// titles, and an error's own `message`. Only the UI's wording and the error
// CLASS are translated.
(function (global) {
  "use strict";

  var STORAGE_KEY = "shadow.webui.lang";
  var FALLBACK = { "zh-CN": "zh", en: "en" };

  // The language the page was built in. `zh` is the source of truth for the
  // key set; `en` must cover exactly the same keys.
  function create(options) {
    var opts = options || {};
    var tables = opts.tables || {};
    var storage = opts.storage || global.localStorage;
    var lang = resolve(opts.query, storage, global.navigator);

    function resolve(query, store, navigator_) {
      // 1. `?lang=` — the e2e and a shared link both need a deterministic page.
      if (typeof query === "string" && query !== "") {
        var normalized = normalize(query);
        if (normalized !== null) {
          return normalized;
        }
      }
      // 2. An explicit earlier choice.
      try {
        var stored = store.getItem(STORAGE_KEY);
        if (typeof stored === "string" && stored !== "") {
          var fromStore = normalize(stored);
          if (fromStore !== null) {
            return fromStore;
          }
        }
      } catch (err) {
        // A privacy mode can throw; a language preference is not worth a
        // broken page.
      }
      // 3. The browser's own preference list, exact match before primary
      //    subtag (`zh-CN` before `zh`).
      var list = navigator_ && navigator_.languages ? navigator_.languages : [];
      for (var i = 0; i < list.length; i += 1) {
        var matched = normalize(list[i]);
        if (matched !== null) {
          return matched;
        }
      }
      return "zh";
    }

    // Maps a candidate tag onto a language we HAVE, or null.
    function normalize(tag) {
      if (typeof tag !== "string") {
        return null;
      }
      var lower = tag.toLowerCase();
      if (Object.prototype.hasOwnProperty.call(tables, lower)) {
        return lower;
      }
      var primary = lower.split("-")[0];
      if (Object.prototype.hasOwnProperty.call(tables, primary)) {
        return primary;
      }
      return null;
    }

    function lookup(key) {
      var chain = [lang, FALLBACK[lang], "zh"];
      for (var i = 0; i < chain.length; i += 1) {
        var table = tables[chain[i]];
        if (table && Object.prototype.hasOwnProperty.call(table, key)) {
          return table[key];
        }
      }
      // Not found: the key itself. A blank would hide the defect.
      return key;
    }

    // `t(key, params)` substitutes `{name}` placeholders. Substitution is
    // textual on purpose: no HTML, no formatting language, nothing that could
    // reintroduce an injection face through a translation.
    function t(key, params) {
      var template = lookup(key);
      if (!params) {
        return template;
      }
      return template.replace(/\{(\w+)\}/g, function (whole, name) {
        if (Object.prototype.hasOwnProperty.call(params, name)) {
          return String(params[name]);
        }
        return whole;
      });
    }

    // Numbers and times follow the language, never a hand-built `MM:SS`.
    function language() {
      return lang === "zh" ? "zh-CN" : lang;
    }

    function set(next) {
      var normalized = normalize(next);
      if (normalized === null) {
        return lang;
      }
      lang = normalized;
      try {
        storage.setItem(STORAGE_KEY, lang);
      } catch (err) {
        // Same reason as above.
      }
      syncDocumentLanguage();
      if (typeof opts.onChange === "function") {
        opts.onChange(lang);
      }
      return lang;
    }

    // The document's `lang` attribute is what assistive tech reads; a stale
    // value misreports the page's language to every screen reader.
    function syncDocumentLanguage() {
      if (typeof document !== "undefined" && document.documentElement) {
        document.documentElement.setAttribute("lang", language());
      }
    }

    function formatNumber(value) {
      try {
        return new Intl.NumberFormat(language()).format(value);
      } catch (err) {
        return String(value);
      }
    }

    function formatTime(millis) {
      try {
        return new Intl.DateTimeFormat(language(), {
          hour: "2-digit",
          minute: "2-digit",
          second: "2-digit"
        }).format(new Date(millis));
      } catch (err) {
        return "";
      }
    }

    function formatPercent(ratio) {
      try {
        return new Intl.NumberFormat(language(), {
          style: "percent",
          maximumFractionDigits: 0
        }).format(ratio);
      } catch (err) {
        return Math.round(ratio * 100) + "%";
      }
    }

    syncDocumentLanguage();

    return {
      t: t,
      lang: function () {
        return lang;
      },
      language: language,
      set: set,
      formatNumber: formatNumber,
      formatTime: formatTime,
      formatPercent: formatPercent,
      // The key set, so a test can compare the two tables.
      keys: function (which) {
        return Object.keys(tables[which] || {});
      }
    };
  }

  global.ShadowI18n = { create: create, STORAGE_KEY: STORAGE_KEY };
})(window);
