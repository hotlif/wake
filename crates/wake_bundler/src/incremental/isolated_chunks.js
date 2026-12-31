function createChunkRuntime(interopStar, plan, nonce, entryURL) {
  var factories = Object.create(null), instances = Object.create(null);
  var resources = Object.create(null), sheets = new Map(), positions = new Map();
  var rels = document.createElement("link").relList;
  var canPreload = rels && rels.supports && rels.supports("preload");
  var bindings = plan.slots, retryableCjs = new Set(plan.cjs);
  var records = plan.records, layers = plan.index.layers, deps = plan.index.deps;
  var W = { publicPath: plan.path, require: require, register: register };

  W.lookup = function (id) { return instances[id] && instances[id].module; };
  function register(batch) {
    Object.assign(factories, batch);
  }

  function localRequire(id) {
    var slots = bindings[id];
    if (!slots) return require;
    function target(slot) {
      if (!slots[slot]) throw new Error("wake: unbound request " + id + "/" + slot);
      return slots[slot];
    }
    function local(slot) { return require(target(slot)[0]); }
    Object.assign(local, require);
    if (require.enter) {
      local.enter = function (module, ids, tla) {
        return require.enter(module, ids.map(function (slot) { return target(slot)[0]; }), tla);
      };
      local.namespace = function (slot) { return require.namespace(target(slot)[0]); };
    }
    local.import = function (_, slot, esm) {
      var pair = target(slot);
      return require.import(pair[1], pair[0], esm);
    };
    return local;
  }

  function require(id, internal) {
    var hit = instances[id];
    if (hit) {
      if (hit.failed) throw hit.error;
      if (require.evaluate) return require.value(hit.module, internal);
      return hit.pending || hit.module.exports;
    }
    var factory = factories[id];
    if (!factory) throw new Error("wake: module " + id + " not registered");
    var module = { exports: {} };
    // Only synchronous recursive require can observe this placeholder. Dynamic
    // imports run in a later turn and join the same async evaluation, if any.
    var instance = instances[id] = { module: module };
    try {
      if (require.evaluate) return require.evaluate(id, module, factory, localRequire(id), internal);
      var result = factory.call(module.exports, module, module.exports, localRequire(id));
      if (result && typeof result.then === "function") {
        module.evaluation = result;
        instance.pending = module.p = result.then(function () { return module.exports; });
        return instance.pending;
      }
      return module.exports;
    } catch (error) {
      if (retryableCjs.has(id)) {
        delete instances[id];
      } else {
        instance.failed = true;
        instance.error = error;
      }
      throw error;
    }
  }

  function failure(file, stage, reason, retryable, status) {
    var resource = plan.path + file;
    var e = Object.assign(new Error("wake: " + resource + ": " + reason), {
      stage: stage, resource: resource, status: status || null, retryable: retryable
    });
    // Only the owner may elect to check for an update. A failed check is not
    // evidence of expiry. No returned address ever replaces an instance binding.
    if (stage === "missing" && entryURL) e.checkRelease = function () {
      return fetch(plan.path + "manifest.json", {
        cache: "no-cache", credentials: plan.cors === "use-credentials" ? "include" : "same-origin"
      }).then(function (r) {
        if (!r.ok) throw e;
        return r.json();
      }).then(function (m) {
        if (typeof m.entry !== "string" || !m.entry) throw e;
        return new URL(m.entry, plan.path).href === entryURL ? "missing" : "expired";
      }).catch(function () { return "unknown"; });
    };
    return e;
  }

  function protocolError(file, actual, why) {
    return Object.assign(failure(file, "protocol", why, false), {
      expectedProtocol: 2, actualProtocol: actual
    });
  }

  // Join in-flight attempts. A failed attempt only releases its own resource.
  function acquire(file, cid, kind, hash) {
    var key = kind + ":" + file;
    var state = resources[key] || (resources[key] = { attempts: 0 });
    if (state.promise) return state.promise;
    // A link and its consuming script represent one retrieval. Only the
    // first element of each attempt may schedule a retry delay.
    var preload = kind === "script" && resources["hint:" + file];
    var joining = preload && preload.since != null;
    var attempt = state.attempts = joining ? preload.attempts : state.attempts + 1;
    function run() {
      var delay = attempt === 1 || joining ? 0 : (attempt === 2 ? 300 : 1000) + Math.floor(Math.random() * 100);
      joining = false;
      var start = delay ? new Promise(function (resolve) { setTimeout(resolve, delay); }) : Promise.resolve();
      return start.then(function () {
        return transfer(file, cid, kind, hash);
      }).catch(function (error) {
        // A failed hint may have handed its entire budget to the consuming script.
        if (error.retryable && error.stage !== "registration" && !error.attempts) {
          if (attempt < 3) {
            state.attempts = ++attempt;
            return run();
          }
          error.attempts = attempt;
        }
        if (error.retryable) {
          if (error.attempts) delete resources[key];
          else if (attempt < 3) state.promise = null;
          else error.retryable = false;
        }
        throw error;
      });
    }
    state.promise = run();
    return state.promise;
  }

  function transfer(file, cid, kind, hash) {
    return new Promise(function (resolve, reject) {
      var style = kind === "style", map = kind === "map", hint = kind === "hint";
      var node = document.createElement(style || hint ? "link" : "script");
      var callback = map ? "__wake_map__" : "__wake_register__";
      var active = true, staged = null, invalid = null;
      var deadline = setTimeout(function () {
        fail(failure(file, "timeout", "timeout", true));
      }, 30000);
      var since = typeof performance !== "undefined" && performance.now();
      // The browser attributes a preloaded response (including a MIME or
      // integrity failure) to the link rather than its consuming script.
      var preload = resources["hint:" + file];
      if (hint) preload.since = since;
      if (kind === "script" && preload && preload.since != null) {
        since = preload.since;
        preload.since = null;
      }

      function close(remove) {
        active = false;
        clearTimeout(deadline);
        node.onload = node.onerror = null;
        delete node[callback];
        if (remove && node.parentNode) node.parentNode.removeChild(node);
      }
      function fail(error) {
        if (!active) return;
        close(true);
        reject(error);
      }
      function receive(protocol, id, tag, batch, needs) {
        if (!active || invalid) return;
        function bad(why, retry) {
          invalid = failure(file, "registration", why, !!retry);
        }
        if (document.currentScript !== node) return bad("wrong script");
        if (staged) return bad("duplicate registration", true);
        // Existing protocol-2 payloads used local slots before the explicit
        // capabilities field was introduced.
        if (needs === undefined) needs = ["slots"];
        if (protocol !== 2 || !Array.isArray(needs) || needs.some(function (v) { return v !== "slots"; })) {
          invalid = protocolError(file, protocol, "expected protocol 2, received " + protocol + " (" + String(needs) + ")");
          return;
        }
        if (id !== cid || tag !== (map ? layers[cid][1] : records[cid].expected[0])) return bad("unexpected chunk");
        if (!batch || typeof batch !== "object") return bad("invalid payload");
        if (map) {
          if (typeof batch.file !== "string" || !Array.isArray(batch.styles) ||
              !Array.isArray(batch.expected) || !Array.isArray(batch.expected[1]) ||
              !Array.isArray(batch.cjs) || !batch.slots || !batch.hashes) return bad("invalid map");
          staged = batch;
          return;
        }
        var ids = records[cid].expected[1];
        if (Reflect.ownKeys(batch).length !== ids.length) return bad("wrong factory set");
        var copy = Object.create(null);
        for (var i = 0; i < ids.length; i++) {
          var key = ids[i], descriptor = Object.getOwnPropertyDescriptor(batch, key);
          if (!descriptor || typeof descriptor.value !== "function" || factories[key]) return bad("invalid factory " + key);
          copy[key] = descriptor.value;
        }
        staged = copy;
      }

      node.onerror = function () {
        // Element errors hide the HTTP status. Use only a timing entry from
        // this attempt; never probe a failed script with an unverified GET.
        var url = style || hint ? node.href : node.src;
        var timings = performance.getEntriesByName(url, "resource");
        var last = timings[timings.length - 1];
        var status = last && last.startTime >= since && last.responseStatus || null;
        // A nosniff rejection can hide even a same-origin sheet's status.
        // Check metadata only, never download a second body or infer the GET's
        // status from HEAD. Opaque origins and SRI failures are not probed.
        if (!status && style && !hash && /^https?:/.test(url) && new URL(url).origin === location.origin) {
          var unknown = failure(file, "unknown", "load failed", true);
          fetch(url, { method: "HEAD", mode: "same-origin", redirect: "error" }).then(function (r) {
            var mime = r.headers.get("content-type");
            if (r.ok && mime && mime.split(";")[0].trim().toLowerCase() !== "text/css") {
              fail(failure(file, "content", "invalid stylesheet type " + mime, false));
            } else fail(unknown);
          }, function () { fail(unknown); });
          return;
        }
        // Chromium retains a negative preload until its matching element
        // consumes it. Join the same script attempt (same CSP/CORS/SRI) so it
        // owns the remaining retries without repeating the failed hint.
        var transient = status === 408 || status === 429 || status >= 500;
        if (hint && (transient || (!hash && !status))) {
          close(true);
          resolve(script(cid));
          return;
        }
        if (status === 404 || status === 410) return fail(failure(file, "missing", "HTTP " + status, false, status));
        if (status && status >= 200 && status < 300) {
          return fail(failure(file, "content", "invalid content or integrity", false, status));
        }
        fail(failure(file, status ? "network" : "unknown", "load failed", transient || (!hash && !status), status));
      };
      node.onload = function () {
        if (!active) return;
        if (invalid) return fail(invalid);
        if (!style && !hint && !staged) return fail(failure(file, "registration", "missing registration", true));
        if (map) records[cid] = staged;
        else if (!style && !hint) {
          Object.assign(bindings, records[cid].slots);
          records[cid].cjs.forEach(function (key) { retryableCjs.add(key); });
          register(staged);
        }
        close(!style);
        resolve(style ? node : null);
      };
      try {
        if (nonce) node.nonce = nonce;
        if (plan.hash && !hash) return fail(failure(file, "integrity", "missing digest", false));
        if (hash) node.integrity = hash;
        if (plan.cors) node.crossOrigin = plan.cors;
        if (style || hint) {
          node.rel = hint ? "preload" : "stylesheet";
          if (hint) node.as = "script";
          else node.media = "not all";
          node.href = plan.path + file;
        } else {
          node[callback] = receive;
          node.async = true;
          node.src = plan.path + file;
        }
        var head = document.head || document.documentElement;
        if (style) insertSheet(head, sheets.get(file), node);
        else head.appendChild(node);
      } catch (error) {
        fail(failure(file, "request", String(error), false));
      }
    });
  }

  // Positions survive retries. Reserve them before fetching any binding map:
  // for independent roots, the first import wins even if its map arrives last.
  function closure(cid) {
    var seen = new Set(), ordered = [];
    function visit(id) {
      if (seen.has(id)) return;
      seen.add(id);
      (deps[id] || []).forEach(visit);
      if (!positions.has(id)) positions.set(id, positions.size);
      ordered.push(id);
    }
    if (cid != null) visit(cid);
    return ordered;
  }

  function insertSheet(head, sheet, node) {
    sheet.node = node;
    var next;
    function before(a, b) {
      return a.rank < b.rank || (a.rank === b.rank && a.index < b.index);
    }
    sheets.forEach(function (other) {
      if (other.node && other.node.parentNode === head && before(sheet, other) &&
          (!next || before(other, next))) next = other;
    });
    if (next) head.insertBefore(node, next.node);
    else head.appendChild(node);
  }

  // A runtime has one document, base URL and request policy. Keep an inactive
  // pending transfer joinable, even if its last owner has just gone away.
  function discard(sheet) {
    if (sheet.committed || sheet.active) return;
    if (sheet.node) sheet.node.media = "not all";
    if (sheet.users || !sheet.loaded) return;
    if (sheet.node.parentNode) sheet.node.parentNode.removeChild(sheet.node);
    sheets.delete(sheet.file);
    delete resources["style:" + sheet.file];
  }

  function retain(file, id, index, hash) {
    var sheet = sheets.get(file);
    if (!sheet) {
      sheet = { file: file, rank: positions.get(id), index: index, users: 0, active: 0 };
      sheets.set(file, sheet);
    }
    sheet.users++;
    sheet.ready = acquire(file, id, "style", hash).then(function () {
      sheet.loaded = true;
      discard(sheet);
    });
    return sheet;
  }

  function script(id) {
    var record = records[id];
    return acquire(record.file, id, "script", record.hashes[record.file]);
  }

  require.import = function (cid, id, esm) {
    var ordered = closure(cid), maps = [], owned = [], styled = [];
    ordered.forEach(function (key) {
      var layer = layers[key];
      if (!records[key] && layer) maps.push(acquire(layer[0], key, "map", layer[2]));
    });

    // Only the physical attempts are shared. Each import owns its own right to
    // activate the closure, and its own interest in the pending styles.
    var cancelled = false, started = false, activated = false, open = true;
    var handle, resume, abort;
    function release(commit) {
      owned.forEach(function (sheet) {
        sheet.users--;
        if (started) sheet.active--;
        if (commit) sheet.committed = true;
        discard(sheet);
      });
      owned.length = 0;
    }

    var ready = Promise.all(maps).then(function () {
      open = false;
      if (cancelled) return;
      var requests = [];
      ordered.forEach(function (key) {
        var record = records[key];
        if (!record) throw failure(key, "binding", "unknown chunk", false);
        record.styles.forEach(function (file, index) {
          var sheet = retain(file, key, index, record.hashes[file]);
          owned.push(sheet);
          requests.push(sheet.ready);
        });
        if (record.styles.length) {
          styled.push(key);
          if (canPreload) requests.push(acquire(record.file, key, "hint", record.hashes[record.file]));
        } else {
          // Registration installs factories only. Evaluation happens below.
          requests.push(script(key));
        }
      });
      return Promise.all(requests);
    }).then(function () {});

    var begin = new Promise(function (resolve, reject) {
      abort = reject;
      ready.then(function () {
        if (handle && !activated) resume = resolve;
        else resolve();
      }, reject);
    });
    var result = begin.then(function () {
      started = true;
      owned.forEach(function (sheet) {
        sheet.active++;
        sheet.node.media = "all";
      });
      return Promise.all(styled.map(script));
    }).then(function () {
      release(true);
      var value = require(id);
      if (esm) return value;
      return value && typeof value.then === "function" ? value.then(interopStar) : interopStar(value);
    }, function (error) {
      open = false;
      cancelled = true;
      release(false);
      throw error;
    });

    // The opt-in handle must be requested on the original promise before
    // automatic activation. Ordinary import() keeps its usual promise shape.
    result.preload = function () {
      if (handle) return handle;
      if (!open) throw new Error("wake: import already started");
      var rejectReady;
      var waiting = new Promise(function (resolve, reject) {
        rejectReady = reject;
        ready.then(resolve, reject);
      });
      result.catch(function () {});
      waiting.catch(function () {});
      return handle = {
        ready: waiting,
        activate: function () {
          activated = true;
          if (resume) resume();
          return result;
        },
        cancel: function () {
          if (activated || cancelled || started) return false;
          cancelled = true;
          release(false);
          var error = Object.assign(new Error("wake: preload cancelled"), { name: "AbortError" });
          rejectReady(error);
          abort(error);
          return true;
        }
      };
    };
    return result;
  };
  return W;
}
