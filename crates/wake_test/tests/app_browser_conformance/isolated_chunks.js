async function run(config, scenario) {
  const assert = (ok, why) => { if (!ok) throw new Error(why); };
  const append = document.head.appendChild.bind(document.head);
  const timer = window.setTimeout.bind(window);
  const requests = [];
  let intercept = () => false;
  document.head.appendChild = node => {
    // Fault injection targets stylesheet activation and script registration.
    // The HTTP host in delivery/progressive checks actual transfers, including hints.
    if (node.rel === "preload") return append(node);
    const file = new URL(node.src || node.href).pathname.slice(1);
    requests.push(file);
    return intercept(node, file) ? node : append(node);
  };
  function boot(...entries) {
    return new Promise((resolve, reject) => {
      const apps = [];
      const deadline = timer(() => reject(new Error("started " + apps.length + " of " + entries.length)), 5000);
      window.onBoot = app => {
        apps.push(app);
        if (apps.length === entries.length) {
          clearTimeout(deadline);
          resolve(apps);
        }
      };
      for (const entry of entries) {
        const node = document.createElement("script");
        node.src = entry;
        node.onerror = () => reject(new Error(entry));
        append(node);
      }
    });
  }
  async function rejected(...promises) {
    const results = await Promise.allSettled(promises);
    assert(results.every(r => r.status === "rejected"), "expected rejection: " + JSON.stringify(results));
    assert(results.every(r => r.reason === results[0].reason), "different failure objects");
    return results[0].reason;
  }
  const count = pattern => requests.filter(file => pattern.test(file)).length;
  const pair = call => rejected(call(), call());

  async function bindings() {
    const apps = await boot(config.oldEntry, config.entry);
    const before = apps.find(app => !app.first);
    const after = apps.find(app => app.first);
    const values = await Promise.all([before.left(), after.left(), before.right(), after.right()]);
    assert(values.map(m => m.value).join() === "1.1.0,1.3.0,1.2.0,1.2.0", "wrong leaf binding");
    assert((await after.first()).value === "first", "same-stem route was overwritten");
    assert((await before.right()) === values[2], "lost previous instance");
  }

  async function registration() {
    const apps = await boot(config.entry, config.oldEntry, config.entry);
    assert(count(/^orders\./) === 0 && count(/^reports\./) === 0, "premature fetch");
    const orders = await Promise.all(apps.map(app => app.orders()));
    const values = orders.map(m => m.show()).sort();
    assert(values.join() === "Order A1,Order B1,Order B1", "cross-boot state: " + values);
    const reports = await Promise.all(apps.map(app => app.reports()));
    assert(reports.every(m => m.show() === "Reports2"), "lost per-boot shared instance");

    for (const fault of ["missing", "duplicate", "late", "wrong version", "wrong chunk",
                         "protocol", "capability", "extra", "absent", "invalid"]) {
      const [app] = await boot(config.entry);
      let stale, expire;
      requests.length = 0;
      intercept = (node, file) => {
        if (!file.startsWith("orders.")) return false;
        if (fault === "late") {
          intercept = () => false;
          stale = node;
          queueMicrotask(expire);
          return true;
        }
        if (fault === "wrong version") {
          node.src = config.oldOrders;
          return false;
        }
        const receive = node.__wake_register__;
        node.__wake_register__ = (protocol, id, tag, factories, needs) => {
          const key = Object.keys(factories)[0];
          const poison = () => { window.poisoned = true; };
          if (fault === "missing") return;
          if (fault === "duplicate") receive(protocol, id, tag, { [key]: poison });
          if (fault === "wrong chunk") id++;
          if (fault === "protocol") protocol++;
          if (fault === "extra") factories[999999] = poison;
          if (fault === "absent") delete factories[key];
          if (fault === "invalid") factories[key] = 42;
          receive(protocol, id, tag, factories, fault === "capability" ? ["future"] : needs);
        };
        return false;
      };
      // Hold one real script past its deadline, then deliver it after a successful retry.
      if (fault === "late") window.setTimeout = (fn, ms) => {
        if (ms === 30000) expire = fn;
        return timer(fn, ms);
      };
      const recovered = fault === "late" && Promise.all([app.orders(), app.orders()]);
      const reason = recovered ? null : await pair(app.orders);
      if (recovered) await recovered;
      if (fault === "protocol" || fault === "capability") {
        assert(reason.stage === "protocol" && reason.expectedProtocol === 2 &&
          reason.actualProtocol === (fault === "protocol" ? 3 : 2) && !reason.retryable,
          "protocol evidence missing: " + JSON.stringify(reason));
        if (fault === "capability") assert(reason.message.includes("future"), "unknown capability");
      }
      if (!recovered) assert(String(reason).includes("orders."), fault + ": missing resource in " + reason);
      window.setTimeout = timer;
      intercept = () => false;
      if (["missing", "duplicate", "late"].includes(fault)) {
        const [a, b] = await (recovered || Promise.all([app.orders(), app.orders()]));
        assert(a === b && a.show() === "Order B1", fault + ": poisoned retry");
        if (stale) {
          await new Promise((resolve, reject) => {
            stale.onload = resolve;
            stale.onerror = reject;
            append(stale);
          });
          assert((await app.orders()) === a && a.show() === "Order B2", "stale overwrite");
        }
        assert(count(/^orders\./) === 2, fault + ": retry count");
      } else {
        assert(await pair(app.orders) === reason && count(/^orders\./) === 1, fault + ": unsafe retry");
      }
      assert(!window.poisoned && (await app.reports()).show().startsWith("Reports"), fault);
    }
  }

  async function resources() {
    for (const fault of ["style", "script", "persistent"]) {
      const [app] = await boot(config.entry);
      const ordersSheets = () => document.querySelectorAll('link[rel="stylesheet"][href*="orders."]').length;
      const existing = ordersSheets();
      requests.length = 0;
      const backoff = [];
      window.setTimeout = (fn, ms) => {
        if (ms !== 30000) backoff.push(ms);
        return timer(fn, ms);
      };
      intercept = (node, file) => {
        if (fault === "style" && file.endsWith(".css")) {
          node.href = "/unavailable.css";
          intercept = () => false;
        }
        if (fault !== "style" && file.startsWith("orders.") && file.endsWith(".js")) {
          node.src = "/unavailable.js";
          if (fault !== "persistent") intercept = () => false;
        }
        return false;
      };
      if (fault === "persistent") {
        const outage = await pair(app.orders);
        assert(outage.status === 503 && outage.stage === "network", "wrong network failure " + JSON.stringify(outage));
        assert(ordersSheets() === existing, "exclusive style not released");
        assert(count(/^orders\..*\.js$/) === 3 && backoff.length === 2, "unbounded retries");
        assert(backoff[1] >= 1000 && backoff[1] < 1100, "second delay " + backoff);
      } else {
        const [one, two] = await Promise.all([app.orders(), app.orders()]);
        assert(one === two && one.show() === "Order A1", "retry lost instance");
        assert(count(/\.css$/) === (fault === "style" ? 2 : 1), "CSS insertion count " + requests);
        assert(ordersSheets() === existing + 1, "duplicate stylesheet");
        assert(count(/^orders\..*\.js$/) === (fault === "script" ? 2 : 1), "JS count " + requests);
        assert(backoff.length === 1, "retry count " + backoff);
      }
      assert(backoff[0] >= 300 && backoff[0] < 400, "first delay " + backoff);
      assert(count(/^shared\./) === 1, "successful dependency refetched");
      assert(!document.querySelector('link[href$="unavailable.css"]'), "failed style retained");
      window.setTimeout = timer;
      intercept = () => false;
    }
  }

  async function evaluation() {
    Object.assign(window, {syncCount: 0, asyncCount: 0, localCount: 0, cjsCount: 0, failure: new Error("TLA")});
    const [app] = await boot(config.entry);
    const sync = await rejected(app.sync(), app.sync(), app.parent());
    assert(sync.message === "init failed" && await rejected(app.sync(), app.parent()) === sync, "sync error");
    assert(await rejected(app.async(), app.async(), app.asyncParent()) === failure, "TLA rejection");
    assert(await rejected(app.async(), app.asyncParent()) === failure, "TLA retry");
    assert(await pair(app.sameChunk) === undefined && await rejected(app.sameChunk()) === undefined, "local import");
    assert(syncCount === 1 && asyncCount === 1 && localCount === 1, "replayed evaluation");
    assert(await pair(app.outer) === failure, "CJS through ESM");
    assert(app.direct() === 42 && app.direct() === 42 && cjsCount === 2, "CJS did not retry once");
    assert(await rejected(app.outer()) === failure && !window.parentRan, "dependent executed");
    assert(app.cycle().seen === 7, "CJS cycle lost partial exports");
    const [fresh] = await boot(config.entry);
    window.cjsCount = 0;
    let caught;
    try { fresh.direct(); } catch (error) { caught = error; }
    assert(caught === failure && fresh.direct() === 42 && cjsCount === 2, "direct CJS retry");
  }

  try {
    await ({ registration, resources, evaluation, bindings })[scenario]();
    return "ok";
  } catch (error) {
    return { message: String(error), stack: error?.stack, requests };
  }
}
