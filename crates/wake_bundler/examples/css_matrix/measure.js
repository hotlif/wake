function measure(el, prop) {
  var a = el.firstChild, b = el.lastChild;
  switch (prop) {
    case "columnMeasure": return b.offsetTop - a.offsetTop - a.offsetHeight;
    case "gapMeasure": return b.offsetLeft - a.offsetLeft - a.offsetWidth;
    case "childSize": return getComputedStyle(a).width;
    case "childWidth": return a.offsetWidth;
    case "childOpacity": return getComputedStyle(a).opacity;
    case "syncClip":
      var start = a.getBoundingClientRect();
      el.scrollTop = 12;
      el.scrollLeft = 16;
      if (el.scrollTop || el.scrollLeft) return false;
      el.scrollTo(16,12);
      el.scrollBy({left:20,top:24});
      el.scroll(10,10);
      var end = a.getBoundingClientRect();
      var pinned = el.querySelector("b");
      return !el.scrollTop && !el.scrollLeft && start.left === end.left && start.top === end.top &&
        (!pinned || pinned.getBoundingClientRect().left === 520);
    case "richBreak":
      var tail = el.childNodes[2], wordRange = document.createRange();
      var firstTop;
      for (var word of tail.data.trim().split(" ")) {
        var from = tail.data.indexOf(word);
        wordRange.setStart(tail, from);
        wordRange.setEnd(tail, from + word.length);
        var top = wordRange.getBoundingClientRect().top;
        if (firstTop === undefined) firstTop = top;
        if (top > firstTop + 5) return word;
      }
      return "";
    case "noScroll":
      el.scrollTop = 12;
      return el.scrollHeight > el.clientHeight && el.scrollTop === 0;
    case "customBar":
      var width = el.clientWidth;
      a.style.height = "200px";
      var stable = el.clientWidth === width;
      a.style.height = "20px";
      return stable && el.clientWidth === width;
    case "clipBehavior":
      el.scrollTop = 10;
      return el.scrollTop === 0 && el.contains(document.elementFromPoint(10, 10)) &&
        !el.contains(document.elementFromPoint(120, 25));
    case "fixedChild":
      var fixed = el.querySelector("b") || a;
      var rect = fixed.getBoundingClientRect();
      return rect.left === 520 && rect.top === 10;
    case "echoOnSecondLine":
      // Compare the actual wrap point with Chromium, independent of padding.
      var word = document.createRange();
      function wordTop(name) {
        var index = b.data.indexOf(name);
        word.setStart(b, index);
        word.setEnd(b, index + name.length);
        return word.getBoundingClientRect().top;
      }
      return wordTop("Delta") === wordTop("Charlie") &&
        wordTop("Echo") > wordTop("Delta") && wordTop("Hotel") === wordTop("Echo");
    case "inlineLines":
      // Nested spans add overlapping rectangles. Compare each line's right edge.
      var heading = document.createRange(), rights = new Map();
      heading.selectNodeContents(el);
      Array.from(heading.getClientRects()).forEach(function (part) {
        rights.set(part.top, Math.max(rights.get(part.top) || 0, part.right));
      });
      var edges = Array.from(rights.values());
      return edges.length === 2 && Math.abs(edges[0] - edges[1]) < 25;
    case "stableWidth":
      var before = el.clientWidth;
      a.style.height = "200px";
      return el.scrollHeight > el.clientHeight && before === el.clientWidth;
    case "balancedLines":
      var range = document.createRange();
      range.selectNodeContents(el);
      var lines = range.getClientRects();
      return el.offsetWidth === 330 && lines.length === 2 && Math.abs(lines[0].width - lines[1].width) < 25;
    case "hiddenButton":
      return el.offsetHeight === 25 && document.elementFromPoint(310, 10) !== a;
    case "geometry":
      var r = el.getBoundingClientRect();
      return [r.left - el.offsetLeft, r.top - el.offsetTop, r.width, r.height]
        .map(function (x) { return Math.round(x * 100) / 100; }).join(",");
    case "rgba":
      var ctx = document.createElement("canvas").getContext("2d");
      ctx.fillStyle = getComputedStyle(el).color;
      ctx.fillRect(0, 0, 1, 1);
      return Array.from(ctx.getImageData(0, 0, 1, 1).data).join(",");
    default: return getComputedStyle(el).getPropertyValue(prop);
  }
}

Promise.resolve().then(function () {
  var failures = [], partial = [], values = [];
  cases.forEach(function (test, index) {
    var actual = String(measure(document.getElementById("case" + index), test.measure));
    values.push(actual);
    if (actual === test.expected) return;
    // Gecko rounds the left edge of the rotated 80px box to 5.37px,
    // Blink to 5.36px. Require an exact match with the engine's equivalent
    // legacy transform instead of relaxing the tolerance of all geometry tests.
    if (test.referenceTransform) {
      var control = document.createElement("div");
      control.style.cssText = "position:absolute;left:0;top:0;width:80px;height:0;visibility:hidden;transform:" + test.referenceTransform;
      document.body.appendChild(control);
      var reference = measure(control, test.measure);
      control.remove();
      if (actual === reference) return;
    }
    if (actual === test.legacy) partial.push(test.name);
    else failures.push([test.name, test.expected, actual]);
  });
  document.body.dataset.values = JSON.stringify(values);
  document.body.dataset.failures = JSON.stringify(failures);
  document.body.dataset.partial = JSON.stringify(partial);
  document.body.dataset.status = failures.length ? "failed" : partial.length ? "partial" : "passed";
});
