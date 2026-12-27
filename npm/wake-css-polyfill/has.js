// The compiler supplies tokenized relative branches and An+B coefficients.
export default function installHas(rules) {
  if (typeof window === "undefined" || !window.document) return;
  var w = window, doc = w.document;
  var missing = rules.filter(function (rule) {
    var test = rule[1] === "where" ? ":where(*)" :
      rule[1] === "nth" ? ":nth-child(1 of *)" : ":has(*)";
    return !w.CSS || !w.CSS.supports("selector(" + test + ")");
  });
  if (!missing.length) return;
  var state = w.__wake_css_has__;
  if (!state) {
    state = w.__wake_css_has__ = new Map();
    var update = function () { state.forEach(function (refresh) { refresh(); }); };
    var observer = new w.MutationObserver(function (records) {
      if (records.some(function (r) {
        return !r.attributeName || r.attributeName.indexOf("data-wake-") !== 0;
      })) update();
    });
    observer.observe(doc, { childList: true, subtree: true, attributes: true });
    state.listen = function (event) { doc.addEventListener(event, update, true); };
  }
  missing.forEach(function (rule) {
    var attribute = rule[0], mode = rule[1], args = rule[2];
    if (state.has(attribute)) return;
    var predicates = JSON.stringify(args);
    if (/:checked|:valid|:invalid|:placeholder-shown/.test(predicates)) {
      state.listen("input"); state.listen("change");
    }
    if (/:focus/.test(predicates)) {
      state.listen("focusin"); state.listen("focusout");
    }
    if (/:hover/.test(predicates)) {
      state.listen("mouseover"); state.listen("mouseout");
    }
    var previous = new Set();
    function refresh() {
      var current = new Set();
      try {
        if (mode === "where") {
          doc.querySelectorAll(args).forEach(function (el) { current.add(el); });
        } else if (mode === "nth") {
          var positions = new Map();
          var filtered = doc.querySelectorAll(args[2]);
          filtered.forEach(function (item,index) {
            var el = args[3] ? filtered[filtered.length - 1 - index] : item;
            var i = (positions.get(el.parentNode) || 0) + 1;
            positions.set(el.parentNode, i);
            var n = (i - args[1]) / args[0];
            if (args[0] ? n >= 0 && Number.isInteger(n) : i === args[1]) current.add(el);
          });
        } else {
          args.forEach(function (branch) {
            // Walk from the rightmost compound back to its actual anchor.
            var matches = doc.querySelectorAll(branch[branch.length - 1]);
            for (var i = branch.length - 2; i >= 0; i -= 2) {
              var relation = branch[i];
              var step = relation === "+" || relation === "~" ? "previousElementSibling" : "parentElement";
              var next = i ? new Set() : current;
              matches.forEach(function (el) {
                for (var p = el[step]; p; p = p[step]) {
                  if (!i || p.matches(branch[i-1])) next.add(p);
                  if (relation === ">" || relation === "+") break;
                }
              });
              matches = next;
            }
          });
          if (mode === "without") {
            var excluded = current;
            current = new Set();
            doc.querySelectorAll("*").forEach(function (el) {
              if (!excluded.has(el)) current.add(el);
            });
          }
        }
      } catch (_) { return; }
      current.forEach(function (el) {
        if (!previous.has(el)) el.setAttribute(attribute, "");
      });
      previous.forEach(function (el) {
        if (!current.has(el)) el.removeAttribute(attribute);
      });
      previous = current;
    }
    state.set(attribute, refresh);
    refresh();
  });
}
