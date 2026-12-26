export default function installSubgrid(rules, watch) {
  if (typeof window === "undefined" || !window.document ||
      window.CSS.supports("grid-template-columns", "subgrid")) return;
  watch(rules, function (el, rule) {
    if (!el.parentElement) return "";
    var parent = window.getComputedStyle(el.parentElement);
    var style = window.getComputedStyle(el);
    var col = rule[2] === "grid-template-columns";
    var start = col ? style.gridColumnStart : style.gridRowStart;
    var end = col ? style.gridColumnEnd : style.gridRowEnd;
    var tracks = parent.getPropertyValue(rule[2]).split(/\s+/);
    if (!tracks.every(function (t) { return /^\d+(\.\d+)?px$/.test(t); })) return "";
    var first = Number(start) || 1;
    var span = /^span \d+$/.exec(start) || /^span \d+$/.exec(end);
    var count = span ? Number(span[0].slice(5)) : Number(end) - first;
    if (count < 1 || first < 1 || first + count > tracks.length + 1 || !isFinite(count)) return "";
    return tracks.slice(first - 1, first - 1 + count).join(" ");
  });
}
