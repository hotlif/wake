export default function installQueries(rules, watch) {
  if (typeof window === "undefined" || !window.document || window.CSS.supports("container-type", "inline-size")) return;
  var w = window;
  function verticalAxis(axis, vertical) {
    return axis === "height" || (axis === "inline-size" && vertical) ||
      (axis === "block-size" && !vertical);
  }
  function eligible(term, vertical) {
    if (term[0] === "not") return eligible(term[1], vertical);
    if (term[0] === "and" || term[0] === "or") {
      return term[1].every(function (part) { return eligible(part, vertical); });
    }
    return term[0] !== "ratio" && verticalAxis(term[0], vertical) === vertical;
  }
  watch(rules, function (el,rule,resize) {
    var q = rule[2], match = false;
    for (var p=el.parentElement; p; p=p.parentElement) {
      var ps = w.getComputedStyle(p);
      var kind = ps.getPropertyValue("--wake-container-type").trim();
      var vertical = ps.writingMode.indexOf("vertical") === 0;
      if (kind !== "size" && (kind !== "inline-size" || !eligible(q[1],vertical))) continue;
      if (q[0] && ps.getPropertyValue("--wake-container-name").trim().split(/\s+/).indexOf(q[0]) < 0) continue;
      if (resize) resize.observe(p);
      match = evaluate(q[1]);
      break;
    }
    if (match !== el.hasAttribute(rule[0])) el.toggleAttribute(rule[0],match);

    function content(height) {
      var size = parseFloat(height ? ps.height : ps.width);
      if (ps.boxSizing === "border-box") {
        size -= height ? parseFloat(ps.paddingTop)+parseFloat(ps.paddingBottom)+parseFloat(ps.borderTopWidth)+parseFloat(ps.borderBottomWidth) :
          parseFloat(ps.paddingLeft)+parseFloat(ps.paddingRight)+parseFloat(ps.borderLeftWidth)+parseFloat(ps.borderRightWidth);
      }
      return Math.max(0,size);
    }
    function evaluate(term) {
      if (term[0] === "and") return term[1].every(evaluate);
      if (term[0] === "or") return term[1].some(evaluate);
      if (term[0] === "not") return !evaluate(term[1]);
      var ratio = term[0] === "ratio";
      var size = ratio ? content(false) * term[3] : content(verticalAxis(term[0],vertical));
      var limit = ratio ? content(true) * term[2] : term[2];
      if (term[3] === "em") limit *= parseFloat(ps.fontSize);
      if (term[3] === "rem") limit *= parseFloat(w.getComputedStyle(w.document.documentElement).fontSize);
      if (term[3] === "vw") limit *= w.innerWidth / 100;
      if (term[3] === "vh") limit *= w.innerHeight / 100;
      return term[1] === ">" ? size > limit : term[1] === "<" ? size < limit :
        term[1] === ">=" ? size >= limit : term[1] === "<=" ? size <= limit : size === limit;
    }
  });
}
