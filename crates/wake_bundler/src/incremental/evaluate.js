(function (load, lookup) {
  var stack = [], index = 0, order = 0;
  var reserved = Object.create(null), linking, linkOnly = {};

  // A re-export may be read through a cycle while its importer is suspended.
  // Allocate the namespace once, before traversing dependencies. The factory
  // installs live getters on the same object, preserving lexical TDZ checks.
  load.namespace = function (id) {
    var target = lookup(id);
    if (target) return target.exports;
    if (linking && !reserved[id]) linking.push(id);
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
    var queue = [module];
    for (var i = 0; i < queue.length; i++) {
      var m = queue[i];
      if (m.failed || m.done) continue;
      m.failed = true;
      m.error = error;
      if (m.reject) m.reject(error);
      if (m.parents) for (var j = 0; j < m.parents.length; j++) queue.push(m.parents[j]);
      m.parents = m.ids = m.discover = m.resolve = m.reject = m.iterator = null;
    }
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
    for (var k = 0; k < ready.length; k++) {
      var current = ready[k];
      if (current.failed) continue;
      if (current.tla && current.iterator) {
        runAsync(current);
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

  function visit(module) {
    module.low = module.index = ++index;
    stack.push(module);
    module.active = true;
    module.pending = 0;
    var ids = module.ids;
    module.ids = null;
    try {
      for (var i = 0; i < ids.length; i++) {
        var id = ids[i];
        load(id, true);
        var child = lookup(id);
        if (child.active && child.low < module.low) module.low = child.low;
        var owner = child.cycle || child;
        if (owner.failed) throw owner.error;
        if (!owner.started || owner.done) continue;
        module.pending++;
        (owner.parents || (owner.parents = [])).push(module);
      }
      module.order = ++order;
      module.started = true;
      if (!module.pending) finish(module);
    } catch (error) {
      fail(module, error);
    } finally {
      if (module.low === module.index) {
        var member;
        do {
          member = stack.pop();
          member.active = false;
          if (member !== module) member.cycle = module;
        } while (member !== module);
      }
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
      if (!pending) {
        for (var i = 0; i < linking.length; i++) load(linking[i], linkOnly);
      }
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
    }
    return load.value(module, internal);
  };
})
