// shadow Web UI — markdown renderer (GFM subset, zero dependencies).
//
// The assistant's text is markdown. Rendering it is a security boundary: the
// input comes from a model, so it is treated as UNTRUSTED. Two rules hold
// everywhere in this file:
//
//   1. **No HTML is ever interpreted.** There is no `innerHTML` in this file,
//      and there never will be. Tags such as `<script>` or `<img onerror=…>`
//      come out as literal text, which is what a markdown document is
//      supposed to do with them.
//   2. **Only safe link protocols.** `javascript:` and `data:` are dropped,
//      because the model can emit them and a click is a script execution.
//
// The subset is what a coding agent actually produces: fenced code, headings,
// lists, tables, block quotes, rules, and the inline forms (code, emphasis,
// links). It is deliberately NOT CommonMark — no reference links, no nested
// emphasis edge cases, no HTML passthrough. A subset that is fully understood
// beats a parser whose corners are unknown.
//
// Streaming contract: an UNTERMINATED fence renders as plain text. Re-parsing
// a half-written block into a partial `pre` would rebuild that subtree on
// every delta (and lose the reader's scroll position); as text it merely
// grows.
(function (global) {
  "use strict";

  var SAFE_PROTOCOLS = ["http:", "https:", "mailto:"];

  // UI wording goes through the language table (design spec §3.18). The
  // fallback (key shown) matches every other module's behaviour, so this file
  // stays usable in isolation (a unit probe that loads only it).
  function t(key, params) {
    if (global.ShadowI18nText && typeof global.ShadowI18nText.t === "function") {
      return global.ShadowI18nText.t(key, params);
    }
    return key;
  }

  // ---- inline ------------------------------------------------------------

  // Splits text into text / code / emphasis / link nodes, then builds them.
  // Extracted markers are matched by position so overlapping constructs
  // cannot re-scan each other's output.
  function appendInline(parent, text) {
    var rest = text;
    while (rest.length > 0) {
      var match = rest.match(/^(`+)([\s\S]*?)\1/);
      if (match) {
        var code = document.createElement("code");
        // Inline code is verbatim: markdown inside it is NOT parsed, which is
        // the whole point of a code span.
        code.textContent = match[2];
        parent.appendChild(code);
        rest = rest.slice(match[0].length);
        continue;
      }
      match = rest.match(/^\*\*([\s\S]+?)\*\*/);
      if (match) {
        var strong = document.createElement("strong");
        appendInline(strong, match[1]);
        parent.appendChild(strong);
        rest = rest.slice(match[0].length);
        continue;
      }
      match = rest.match(/^__([\s\S]+?)__/);
      if (match) {
        var bold = document.createElement("strong");
        appendInline(bold, match[1]);
        parent.appendChild(bold);
        rest = rest.slice(match[0].length);
        continue;
      }
      match = rest.match(/^\*([^*\n]+)\*/);
      if (match) {
        var em = document.createElement("em");
        appendInline(em, match[1]);
        parent.appendChild(em);
        rest = rest.slice(match[0].length);
        continue;
      }
      match = rest.match(/^\[([^\]\n]*)\]\(([^)\s]+)\)/);
      if (match) {
        var href = safeHref(match[2]);
        if (href === null) {
          // An unsafe protocol renders as its own text. Dropping the label
          // would silently delete content the model produced.
          parent.appendChild(document.createTextNode(match[1] + " (" + match[2] + ")"));
        } else {
          var link = document.createElement("a");
          link.href = href;
          link.rel = "noopener noreferrer";
          link.textContent = match[1];
          parent.appendChild(link);
        }
        rest = rest.slice(match[0].length);
        continue;
      }
      // No construct at this position: consume one character and continue.
      // Collecting a run up to the next plausible marker keeps this from
      // doing one text node per character.
      var literal = rest.match(/^[^`*[_]+/);
      if (literal) {
        parent.appendChild(document.createTextNode(literal[0]));
        rest = rest.slice(literal[0].length);
      } else {
        parent.appendChild(document.createTextNode(rest[0]));
        rest = rest.slice(1);
      }
    }
  }

  // Returns the href to use, or null when the protocol is not allowed.
  // A relative URL (`/x`, `#y`, `x`) is allowed: it cannot execute script.
  function safeHref(raw) {
    var value = String(raw || "").trim();
    if (value === "") {
      return null;
    }
    var lower = value.toLowerCase();
    // A colon before any slash is a scheme. `javascript:alert(1)` and
    // `data:text/html,…` are the shapes that matter here.
    var colon = lower.indexOf(":");
    var slash = lower.indexOf("/");
    if (colon >= 0 && (slash < 0 || colon < slash)) {
      var scheme = lower.slice(0, colon + 1);
      if (SAFE_PROTOCOLS.indexOf(scheme) < 0) {
        return null;
      }
    }
    return value;
  }

  // ---- block -------------------------------------------------------------

  var FENCE = /^\s*(```+|~~~+)\s*([\w+-]*)\s*$/;
  var HEADING = /^\s{0,3}(#{1,6})\s+(.*)$/;
  var RULE = /^\s{0,3}([-*_])\s*(?:\1\s*){2,}$/;
  var UL_ITEM = /^(\s*)[-*+]\s+(.*)$/;
  var OL_ITEM = /^(\s*)(\d+)[.)]\s+(.*)$/;
  var QUOTE = /^\s{0,3}>\s?(.*)$/;
  var TABLE_SEP = /^\s*\|?\s*:?-{1,}:?\s*(\|\s*:?-{1,}:?\s*)*\|?\s*$/;

  function isTableRow(line) {
    return line.indexOf("|") >= 0;
  }

  function splitRow(line) {
    var body = line.trim();
    if (body.startsWith("|")) {
      body = body.slice(1);
    }
    if (body.endsWith("|")) {
      body = body.slice(0, -1);
    }
    return body.split("|").map(function (cell) {
      return cell.trim();
    });
  }

  function makeHeading(level, text) {
    var node = document.createElement("h" + level);
    appendInline(node, text);
    return node;
  }

  // ---- code colouring (design spec §3.6) -------------------------------
  //
  // Four semantic tokens only. This is a colouring pass, not a parser: it
  // never changes the text, so copy/paste stays byte-identical to the fence.
  // Languages differ in their line-comment marker, which is the one thing a
  // language-agnostic scan cannot guess; everything else is a shared,
  // conservative heuristic (a regex literal in JS will read as code, not as a
  // string — a colour miss is cheaper than a wrong-coloured string).
  var KEYWORDS = {};
  (
    "fn let mut const static struct enum impl trait pub use mod crate self super match " +
    "if else for while loop return break continue async await move ref where type dyn unsafe " +
    "extern function var new class extends import export default from this typeof instanceof " +
    "in of try catch finally throw switch case do void null true false undefined def elif " +
    "except raise with as pass lambda None True False and or not is global nonlocal yield " +
    "assert del package func go defer chan select map range interface nil echo then fi done local"
  )
    .split(" ")
    .forEach(function (word) {
      KEYWORDS[word] = true;
    });

  function lineCommentMarkers(language) {
    var lang = String(language || "").toLowerCase();
    if (
      lang === "python" ||
      lang === "py" ||
      lang === "sh" ||
      lang === "bash" ||
      lang === "shell" ||
      lang === "yaml" ||
      lang === "yml" ||
      lang === "ruby" ||
      lang === "rb" ||
      lang === "toml"
    ) {
      return ["#"];
    }
    if (lang === "sql" || lang === "lua" || lang === "haskell") {
      return ["--"];
    }
    return ["//"];
  }

  function highlightInto(code, text, language) {
    var markers = lineCommentMarkers(language);
    var i = 0;
    var buffer = "";

    function flush() {
      if (buffer !== "") {
        code.appendChild(document.createTextNode(buffer));
        buffer = "";
      }
    }

    function span(cls, value) {
      flush();
      var node = document.createElement("span");
      node.className = cls;
      node.textContent = value;
      code.appendChild(node);
    }

    while (i < text.length) {
      var ch = text.charAt(i);
      var marker = "";
      for (var m = 0; m < markers.length; m += 1) {
        if (text.substr(i, markers[m].length) === markers[m]) {
          marker = markers[m];
          break;
        }
      }
      if (marker !== "") {
        var lineEnd = text.indexOf("\n", i);
        if (lineEnd < 0) {
          lineEnd = text.length;
        }
        span("tok-comment", text.slice(i, lineEnd));
        i = lineEnd;
        continue;
      }
      if (ch === "/" && text.charAt(i + 1) === "*") {
        var close = text.indexOf("*/", i + 2);
        close = close < 0 ? text.length : close + 2;
        span("tok-comment", text.slice(i, close));
        i = close;
        continue;
      }
      if (ch === '"' || ch === "'" || ch === "`") {
        var j = i + 1;
        while (j < text.length) {
          if (text.charAt(j) === "\\") {
            j += 2;
            continue;
          }
          if (text.charAt(j) === ch) {
            j += 1;
            break;
          }
          j += 1;
        }
        span("tok-string", text.slice(i, j));
        i = j;
        continue;
      }
      if (/[A-Za-z_$]/.test(ch)) {
        var k = i + 1;
        while (k < text.length && /[A-Za-z0-9_$]/.test(text.charAt(k))) {
          k += 1;
        }
        var word = text.slice(i, k);
        if (KEYWORDS[word] === true) {
          span("tok-keyword", word);
        } else if (text.charAt(k) === "(") {
          span("tok-fn", word);
        } else {
          buffer += word;
        }
        i = k;
        continue;
      }
      buffer += ch;
      i += 1;
    }
    flush();
  }

  function makeCodeBlock(language, lines) {
    var wrapper = document.createElement("div");
    wrapper.className = "code-block";
    var body = document.createElement("pre");
    var code = document.createElement("code");
    // Verbatim: no inline parsing inside a fence. Colouring wraps ranges in
    // spans without touching the characters between them.
    highlightInto(code, lines.join("\n"), language);
    if (language !== "") {
      code.className = "language-" + language;
    }
    body.appendChild(code);

    var head = document.createElement("div");
    head.className = "code-block-head";
    var tag = document.createElement("span");
    tag.className = "code-lang";
    tag.textContent = language === "" ? "text" : language;
    head.appendChild(tag);
    // Copy lives in the HEAD, not inside the <pre>: the body's text is
    // rewritten on every streaming frame, and an element child of it would be
    // wiped by that write.
    var copy = document.createElement("button");
    copy.type = "button";
    copy.className = "code-copy";
    copy.textContent = t("code.copy");
    copy.addEventListener("click", function () {
      var text = body.textContent;
      var done = function () {
        copy.textContent = t("code.copied");
      };
      if (navigator.clipboard && typeof navigator.clipboard.writeText === "function") {
        navigator.clipboard.writeText(text).then(done, function () {});
        return;
      }
      // A page served outside a secure context has no async clipboard; the
      // textarea trick is the only face left. Failing over is not worth it.
      var scratch = document.createElement("textarea");
      scratch.value = text;
      document.body.appendChild(scratch);
      scratch.select();
      try {
        document.execCommand("copy");
        done();
      } catch (err) {
        // Silent: the reader still has the visible text to select.
      }
      document.body.removeChild(scratch);
    });
    head.appendChild(copy);

    wrapper.appendChild(head);
    wrapper.appendChild(body);
    return wrapper;
  }


  function makeParagraph(lines) {
    var node = document.createElement("p");
    appendInline(node, lines.join("\n"));
    return node;
  }

  function renderInto(parent, source) {
    var lines = String(source || "").split(/\r?\n/);
    var index = 0;
    while (index < lines.length) {
      var line = lines[index];

      if (line.trim() === "") {
        index += 1;
        continue;
      }

      // Fenced code. An UNTERMINATED fence is not a code block: during
      // streaming the closing fence has not arrived yet, and rendering a
      // half block would rebuild it on every delta. It falls through to the
      // paragraph path (literal text) instead.
      var fence = line.match(FENCE);
      if (fence) {
        var marker = fence[1];
        var language = fence[2] || "";
        var body = [];
        var closed = false;
        index += 1;
        while (index < lines.length) {
          var candidate = lines[index];
          var closing = candidate.match(FENCE);
          if (closing && closing[1][0] === marker[0] && closing[1].length >= marker.length) {
            closed = true;
            index += 1;
            break;
          }
          body.push(candidate);
          index += 1;
        }
        if (closed) {
          parent.appendChild(makeCodeBlock(language, body));
        } else {
          // Unterminated: emit the raw text so the reader sees it growing.
          parent.appendChild(makeParagraph([line].concat(body)));
        }
        continue;
      }

      var heading = line.match(HEADING);
      if (heading) {
        parent.appendChild(makeHeading(heading[1].length, heading[2]));
        index += 1;
        continue;
      }

      if (RULE.test(line)) {
        parent.appendChild(document.createElement("hr"));
        index += 1;
        continue;
      }

      // GFM table: a row of cells followed by a separator row.
      if (
        isTableRow(line) &&
        index + 1 < lines.length &&
        TABLE_SEP.test(lines[index + 1]) &&
        lines[index + 1].indexOf("-") >= 0
      ) {
        var header = splitRow(line);
        index += 2;
        var table = document.createElement("table");
        var thead = document.createElement("thead");
        var headRow = document.createElement("tr");
        header.forEach(function (cell) {
          var th = document.createElement("th");
          appendInline(th, cell);
          headRow.appendChild(th);
        });
        thead.appendChild(headRow);
        table.appendChild(thead);
        var tbody = document.createElement("tbody");
        while (index < lines.length && isTableRow(lines[index]) && lines[index].trim() !== "") {
          var cells = splitRow(lines[index]);
          var row = document.createElement("tr");
          cells.forEach(function (cell) {
            var td = document.createElement("td");
            appendInline(td, cell);
            row.appendChild(td);
          });
          tbody.appendChild(row);
          index += 1;
        }
        table.appendChild(tbody);
        var wrap = document.createElement("div");
        wrap.className = "table-wrap";
        wrap.appendChild(table);
        parent.appendChild(wrap);
        continue;
      }

      // Block quote: consecutive `>` lines become one quote.
      if (QUOTE.test(line)) {
        var quoted = [];
        while (index < lines.length && QUOTE.test(lines[index])) {
          quoted.push(lines[index].match(QUOTE)[1]);
          index += 1;
        }
        var quote = document.createElement("blockquote");
        renderInto(quote, quoted.join("\n"));
        parent.appendChild(quote);
        continue;
      }

      // Lists. One list per run of same-kind items; nesting is one level
      // (an indented item goes into a nested list) — deeper nesting is
      // flattened, because the assistant's output does not use it and a
      // wrong hierarchy is worse than a flat one.
      if (UL_ITEM.test(line) || OL_ITEM.test(line)) {
        var ordered = OL_ITEM.test(line);
        var list = document.createElement(ordered ? "ol" : "ul");
        while (index < lines.length) {
          var item = ordered ? lines[index].match(OL_ITEM) : lines[index].match(UL_ITEM);
          if (!item) {
            break;
          }
          var li = document.createElement("li");
          appendInline(li, ordered ? item[3] : item[2]);
          list.appendChild(li);
          index += 1;
          // A continuation line (indented, not a new item) joins the item.
          while (
            index < lines.length &&
            lines[index].trim() !== "" &&
            !UL_ITEM.test(lines[index]) &&
            !OL_ITEM.test(lines[index]) &&
            /^\s{2,}/.test(lines[index])
          ) {
            appendInline(li, "\n" + lines[index].trim());
            index += 1;
          }
        }
        parent.appendChild(list);
        continue;
      }

      // Paragraph: consume until a blank line or a block-starting line.
      var paragraph = [];
      while (index < lines.length) {
        var current = lines[index];
        if (current.trim() === "") {
          break;
        }
        if (
          FENCE.test(current) ||
          HEADING.test(current) ||
          RULE.test(current) ||
          QUOTE.test(current) ||
          UL_ITEM.test(current) ||
          OL_ITEM.test(current)
        ) {
          break;
        }
        paragraph.push(current);
        index += 1;
      }
      parent.appendChild(makeParagraph(paragraph));
    }
  }

  // Renders `source` into a fresh container. The caller appends it, so a
  // re-render during streaming replaces one subtree instead of patching many.
  function render(source) {
    var root = document.createElement("div");
    root.className = "markdown";
    renderInto(root, source);
    return root;
  }

  global.ShadowMarkdown = { render: render, safeHref: safeHref };
})(window);
