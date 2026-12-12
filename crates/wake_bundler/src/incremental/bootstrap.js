function boot(p, start) {
  "use strict";
  var entry = document.currentScript, n = document.createElement("script"), load, problem;
  var nonce = entry && entry.nonce, url = entry && entry.src;
  if (url) p.path = new URL(".", url).href;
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
    stage = stage || "protocol";
    var e = Object.assign(new Error("wake: " + n.src + ": " + stage), {
      stage: stage, resource: n.src, status: null, retryable: false
    }, problem);
    dispatchEvent(new CustomEvent("wakeerror", { detail: e }));
  }
  n.onerror = function () { finish("unknown"); };
  n.onload = function () { finish(); };
  (document.head || document.documentElement).appendChild(n);
}
