export default function installColors(rules, watch) {
  if (typeof window === "undefined" || !window.document) return;
  var w = window;
  var missing = rules.filter(function (rule) {
    return !w.CSS || !w.CSS.supports("color", rule[3][0] === "oklch" ?
      "oklch(50% 0 0)" : "color-mix(in srgb,red,blue)");
  });
  if (!missing.length) return;
  var ctx;
  watch(missing, function (el, rule) {
    var style = w.getComputedStyle(el), expr = rule[3];
    function value(part) {
      return part[0] === "var" ? style.getPropertyValue(part[1]).trim() : part[1] + (part[2] || "");
    }
    if (expr[0] === "color-mix") {
      if (!ctx) ctx = w.document.createElement("canvas").getContext("2d");
      if (!ctx) return "";
      function color(part) {
        var text = value(part);
        if (!w.CSS.supports("color", text)) return null;
        ctx.clearRect(0,0,1,1);
        ctx.fillStyle = text.toLowerCase() === "currentcolor" ? style.color : text;
        ctx.fillRect(0,0,1,1);
        return ctx.getImageData(0,0,1,1).data;
      }
      var a = color(expr[1]), b = color(expr[2]);
      if (!a || !b) return "";
      var alpha = a[3]+b[3];
      if (!alpha) return "transparent";
      var rgb = [0,1,2].map(function (i) { return Math.round((a[i]*a[3]+b[i]*b[3])/alpha); });
      return "rgba(" + rgb.join(",") + "," + alpha/510 + ")";
    }
    // CSS Color 4, OKLCH -> OKLab -> linear sRGB -> gamma encoded sRGB.
    var light = value(expr[1]), chroma = value(expr[2]);
    var L = parseFloat(light) / (light.endsWith("%") ? 100 : 1);
    var C = parseFloat(chroma) * (chroma.endsWith("%") ? 0.004 : 1);
    var h = parseFloat(value(expr[3])) * Math.PI / 180;
    var x = C * Math.cos(h), y = C * Math.sin(h);
    var l = Math.pow(L + 0.3963377774*x + 0.2158037573*y,3);
    var m = Math.pow(L - 0.1055613458*x - 0.0638541728*y,3);
    var s = Math.pow(L - 0.0894841775*x - 1.291485548*y,3);
    var channels = [4.0767416621*l - 3.3077115913*m + 0.2309699292*s,
      -1.2684380046*l + 2.6097574011*m - 0.3413193965*s,
      -0.0041960863*l - 0.7034186147*m + 1.707614701*s];
    if (!channels.every(isFinite)) return "";
    return "rgb(" + channels.map(function (v) {
      v = Math.max(0,Math.min(1,v));
      return Math.round(255 * (v <= 0.0031308 ? 12.92*v : 1.055*Math.pow(v,1/2.4)-0.055));
    }).join(",") + ")";
  });
}
