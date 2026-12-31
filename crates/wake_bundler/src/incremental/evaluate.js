(function (load, lookup) {
  var index = 0, order = 0;
  var reserved = Object.create(null), linking, linkOnly = {};

  // A re-export may be read through a cycle while its importer is suspended.
  // Allocate the namespace once, before traversing dependencies. The factory
  // installs live getters on the same object, preserving lexical TDZ checks.
  load.namespace = function (id) {
    var target = lookup(id);
    if (target) return target.exports;
    if (linking) linking.push(id);
    return reserved[id] || (reserved[id] = {});
  };

  // Static edges never project a namespace into a Promise. Such projection
  // would call an exported "then" and introduce extra reaction jobs.
  load.value = function (module, internal) {
    if (internal === linkOnly) return;
    if (module.ids && !module.active) visit(module);
    if (internal) {
      if (module.failed) throw module.error;
      return module.exports;
    }
    var owner = module.cycle || module;
    if (!owner.async) {
      if (owner.failed) throw owner.error;
      return module.exports;
    }
    if (!owner.completion) {
      owner.completion = new Promise(function (resolve, reject) {
        if (owner.failed) reject(owner.error);
        else if (owner.done) resolve();
        else { owner.resolve = resolve; owner.reject = reject; }
      });
    }
    return owner.completion.then(function () { return module.exports; });
  };

  function fail(module, error) {
    // Propagate in this job. A shorter promise chain from another sibling
    // must not replace the first failure. No recursive calls on deep graphs.
    var queue = [module], observers = [];
    for (var i = 0; i < queue.length; i++) {
      var m = queue[i];
      if (m.failed || m.done) continue;
      m.failed = true;
      m.error = error;
      if (m.reject) observers.push(m.reject);
      if (m.parents) for (var j = 0; j < m.parents.length; j++) queue.push(m.parents[j]);
      m.parents = m.ids = m.discover = m.resolve = m.reject = m.iterator = null;
    }
    // Seal the graph failure before notifying public import observers.
    // Publish the affected completions together, independently of edge depth.
    if (observers.length) Promise.resolve().then(function () {
      for (var i = 0; i < observers.length; i++) observers[i](error);
    });
  }

  function finish(module) {
    if (module.failed || module.done) return;
    var ready = [module];
    // Gather all synchronous ancestors released by this dependency before
    // executing any. Sibling branches converge in evaluation (post)order.
    for (var i = 0; i < ready.length; i++) {
      var m = ready[i];
      if ((m.tla && m.iterator) || !m.parents) continue;
      for (var j = 0; j < m.parents.length; j++) {
        var parent = m.parents[j];
        if (!parent.failed && !--parent.pending) ready.push(parent);
      }
    }
    if (ready.length > 2) ready.sort(function (a, b) { return a.order - b.order; });
    return runReady(ready, 0);
  }

  function runReady(ready, start) {
    for (var k = start; k < ready.length; k++) {
      var current = ready[k];
      if (current.failed) continue;
      if (current.tla && current.iterator) {
        runAsync(current);
        // A prelinked async generator may still be yielding its binding
        // gate. The queued second next() must run the synchronous prefix
        // before we advance to another sibling.
        if (current.linking) {
          if (k + 1 < ready.length) Promise.resolve().then(function () { runReady(ready, k + 1); });
          return true;
        }
        continue;
      }
      try {
        if (current.iterator) current.iterator.next();
        if (current.discover) current.discover();
      } catch (e) {
        fail(current, e);
        continue;
      }
      current.done = true;
      if (current.resolve) current.resolve();
      current.parents = current.resolve = current.reject = current.iterator = current.discover = null;
    }
  }

  // The compiler emits a single gate after the getters and import bindings.
  // Never execute the body while another module is still being linked.
  load.enter = function (module, ids, tla) {
    module.ids = ids;
    module.tla = tla;
    return true;
  };

  // Only actual top-level awaits suspend. Pass a rejected await back into
  // the lexical try/catch of the module, not to the entire graph.
  async function drive(iterator) {
    var step = iterator.next();
    while (!step.done) {
      var value;
      try { value = await step.value; }
      catch (error) { step = iterator.throw(error); continue; }
      step = iterator.next(value);
    }
  }

  function runAsync(module) {
    var result = module.nativeAsync ? module.iterator.next() : drive(module.iterator);
    result.then(function () {
      module.iterator = null;
      finish(module);
    }, function (error) { fail(module, error); });
  }

  // The DFS work stack holds the next request of each suspended importer.
  // The separate SCC stack retains finished children until their root exits.
  function push(frames, stack, module, imports) {
    if (module.bindings) {
      for (var i = 0; i < module.bindings.length; i++) imports.push(module.bindings[i]);
      module.bindings = null;
    }
    module.low = module.index = ++index;
    module.active = true;
    module.pending = 0;
    stack.push(module);
    frames.push({ module: module, next: 0 });
  }

  function close(stack, module) {
    if (module.low !== module.index) return;
    var member;
    do {
      member = stack.pop();
      member.active = false;
      if (member !== module) member.cycle = module;
    } while (member !== module);
  }

  function visit(root) {
    var frames = [], stack = [], imports = [];
    push(frames, stack, root, imports);
    walk(frames, stack, imports);
  }

  function walk(frames, stack, imports) {
    try {
      while (frames.length) {
        var frame = frames[frames.length - 1], module = frame.module;
        if (frame.next < module.ids.length) {
          var id = module.ids[frame.next], child = lookup(id);
          if (!child) {
            load(id, linkOnly);
            child = lookup(id);
          }
          if (child.ids && !child.active) {
            // Keep the edge until the child has a final low link and status.
            push(frames, stack, child, imports);
            continue;
          }
          frame.next++;
          if (child.active) {
            if (child.low < module.low) module.low = child.low;
            // Only a back edge can expose a later sibling before evaluation.
            if (!child.started) linkCycle(imports, child);
          }
          var owner = child.cycle || child;
          if (owner.failed) throw owner.error;
          if (owner.started && !owner.done) {
            module.pending++;
            (owner.parents || (owner.parents = [])).push(module);
          }
          continue;
        }
        module.ids = null;
        module.started = true;
        module.order = ++order;
        var gated = !module.pending && finish(module);
        close(stack, module);
        frames.pop();
        if (module.failed) throw module.error;
        if (gated && frames.length) {
          Promise.resolve().then(function () { walk(frames, stack, imports); });
          return;
        }
      }
    } catch (error) {
      // A synchronous failure stops later siblings. Already completed,
      // unrelated components retain their own success records.
      while (frames.length) {
        var ancestor = frames.pop().module;
        fail(ancestor, error);
        close(stack, ancestor);
      }
    }
  }

  function hoistNative(module) {
    if (!module.nativeAsync || module.started || module.linking) return;
    module.linking = true;
    module.iterator.next().then(function () { module.linking = false; },
      function (error) { fail(module, error); });
  }

  function linkCycle(imports, child) {
    var pending = linking;
    linking = imports;
    try {
      hoistNative(child);
      for (var i = 0; i < imports.length; i++) {
        var id = imports[i], target = lookup(id);
        if (!target) load(id, linkOnly);
        else hoistNative(target);
      }
      imports.length = 0;
    } finally {
      linking = pending;
    }
  }

  function instantiate(module) {
    var pending = linking;
    if (!pending) linking = [];
    try {
      module.iterator = module.steps.call(module.exports);
      module.steps = null;
      // A native for-await factory registers its dependencies before
      // creating the iterator. Its synchronous prefix starts at evaluation.
      module.nativeAsync = !!module.ids;
      if (!module.nativeAsync) module.iterator.next();
      else if (pending) hoistNative(module);
      if (!pending && linking.length) module.bindings = linking;
    } finally {
      linking = pending;
    }
  }

  load.evaluate = function (id, module, factory, local, internal, discover) {
    if (reserved[id]) {
      module.exports = reserved[id];
      delete reserved[id];
    }
    try {
      var result = factory && factory.call(module.exports, module, module.exports, local);
      module.async = !!(result && typeof result.then === "function");
      module.discover = discover;
      if (module.steps) {
        instantiate(module);
      } else {
        module.started = true;
        module.order = ++order;
        if (module.async) {
          result.then(function () { finish(module); }, function (error) { fail(module, error); });
        } else {
          finish(module);
        }
      }
    } catch (error) {
      if (load.forget) load.forget(id);
      fail(module, error);
      if (internal === linkOnly) throw error;
    }
    return load.value(module, internal);
  };
})
