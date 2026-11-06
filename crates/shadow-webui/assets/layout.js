// shadow Web UI — the three-column layout state: sidebar open/closed, rail
// open/closed, the rail's dragged width.
//
// Why this is its own module: the layout has THREE forces acting on it and
// they must be ordered, or the columns fight each other.
//
//   1. the reader's explicit choice (a click) — wins over everything;
//   2. the viewport (below 1024px the sidebar collapses, below 820px it
//      becomes an overlay drawer);
//   3. the default (both open).
//
// The old sheet expressed 2 with `display: none` and had no 1 at all, so on a
// laptop the rail simply vanished and there was no control anywhere to bring
// it back. Here 2 only supplies a DEFAULT; a stored choice sets
// `data-pinned="true"`, which the media queries in style.css respect.
//
// Nothing in this module reads or writes conversation state: it is a pure
// presentation controller, and every decision it makes is one attribute write.
(function (global) {
  "use strict";

  var SIDEBAR_KEY = "shadow.webui.sidebar";
  var RAIL_KEY = "shadow.webui.rail";
  var RAIL_WIDTH_KEY = "shadow.webui.railWidth";
  var RAIL_MIN = 300;
  var RAIL_MAX = 560;

  // Pure: the viewport's default for the sidebar, used only when the reader
  // has not chosen. `narrow` is passed in so the rule is testable.
  function defaultSidebarOpen(width) {
    return !(typeof width === "number" && width < 1024);
  }

  function defaultRailOpen(width) {
    return !(typeof width === "number" && width < 1180);
  }

  function clampRailWidth(px) {
    var value = typeof px === "number" && isFinite(px) ? Math.round(px) : 360;
    return Math.min(RAIL_MAX, Math.max(RAIL_MIN, value));
  }

  function create(options) {
    var opts = options || {};
    var doc = opts.document || global.document;
    var storage = opts.storage || global.localStorage;
    var sidebar = doc.getElementById("sidebar");
    var rail = doc.getElementById("rail");
    var sidebarToggle = doc.getElementById("sidebar-toggle");
    var railToggle = doc.getElementById("rail-toggle");
    var railClose = doc.getElementById("rail-close");

    function viewportWidth() {
      return doc.documentElement ? doc.documentElement.clientWidth : 1280;
    }

    function readStored(key) {
      try {
        var value = storage.getItem(key);
        return value === "open" || value === "closed" ? value : null;
      } catch (err) {
        return null;
      }
    }

    function persist(key, value) {
      try {
        storage.setItem(key, value);
      } catch (err) {
        // The switch still works for this page view.
      }
    }

    var sidebarChoice = readStored(SIDEBAR_KEY);
    var railChoice = readStored(RAIL_KEY);
    var railWidth = 360;
    var hasStoredWidth = false;
    try {
      var storedWidth = storage.getItem(RAIL_WIDTH_KEY);
      // `Number(null)` is 0, and clamping 0 would silently open every page at
      // the 300px floor instead of the 360px default (measured).
      var parsed = storedWidth === null ? NaN : Number(storedWidth);
      if (isFinite(parsed)) {
        railWidth = clampRailWidth(parsed);
        hasStoredWidth = true;
      }
    } catch (err) {
      railWidth = 360;
    }

    function setSidebar(open, byReader) {
      if (sidebar === null) {
        return;
      }
      sidebar.setAttribute("data-open", open ? "true" : "false");
      // A reader's click pins the column: the media queries must stop
      // overriding it, or the panel slams shut the moment the window is
      // resized.
      if (byReader === true) {
        sidebar.setAttribute("data-pinned", "true");
        sidebarChoice = open ? "open" : "closed";
        persist(SIDEBAR_KEY, sidebarChoice);
      }
      if (sidebarToggle !== null) {
        sidebarToggle.setAttribute("aria-expanded", open ? "true" : "false");
        sidebarToggle.setAttribute("aria-label", open ? label("sidebar.collapse") : label("sidebar.expand"));
        sidebarToggle.setAttribute("title", open ? label("sidebar.collapse") : label("sidebar.expand"));
      }
    }

    function setRail(open, byReader) {
      if (rail === null) {
        return;
      }
      rail.setAttribute("data-open", open ? "true" : "false");
      if (byReader === true) {
        railChoice = open ? "open" : "closed";
        persist(RAIL_KEY, railChoice);
      }
      if (railToggle !== null) {
        railToggle.setAttribute("aria-expanded", open ? "true" : "false");
        railToggle.setAttribute("aria-label", open ? label("rail.collapse") : label("rail.expand"));
        railToggle.setAttribute("title", open ? label("rail.collapse") : label("rail.expand"));
      }
    }

    // Wording goes through the page's one language table; the fallback (the
    // key) matches every other module when the table has not loaded.
    function label(key) {
      var text = global.ShadowI18nText;
      if (text && typeof text.t === "function") {
        return text.t(key);
      }
      return key;
    }

    function applyStored() {
      var width = viewportWidth();
      var sidebarOpen =
        sidebarChoice === null ? defaultSidebarOpen(width) : sidebarChoice === "open";
      setSidebar(sidebarOpen, false);
      if (sidebarChoice !== null) {
        sidebar.setAttribute("data-pinned", "true");
      }
      var railOpen = railChoice === null ? defaultRailOpen(width) : railChoice === "open";
      setRail(railOpen, false);
    }

    if (sidebarToggle !== null) {
      sidebarToggle.addEventListener("click", function () {
        setSidebar(sidebar.getAttribute("data-open") !== "true", true);
      });
    }
    if (railToggle !== null) {
      railToggle.addEventListener("click", function () {
        setRail(rail.getAttribute("data-open") !== "true", true);
      });
    }
    if (railClose !== null) {
      railClose.addEventListener("click", function () {
        setRail(false, true);
      });
    }

    // The drag handle. Pointer capture is what keeps the drag alive when the
    // pointer outruns the 8px strip (it always does).
    var resizer = rail === null ? null : rail.querySelector(".rail-resizer");
    if (resizer !== null) {
      resizer.addEventListener("pointerdown", function (ev) {
        ev.preventDefault();
        resizer.setPointerCapture(ev.pointerId);
        var startX = ev.clientX;
        var startWidth = rail.getBoundingClientRect().width;
        function move(moveEv) {
          var next = clampRailWidth(startWidth + (startX - moveEv.clientX));
          railWidth = next;
          rail.style.width = next + "px";
        }
        function up() {
          resizer.removeEventListener("pointermove", move);
          resizer.removeEventListener("pointerup", up);
          resizer.removeEventListener("pointercancel", up);
          persist(RAIL_WIDTH_KEY, String(railWidth));
        }
        resizer.addEventListener("pointermove", move);
        resizer.addEventListener("pointerup", up);
        resizer.addEventListener("pointercancel", up);
      });
    }

    applyStored();
    // Only a DRAGGED width becomes an inline style. Writing the default inline
    // would outrank the responsive `--w-rail` (300px below 1180), so the rail
    // would keep 360 on a laptop where CSS means 300 (measured).
    if (rail !== null && hasStoredWidth) {
      rail.style.width = railWidth + "px";
    }

    return {
      sidebarOpen: function () {
        return sidebar !== null && sidebar.getAttribute("data-open") === "true";
      },
      railOpen: function () {
        return rail !== null && rail.getAttribute("data-open") === "true";
      },
      setSidebar: function (open) {
        setSidebar(open, true);
      },
      setRail: function (open) {
        setRail(open, true);
      },
      // A viewport change re-applies the defaults for a reader who never
      // chose, and leaves a pinned column alone.
      relayout: applyStored,
      // The column switches carry a label that depends on their STATE
      // ("collapse" while open, "expand" while closed), so a language change
      // cannot just re-read the static `data-i18n-attr` key: this re-applies
      // the label for whatever state each column is in, without moving it.
      refreshLabels: function () {
        if (sidebar !== null) {
          setSidebar(sidebar.getAttribute("data-open") === "true", false);
        }
        if (rail !== null) {
          setRail(rail.getAttribute("data-open") === "true", false);
        }
      }
    };
  }

  global.ShadowLayout = {
    create: create,
    defaultSidebarOpen: defaultSidebarOpen,
    defaultRailOpen: defaultRailOpen,
    clampRailWidth: clampRailWidth,
    SIDEBAR_KEY: SIDEBAR_KEY,
    RAIL_KEY: RAIL_KEY,
    RAIL_WIDTH_KEY: RAIL_WIDTH_KEY
  };
})(window);
