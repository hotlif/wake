function loadResource(first, label, eager) {
  var css = first.rel === "stylesheet", url = css ? first.href : first.src;
  var done, fail, ready = new Promise(function (ok, bad) { done = ok; fail = bad; });
  function send(node, old, attempt) {
    var perf = typeof performance !== "undefined" && performance;
    var since = eager && !old ? 0 : perf && perf.now && perf.now();
    var active = true, timer, parent = old && old.parentNode;
    function close() {
      active = false;
      if (timer != null) clearTimeout(timer);
      node.onload = node.onerror = null;
    }
    function replace() {
      if (node.isConnected === false) return fail(new Error("wake: removed " + label));
      if (eager && !css && document.readyState === "loading") {
        document.addEventListener("DOMContentLoaded", replace, {once:true});
        return;
      }
      try {
        var next = document.createElement(css ? "link" : "script");
        if (node.nonce) next.nonce = node.nonce;
        if (node.integrity) next.integrity = node.integrity;
        if (node.crossOrigin != null) next.crossOrigin = node.crossOrigin;
        if (node.referrerPolicy) next.referrerPolicy = node.referrerPolicy;
        if (css) {
          next.rel = "stylesheet";
          next.href = url;
        } else {
          if (node.type) next.type = node.type;
          next.async = !eager;
          next.src = url;
        }
        send(next, node, attempt + 1);
      } catch (e) { fail(e); }
    }
    function error(timeout) {
      if (!active) return;
      close();
      var list = !timeout && perf && perf.getEntriesByName && perf.getEntriesByName(url, "resource");
      var last = list && list[list.length - 1];
      var status = last && last.startTime >= since && last.responseStatus || 0;
      var retry = status ? status === 408 || status === 429 || status >= 500 : timeout || !node.integrity;
      var liveEntry = timeout && eager && !css;
      if (timeout && css) node.disabled = true;
      if (attempt < 3 && retry && !liveEntry && typeof setTimeout === "function") {
        setTimeout(replace, (attempt === 1 ? 300 : 1000) + Math.floor(Math.random() * 100));
        return;
      }
      if (!liveEntry && node.remove) node.remove();
      var e = new Error("wake: failed to load " + label);
      e.resource = url; e.attempts = attempt; e.status = status || null;
      e.stage = timeout ? "timeout" : "load";
      fail(e);
    }
    if (css) node.__wakeStyleReady = ready;
    node.onload = function () { if (active) { close(); done(); } };
    node.onerror = function () { error(false); };
    if (typeof setTimeout === "function") timer = setTimeout(function () { error(true); }, 30000);
    try {
      if (parent) parent.replaceChild(node, old);
      else if (!eager || old) (document.head || document.documentElement).appendChild(node);
    } catch (e) { close(); fail(e); }
  }
  send(first, null, 1);
  return ready;
}
