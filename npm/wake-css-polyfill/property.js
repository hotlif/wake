export default function installProperties(rules) {
  if (typeof window === "undefined" || !window.document || window.CSSPropertyRule) return;
  var w = window;
  var registered = w.__wake_css_properties__ || (w.__wake_css_properties__ = new Set());
  rules.forEach(function (rule) {
    if (registered.has(rule[0])) return;
    registered.add(rule[0]);
    if (w.CSS.registerProperty) {
      try {
        w.CSS.registerProperty({name:rule[0],syntax:rule[1],inherits:rule[2],initialValue:rule[3]});
        return;
      } catch (_) { return; }
    }
    var doc = w.document;
    var style = doc.createElement("style");
    style.textContent = (rule[2] ? ":root" : "*") + "{" + rule[0] + ":" + rule[3] + "}";
    doc.head.insertBefore(style,doc.head.firstChild);
  });
}
