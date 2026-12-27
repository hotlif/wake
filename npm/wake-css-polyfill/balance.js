// Measure short headings without changing the original text nodes, selection,
// event handlers and accessibility names intact while measuring line breaks.
export default function installBalance(rules, watch) {
  if (typeof window === "undefined" || !window.document ||
      window.CSS.supports("text-wrap", "balance")) return;
  var doc = window.document;
  var probe, cache = new WeakMap();
  // Rebuild only text and box metrics in the isolated probe. Copying live DOM
  // would duplicate IDs, network requests and custom element callbacks.
  function inlineRuns(el, resize) {
    var budget = 64;
    function collect(parent) {
      var runs = [];
      for (var n = parent.firstChild; n; n = n.nextSibling) {
        if (!budget--) return null;
        if (n.nodeType === 3) {
          runs.push(n.data);
          continue;
        }
        if (n.nodeType !== 1) continue;
        if (n.tagName === "BR" || n.tagName === "WBR") {
          runs.push(n.tagName === "BR" ? 1 : 2);
          continue;
        }
        if (!/^(SUP|SUB|SPAN|A|STRONG|B|EM|I|SMALL|MARK|CODE|U|S|KBD|SAMP|VAR|ABBR|TIME|DEL|INS|CITE|DFN|BDI|LABEL|IMG|svg)$/.test(n.tagName)) return null;
        var s = window.getComputedStyle(n);
        if (s.display === "none") continue;
        if (s.position !== "static" && s.position !== "relative") return null;
        var box = {marginLeft:s.marginLeft, marginRight:s.marginRight};
        if (s.display === "inline-block" || s.display === "inline-flex" || s.display === "inline-grid" || n.tagName === "IMG" || n.tagName === "svg") {
          if (resize) resize.observe(n);
          box.display = "inline-block";
          box.width = n.getBoundingClientRect().width + "px";
          box.height = "0";
          runs.push([box, []]);
          continue;
        }
        if (s.display !== "inline" || (s.whiteSpace !== "normal" && s.whiteSpace !== "nowrap")) return null;
        box.direction = s.direction;
        box.unicodeBidi = s.unicodeBidi;
        box.font = s.font;
        box.letterSpacing = s.letterSpacing;
        box.wordSpacing = s.wordSpacing;
        box.textTransform = s.textTransform;
        box.whiteSpace = s.whiteSpace;
        box.paddingLeft = (parseFloat(s.paddingLeft) + parseFloat(s.borderLeftWidth)) + "px";
        box.paddingRight = (parseFloat(s.paddingRight) + parseFloat(s.borderRightWidth)) + "px";
        box.lineHeight = "20px";
        var children = collect(n);
        if (!children) return null;
        runs.push([box, children]);
      }
      return runs;
    }
    return collect(el);
  }
  function append(parent, runs) {
    runs.forEach(function (run) {
      if (typeof run === "number") {
        parent.appendChild(doc.createElement(run === 1 ? "br" : "wbr"));
        return;
      }
      if (typeof run === "string") {
        parent.appendChild(doc.createTextNode(run));
        return;
      }
      var span = doc.createElement("span");
      Object.assign(span.style, run[0]);
      append(span, run[1]);
      parent.appendChild(span);
    });
  }
  function measure(style, text, width, runs) {
    if (!probe) {
      var host = doc.createElement("div");
      host.style.cssText = "position:fixed;top:0;left:-100000px;visibility:hidden;contain:strict;pointer-events:none";
      probe = doc.createElement("div");
      host.attachShadow({mode:"closed"}).appendChild(probe);
      doc.documentElement.appendChild(host);
    }
    probe.style.direction = style.direction;
    probe.style.wordBreak = style.wordBreak;
    probe.style.overflowWrap = style.overflowWrap;
    probe.style.font = style.font;
    probe.style.letterSpacing = style.letterSpacing;
    probe.style.wordSpacing = style.wordSpacing;
    probe.style.textTransform = style.textTransform;
    probe.style.lineHeight = "20px";
    probe.textContent = runs ? "" : text;
    if (runs) append(probe, runs);
    function lines(size) {
      probe.style.width = size + "px";
      return probe.offsetHeight / 20;
    }
    var count = lines(width);
    if (count < 2 || count > 6) return 0;
    var low = 0, high = width;
    while (high - low > 1) {
      var middle = Math.floor((low + high) / 2);
      if (lines(middle) > count) low = middle;
      else high = middle;
    }
    return Math.floor(width - high);
  }
  watch(rules, function (el, rule, resize) {
    var key = rule[0], attr = rule[2], style = window.getComputedStyle(el);
    var text = el.textContent;
    if (resize) resize.observe(el);
    var eligible = text.length <= 1024 && style.whiteSpace === "normal" &&
      style.writingMode === "horizontal-tb" && style.display === "block" &&
      (style.boxSizing === "border-box" ||
       (el.computedStyleMap && String(el.computedStyleMap().get("width")) === "auto"));
    var runs = eligible && el.children.length ? inlineRuns(el, resize) : undefined;
    if (!eligible || runs === null || !el.clientWidth) {
      el.removeAttribute(attr);
      cache.delete(el);
      return;
    }
    var signature = [runs ? JSON.stringify(runs) : text, el.clientWidth, style.font, style.textAlign, style.direction, style.wordBreak, style.overflowWrap,
      style.letterSpacing, style.wordSpacing, style.textTransform, doc.fonts && doc.fonts.status].join("\n");
    if (cache.get(el) === signature) return;
    cache.set(el, signature);
    el.removeAttribute(attr);
    var left = parseFloat(style.paddingLeft), right = parseFloat(style.paddingRight);
    var gap = measure(style, text, el.clientWidth - left - right, runs);
    if (!gap) return;
    var align = style.textAlign;
    var offset = align === "center" ? gap / 2 :
      (align === "right" || (align === "start" && style.direction === "rtl")) ? gap : 0;
    el.style.setProperty(key + "-l", left + offset + "px");
    el.style.setProperty(key + "-r", right + gap - offset + "px");
    el.setAttribute(attr, "");
  }, true, true);
}
