export default function installGap(selectors) {
  if (typeof window === "undefined" || !window.document) return;
  var w = window, doc = w.document, state = w.__wake_css_gap__;
  if (!state) {
    var test = doc.createElement("div");
    test.style.cssText = "position:absolute;visibility:hidden;display:flex;flex-direction:column;row-gap:1px;padding:0;border:0;";
    test.appendChild(doc.createElement("div"));
    test.appendChild(doc.createElement("div"));
    doc.documentElement.appendChild(test);
    var supported = test.scrollHeight === 1;
    test.remove();
    if (supported) { w.__wake_css_gap__ = {native:true}; return; }
    var previous = new Map();
    var refresh = function () {
      var next = new Map();
      state.selectors.forEach(function (selector) {
        var matches;
        try { matches = doc.querySelectorAll(selector); } catch (_) { return; }
        matches.forEach(function (el) {
          var style = w.getComputedStyle(el);
          if (style.display.indexOf("flex") < 0 || style.flexWrap !== "nowrap") return;
          var row = style.flexDirection.indexOf("row") === 0;
          var reverse = style.flexDirection.indexOf("reverse") >= 0;
          var side = row ? ((style.direction === "rtl") !== reverse ? "Right" : "Left") : (reverse ? "Bottom" : "Top");
          var gap = parseFloat(row ? style.columnGap : style.rowGap);
          if (!gap) return;
          var seen = false;
          for (var child=el.firstElementChild;child;child=child.nextElementSibling) {
            var cs = w.getComputedStyle(child);
            if (cs.display === "none" || cs.position === "absolute" || cs.position === "fixed") continue;
            if (seen) next.set(child, ["margin"+side,gap]);
            seen = true;
          }
        });
      });
      previous.forEach(function (old,child) {
        var entry = next.get(child);
        if (!entry || entry[0] !== old[0] || entry[1] !== old[1]) child.style[old[0]] = old[2];
      });
      next.forEach(function (entry,child) {
        var old = previous.get(child);
        if (old && entry[0] === old[0] && entry[1] === old[1]) { entry[2] = old[2]; return; }
        entry[2] = child.style[entry[0]];
        var base = parseFloat(w.getComputedStyle(child)[entry[0]]) || 0;
        child.style[entry[0]] = base + entry[1] + "px";
      });
      previous = next;
    };
    state = w.__wake_css_gap__ = {selectors:new Set(),refresh:refresh};
    var observer = new w.MutationObserver(refresh);
    observer.observe(doc,{childList:true,subtree:true,attributes:true,attributeFilter:["class","hidden"]});
    w.addEventListener("resize",refresh);
  }
  if (state.native) return;
  selectors.forEach(function (s) { state.selectors.add(s); });
  Promise.resolve().then(state.refresh);
}
