export default function installRatio(rules, watch) {
  if (typeof window === "undefined" || !window.document || window.CSS.supports("aspect-ratio","1 / 1")) return;
  watch(rules, function (el,rule,resize) {
    if (resize) resize.observe(el);
    var width = parseFloat(window.getComputedStyle(el).width);
    return isFinite(width) ? width / rule[2] + "px" : "";
  });
}
