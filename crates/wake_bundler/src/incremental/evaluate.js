(function (load, lookup) {
  var stack = [], index = 0;
  load.namespace = function (id) { return lookup(id).exports; };
  load.enter = function (module, ids) {
    module.low = module.index = ++index;
    module.active = true;
    stack.push(module);
    var wait = [];
    try {
      for (var i = 0; i < ids.length; i++) {
        var id = ids[i];
        // Factory entry is synchronous up to the first suspension. The
        // ancestor's completion is only installed after that entry returns.
        var result = load(id);
        var child = lookup(id);
        if (child.active && child.low < module.low) module.low = child.low;
        if (child.p) {
          // Public requests resolve to a namespace. Static evaluation waits
          // directly for the factory, without the extra projection tick.
          var owner = child.cycle || child;
          if (owner.evaluation) {
            result.catch(function () {});
            if (!owner.done) wait.push(owner.evaluation);
          } else {
            wait.push(result);
          }
        }
      }
    } catch (error) {
      // A synchronous dependency can throw after another has suspended.
      // Observe every pending rejection even on this path.
      wait.push(Promise.reject(error));
    }
    if (module.low === module.index) {
      var member;
      do {
        member = stack.pop();
        member.active = false;
        if (member !== module) member.cycle = module;
      } while (member !== module);
    }
    if (!wait.length) return false;
    module.waiting = wait.length === 1 ? wait[0] : Promise.all(wait);
    return true;
  };
})
