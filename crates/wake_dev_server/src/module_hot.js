// The update is a same-origin external script. No eval or inline script permission.
(function () {
  "use strict";
  var componentKey = Symbol.for("wake.aot.hot");
  var pending = null;
  var reloading = false;
  var states = new WeakMap();
  window.__wakeCreateHot = function (runtime, id) {
    var records = states.get(runtime);
    if (!records) {
      records = Object.create(null);
      states.set(runtime, records);
    }
    // The new hot API must not retain a chain of disposed module records.
    var prior = records[id];
    var previousBoundary = prior && prior.component;
    var record = records[id] = { accepted: false, handlers: [] };
    return {
      data: prior && prior.next || {},
      // Called only after a JSX/TSX factory finishes, including awaited imports.
      discover: function (exports) {
        if (record.accepted || !exports || typeof exports !== "object") return;
        try {
          var names = exportNames(exports);
          if (names.length !== 1) return;
          var type = exports[names[0]];
          if (typeof type !== "function" || !/^[A-Z]/.test(type.name) ||
              type[componentKey] || !Object.isExtensible(type)) return;
          this.acceptComponent(type);
        } catch (_) {
          // Discovery must not make an uninitialized cyclic export fail on load.
        }
      },
      acceptComponent: function (type) {
        if (typeof type !== "function" || record.component) throw Error("Expected one function component");
        var boundary = previousBoundary || { current: type, mounts: new Set() };
        Object.defineProperty(type, componentKey, { value: boundary });
        record.component = boundary;
        record.type = type;
        record.accepted = true;
      },
      accept: function () {
        if (arguments.length) throw Error("Wake only supports self-acceptance");
        record.accepted = true;
      },
      dispose: function (handler) {
        if (typeof handler !== "function") throw TypeError("dispose requires a function");
        record.handlers.push(handler);
      }
    };
  };
  function reload() {
    if (reloading) return;
    reloading = true;
    pending = null;
    location.reload();
  }
  function exportNames(exports) {
    return Reflect.ownKeys(exports).filter(function (key) { return key !== "__esModule"; });
  }
  function accepts(record, mod) {
    if (!record || !record.accepted || !mod || !mod.exports || typeof mod.exports !== "object") return false;
    var names = exportNames(mod.exports);
    if (!record.component) return names.length === 0;
    if (names.length !== 1 || mod.exports[names[0]] !== record.type) return false;
    record.exportName = names[0];
    return record.component.mounts.size > 0;
  }
  window.__wakeApply = function (from, to, id, files, factory) {
    if (!pending || pending.from !== from || pending.to !== to || pending.id !== id) return reload();
    var W = window[from];
    var records = states.get(W);
    var old = records && records[id];
    if (!W || !accepts(old, W.c[id]) || window[to]) return reload();
    try {
      old.next = {};
      old.handlers.forEach(function (fn) { fn(old.next); });
      W.m[id] = factory;
      delete W.c[id];
      W.f = files;
      window[to] = W;
      delete window[from];
      var message = pending;
      W.require(id);
      // A factory can depend on a guarded dynamic polyfill import. Script
      // load alone says nothing about completion of that factory.
      message.completion = Promise.resolve(W.c[id].p).then(function () {
        if (pending !== message) return;
        var next = records[id];
        if (!accepts(next, W.c[id]) || old.component !== next.component ||
            old.exportName !== next.exportName) return reload();
        if (next.component) {
          var boundary = next.component;
          boundary.current = next.type;
          Array.from(boundary.mounts).forEach(function (refresh) {
            if (boundary.mounts.has(refresh)) refresh();
          });
        }
        pending = null;
      }).catch(function (error) {
        console.error(error);
        reload();
      });
    } catch (error) {
      console.error(error);
      reload();
    }
  };
  window.__wakeUpdate = function (message) {
    if (reloading) return;
    var W = window[message.from];
    var records = states.get(W);
    var old = records && records[message.id];
    if (pending || !W || !accepts(old, W.c[message.id])) return reload();
    var url = new URL(message.url, location.href);
    if (url.origin !== location.origin) return reload();
    pending = message;
    // A previously requested chunk still needs its original namespace.
    var ready = Object.keys(W.p).map(function (id) { return W.p[id]; });
    if (W.c[message.id].p) ready.push(W.c[message.id].p);
    Promise.all(ready).then(function () {
      if (pending !== message) return;
      var script = document.createElement("script");
      script.src = url.href;
      script.onerror = reload;
      script.onload = function () {
        script.remove();
        if (!message.completion) reload();
      };
      document.head.appendChild(script);
    }).catch(reload);
  };
})();
