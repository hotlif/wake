// One set of listeners per window, including when several lazy chunks register units.
export default function installViewport(units) {
  if (typeof window === "undefined" || !window.document) return;
  var w = window;
  var missing = units.filter(function (unit) {
    return !w.CSS || !w.CSS.supports("height", "1" + unit);
  });
  if (!missing.length) return;
  var state = w.__wake_css_viewport__;
  if (!state) {
    var root = w.document.documentElement;
    var viewport = w.visualViewport;
    var frame = 0;
    var bounds = {};
    function update() {
      frame = 0;
      // Automatic scrollbars reduce visualViewport but CSS viewport units
      // still include their width. Pinch zoom must not resize layout units.
      var sizes = {h: w.innerHeight, w: w.innerWidth};
      state.units.forEach(function (unit) {
        var axis = unit.substring(2);
        var vertical = (axis === "i" || axis === "b") && w.getComputedStyle(root).writingMode.indexOf("vertical") === 0;
        var size = axis === "min" ? Math.min(sizes.w, sizes.h) :
          axis === "max" ? Math.max(sizes.w, sizes.h) :
          axis === "i" ? (vertical ? sizes.h : sizes.w) :
          axis === "b" ? (vertical ? sizes.w : sizes.h) : sizes[axis];
        if (!size) return;
        if (unit[0] === "s") size = Math.min(bounds[unit] || size, size);
        if (unit[0] === "l") size = Math.max(bounds[unit] || size, size);
        if (bounds[unit] !== size) {
          bounds[unit] = size;
          root.style.setProperty("--wake-" + unit, size / 100 + "px");
        }
      });
    }
    function schedule() {
      if (!frame) frame = w.requestAnimationFrame(update);
    }
    state = w.__wake_css_viewport__ = { units: new Set(), update: update };
    w.addEventListener("resize", schedule);
    w.addEventListener("orientationchange", function () {
      bounds = {};
      schedule();
    });
    if (viewport) viewport.addEventListener("resize", schedule);
  }
  missing.forEach(function (unit) { state.units.add(unit); });
  state.update();
}
