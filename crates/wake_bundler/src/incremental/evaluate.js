(function (load, lookup) {
  var stack = [], index = 0, order = 0;
  var reserved = Object.create(null);

  // A re-export may be read through a cycle while its importer is suspended.
  // Allocate the namespace once, before traversing dependencies. The factory
  // installs live getters on the same object, preserving lexical TDZ checks.
  load.namespace = function (id) {
    var target = lookup(id);
    if (target) return target.exports;
    return reserved[id] || (reserved[id] = {});
  };

  // Static edges never project a namespace into a Promise. Such projection
  // would call an exported "then" and introduce extra reaction jobs.
  load.value = function (module, internal) {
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
      m.parents = m.resume = m.discover = m.resolve = m.reject = m.iterator = null;
    }
  }

  function finish(module) {
    if (module.failed || module.done) return;
    var ready = [module];
    // Gather all synchronous ancestors released by this dependency before
    // executing any. Sibling branches converge in evaluation (post)order.
    for (var i = 0; i < ready.length; i++) {
      var m = ready[i];
      if (m.resume || !m.parents) continue;
      for (var j = 0; j < m.parents.length; j++) {
        var parent = m.parents[j];
        if (!parent.failed && !--parent.pending) ready.push(parent);
      }
    }
    if (ready.length > 2) ready.sort(function (a, b) { return a.order - b.order; });
    for (var k = 0; k < ready.length; k++) {
      var current = ready[k];
      if (current.failed) continue;
      if (current.resume) {
        current.resume();
        current.resume = null;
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

  load.enter = function (module, ids) {
    module.low = module.index = ++index;
    module.active = true;
    stack.push(module);
    module.pending = 0;
    try {
      for (var i = 0; i < ids.length; i++) {
        var id = ids[i];
        load(id, true);
        var child = lookup(id);
        if (child.active && child.low < module.low) module.low = child.low;
        var owner = child.cycle || child;
        if (owner.failed) throw owner.error;
        // An ancestor that is still visiting children is a DFS back edge.
        if (!owner.started || owner.done) continue;
        module.pending++;
        (owner.parents || (owner.parents = [])).push(module);
      }
    } catch (error) {
      fail(module, error);
      throw error;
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
    return module.pending !== 0;
  };

  // An async parent starts in the same job that released its last dependency.
  // Waiting on an extra Promise here would let a later rejection win the race.
  function observe(module, step) {
    step.then(function (result) {
      if (!result.done) return;
      module.iterator = module.resume = null;
      finish(module);
    }, function (error) { fail(module, error); });
  }

  load.evaluate = function (id, module, factory, local, internal, discover) {
    if (reserved[id]) {
      module.exports = reserved[id];
      delete reserved[id];
    }
    try {
      var result = factory && factory.call(module.exports, module, module.exports, local);
      if (result && typeof result.then === "function") {
        module.async = true;
        module.discover = discover;
        if (module.steps) {
          module.iterator = module.steps.call(module.exports);
          module.steps = null;
          var step = module.iterator.next();
          if (step.then) {
            if (module.pending && !module.failed) {
              module.resume = function () { observe(module, module.iterator.next()); };
            }
            observe(module, step);
          } else if (step.done) finish(module);
        } else {
          result.then(function () { finish(module); }, function (error) { fail(module, error); });
        }
      } else {
        if (discover) discover();
        module.done = true;
      }
    } catch (error) {
      fail(module, error);
    }
    module.started = true;
    module.order = ++order;
    return load.value(module, internal);
  };
})
