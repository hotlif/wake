export default function installScope(rules, watch) {
  if (typeof window === "undefined" || !window.document || window.CSSScopeRule) return;
  watch(rules, function (el,rule) {
    try {
      var root = el.closest(rule[2][0]);
      var limit = rule[2][1] && el.closest(rule[2][1]);
      var applies = !!root && !(limit && root.contains(limit) && root !== limit);
      if (applies !== el.hasAttribute(rule[0])) el.toggleAttribute(rule[0], applies);
    } catch (_) {}
  });
}
