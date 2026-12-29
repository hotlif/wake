
;(function () {
  if (typeof document === "undefined" || !document.currentScript) return;
  try {
    const sw = navigator.serviceWorker;
    if (!sw) return;
    const scope = new URL("../../", document.currentScript.src);
    if (!location.href.startsWith(scope.href)) return;
    const worker = new URL("wake-sw.js", scope);
    sw.getRegistration(scope).then(function (existing) {
      if (existing && [existing.active, existing.waiting, existing.installing]
          .some(current => current && current.scriptURL !== worker.href)) return;
      return sw.register(worker, {scope:scope.href, updateViaCache:"none"});
    }).catch(function () { /* Network delivery remains available. */ });
  } catch (_) { /* Storage access may be denied in a sandboxed page. */ }
})();
