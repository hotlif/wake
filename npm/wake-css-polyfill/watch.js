// One update queue per document. Jobs are registered only by a missing feature.
export default function watch(rules, evaluate, trackText, local) {
  if (typeof window === "undefined" || !window.document) return;
  var w = window, doc = w.document;
  var state = w.__wake_css_values__;
  if (!state) {
    var pending = false;
    var jobs = new Map();
    var dirty = null;
    function update() {
      var changed = dirty;
      dirty = null;
      pending = false;
      jobs.forEach(function (job) { job(changed); });
    }
    function schedule(records) {
      // Only local jobs can skip a previously seen, unrelated subtree. Resize,
      // font, stylesheet and large batches still trigger a full refresh.
      if (state.local && records && records.length && records[0].type && (!pending || dirty)) {
        if (!dirty) dirty = new Set();
        for (var i = 0; i < records.length; i++) {
          var target = records[i].target;
          if (i >= 32 || target === doc.head || target.nodeName === "STYLE" ||
              target.nodeName === "LINK" || records[i].type === "childList") {
            dirty = null;
            break;
          }
          dirty.add(target);
        }
      } else dirty = null;
      if (!pending) {
        pending = true;
        w.requestAnimationFrame(update);
      }
    }
    var observer = new w.MutationObserver(schedule);
    observer.observe(doc, {childList:true, subtree:true, attributes:true});
    var resize = w.ResizeObserver && new w.ResizeObserver(schedule);
    w.addEventListener("resize", schedule);
    if (w.visualViewport) w.visualViewport.addEventListener("resize", schedule);
    if (doc.readyState === "loading") doc.addEventListener("DOMContentLoaded", update);
    state = w.__wake_css_values__ = {jobs: jobs, resize: resize, observer: observer, schedule: schedule};
  }
  if (trackText && !state.trackText) {
    state.trackText = true;
    state.observer.observe(doc, {childList:true, subtree:true, attributes:true, characterData:true});
    if (doc.fonts) doc.fonts.addEventListener("loadingdone", state.schedule);
  }
  rules.forEach(function (rule) {
    var key = rule[0];
    if (state.jobs.has(key)) return;
    if (local) state.local = true;
    var seen = local && new WeakSet();
    // Only installers that return a disposer need to track unmatched nodes.
    var disposers;
    function run(changed) {
      var elements;
      try { elements = doc.querySelectorAll(rule[1]); } catch (_) { return; }
      if (disposers) disposers.forEach(function (dispose, el) {
        if (!el.isConnected || !el.matches(rule[1])) {
          dispose();
          disposers.delete(el);
          if (seen) seen.delete(el);
        }
      });
      elements.forEach(function (el) {
        if (seen) {
          if (changed && seen.has(el)) {
            var affected = false;
            for (var target of changed) {
              if (target.contains(el) || el.contains(target)) { affected = true; break; }
            }
            if (!affected) return;
          }
          seen.add(el);
        }
        if (state.resize && el.parentElement) state.resize.observe(el.parentElement);
        var value = evaluate(el, rule, state.resize);
        if (typeof value === "function") {
          if (!disposers) disposers = new Map();
          disposers.set(el, value);
          return;
        }
        if (disposers && disposers.has(el)) {
          disposers.get(el)();
          disposers.delete(el);
        }
        if (value == null) return;
        if (el.style.getPropertyValue(key) !== value) el.style.setProperty(key, value);
      });
    }
    state.jobs.set(key, run);
    // Local jobs read their own subtree immediately. Later DOM changes and
    // size changes already have observers, so avoid scanning it twice.
    if (!local) Promise.resolve().then(run);
    run();
  });
}
