function boot(p, start) {
  "use strict";
  var entry = document.currentScript;
  var nonce = entry && entry.nonce, url = entry && entry.src;
  if (url) p.path = new URL(".", url).href;
  function request(attempt) {
    var n = document.createElement("script"), load, problem;
    var since = attempt === 1 ? 0 : performance.now();
    if (nonce) n.nonce = nonce;
    if (p.hash) n.integrity = p.hash;
    if (p.cors) n.crossOrigin = p.cors;
    n.src = p.path + p.runtime;
    var timer = setTimeout(function () { finish("timeout"); }, 30000);
    n.__wake_start__ = function (revision, protocol, supports, create) {
      if (problem) return;
      if (document.currentScript !== n || load || !Number.isInteger(revision) || revision < 1 || protocol !== p.protocol ||
          !Array.isArray(supports) || p.needs.some(function (x) { return !supports.includes(x); }) ||
          typeof create !== "function") problem = { expectedProtocol: p.protocol, actualProtocol: protocol };
      else load = create;
    };
    function finish(stage) {
      if (!n.__wake_start__) return;
      clearTimeout(timer);
      delete n.__wake_start__;
      n.onerror = n.onload = null;
      if (n.parentNode) n.parentNode.removeChild(n);
      if (!stage && load && !problem) return start(load(p, nonce, url));
      var timings = performance.getEntriesByName(n.src, "resource");
      var last = timings[timings.length - 1];
      var status = last && last.startTime >= since && last.responseStatus || null;
      if (stage && !problem && !load && attempt < 3 &&
          (stage === "timeout" || (status ? status === 408 || status === 429 || status >= 500 : !p.hash))) {
        return setTimeout(function () { request(attempt + 1); },
          (attempt === 1 ? 300 : 1000) + Math.floor(Math.random() * 100));
      }
      stage = stage || "protocol";
      var e = Object.assign(new Error("wake: " + n.src + ": " + stage), {
        stage: stage, resource: n.src, status: status, attempts: attempt, retryable: false
      }, problem);
      dispatchEvent(new CustomEvent("wakeerror", { detail: e }));
    }
    n.onerror = function () { finish("unknown"); };
    n.onload = function () { finish(); };
    (document.head || document.documentElement).appendChild(n);
  }
  request(1);
}
