export default function installMath(rules, watch) {
  if (typeof window === "undefined" || !window.document) return;
  var w = window;
  var missing = rules.filter(function (rule) {
    var expr = rule[3];
    var probe = expr[0] === "length" ? "1" + expr[2] :
      expr[0] === "clamp" ? "clamp(1px,2px,3px)" : "min(1px,2px)";
    return !w.CSS || !w.CSS.supports("width",probe);
  });
  if (!missing.length) return;
  watch(missing, function (el, rule, resize) {
    var style = w.getComputedStyle(el);
    var vertical = /height|^top$|^bottom$|block-size/.test(rule[2]);
    function length(n, unit) {
      var root = w.document.documentElement;
      var vw = w.innerWidth, vh = w.innerHeight;
      if (unit === "px" || unit === "") return n;
      if (unit === "em") return n * parseFloat(style.fontSize);
      if (unit === "rem") return n * parseFloat(w.getComputedStyle(root).fontSize);
      if (unit === "lh" || unit === "rlh") {
        var font = unit === "lh" ? style : w.getComputedStyle(root);
        return n * (parseFloat(font.lineHeight) || 1.2 * parseFloat(font.fontSize));
      }
      if (unit === "%") {
        var parent = el.parentElement || root;
        var ps = w.getComputedStyle(parent);
        return n * (vertical ? parent.clientHeight - parseFloat(ps.paddingTop) - parseFloat(ps.paddingBottom) :
          parent.clientWidth - parseFloat(ps.paddingLeft) - parseFloat(ps.paddingRight)) / 100;
      }
      if (unit.substring(0,2) === "cq") {
        // Each axis can resolve against a different ancestor. An inline-size
        // container is never a block-size source, even for cqmin/cqmax.
        function axis(which) {
          for (var p = el.parentElement; p; p = p.parentElement) {
            var cs = w.getComputedStyle(p);
            var type = cs.getPropertyValue("--wake-container-type").trim();
            if (type !== "inline-size" && type !== "size") continue;
            var upright = cs.writingMode.indexOf("vertical") === 0;
            var height = which === "h" || (which === "i" && upright) || (which === "b" && !upright);
            if (type === "inline-size" && height !== upright) continue;
            if (resize) resize.observe(p);
            var size = parseFloat(height ? cs.height : cs.width);
            if (cs.boxSizing === "border-box") {
              size -= height ? parseFloat(cs.paddingTop)+parseFloat(cs.paddingBottom)+parseFloat(cs.borderTopWidth)+parseFloat(cs.borderBottomWidth) :
                parseFloat(cs.paddingLeft)+parseFloat(cs.paddingRight)+parseFloat(cs.borderLeftWidth)+parseFloat(cs.borderRightWidth);
            }
            return Math.max(0,size);
          }
          var verticalRoot = w.getComputedStyle(root).writingMode.indexOf("vertical") === 0;
          return which === "h" || (which === "i" && verticalRoot) || (which === "b" && !verticalRoot) ? vh : vw;
        }
        if (unit === "cqmin") return n * Math.min(axis("i"),axis("b")) / 100;
        if (unit === "cqmax") return n * Math.max(axis("i"),axis("b")) / 100;
        return n * axis(unit.slice(2)) / 100;
      }
      if (/^[dsl]?v(?:w|h|i|b|min|max)$/.test(unit)) {
        if (unit.endsWith("min")) return n * Math.min(vw,vh) / 100;
        if (unit.endsWith("max")) return n * Math.max(vw,vh) / 100;
        return n * (/[wi]$/.test(unit) ? vw : vh) / 100;
      }
      return NaN;
    }
    function read(expr) {
      if (expr[0] === "length") return length(expr[1],expr[2]);
      if (expr[0] === "var") {
        var value = style.getPropertyValue(expr[1]).trim();
        if (!value && expr[2]) return read(expr[2]);
        var match = /^([+-]?(?:\d+\.?\d*|\.\d+))([a-z%]*)$/i.exec(value);
        return match ? length(+match[1],match[2].toLowerCase()) : NaN;
      }
      if (expr[0] === "sum" || expr[0] === "product") {
        var acc = read(expr[1]);
        for (var j = 2; j < expr.length; j += 2) {
          var n = read(expr[j+1]);
          switch (expr[j]) {
            case "+": acc += n; break;
            case "-": acc -= n; break;
            case "*": acc *= n; break;
            case "/": acc /= n; break;
          }
        }
        return acc;
      }
      var values = [];
      for (var i = 1; i < expr.length; i++) values.push(read(expr[i]));
      if (expr[0] === "min") return Math.min.apply(null,values);
      if (expr[0] === "max") return Math.max.apply(null,values);
      return Math.max(values[0],Math.min(values[1],values[2]));
    }
    var result = read(rule[3]);
    if (!isFinite(result)) return "";
    return result + (/^(opacity|z-index|order|flex-grow|flex-shrink|scale)$/.test(rule[2]) ? "" : "px");
  });
}
