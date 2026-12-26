// Paint containment prevents programmatic scrolling, but also captures fixed
// and absolute descendants. Keep hidden as the safe default for complex trees.
export default function installClip(rules, watch) {
  if (typeof window === "undefined" || !window.document ||
      window.CSS.supports("overflow", "clip") || !window.CSS.supports("contain", "paint")) return;
  function safe(el) {
    if (el.shadowRoot || el === document.body || el === document.documentElement) return false;
    var budget = 256;
    // Access one bounded index on the live collection, never its full length.
    // A long nested list needs no style reads or positional walk.
    if (el.childElementCount > budget || el.getElementsByTagName("*").item(budget)) return false;
    var walker = document.createTreeWalker(el, 1);
    var positioned = new Set();
    for (var node = walker.nextNode(); node; node = walker.nextNode()) {
      if (!budget-- || node.shadowRoot) return false;
      var position = window.getComputedStyle(node).position;
      if (position === "fixed" || position === "sticky") return false;
      if (position === "absolute" && !positioned.has(node.parentElement) &&
          window.getComputedStyle(el).position === "static") return false;
      if (position !== "static" || positioned.has(node.parentElement)) positioned.add(node);
    }
    return true;
  }
  // Native hidden boxes are scrollable. Guard only these matched instances,
  // never Element.prototype. Share ownership between overlapping lazy rules.
  function guard(el, rule) {
    var state = window.__wake_css_values__;
    if (!state || !window.Element || !Object.isExtensible(el)) return;
    var guards = state.clipGuards || (state.clipGuards = new WeakMap());
    var current = guards.get(el);
    if (current) {
      return current.acquire(rule);
    }
    var owners = new Map(), installed = [];
    var proto = window.Element.prototype;
    function active() {
      var s = window.getComputedStyle(el);
      if (s.overflowX !== "hidden" || s.overflowY !== "hidden") return false;
      for (var owner of owners.keys()) if (el.matches(owner[1])) return true;
      return false;
    }
    function reset() {
      if (!(el.scrollLeft || el.scrollTop) || !active()) return;
      for (var item of installed) {
        if (item.native.set) item.native.set.call(el, 0);
      }
    }
    function release(owner) {
      owners.delete(owner);
      if (owners.size) return;
      el.removeEventListener("scroll", reset);
      for (var item of installed) {
        var desc = Object.getOwnPropertyDescriptor(el, item.name);
        if (desc && desc.configurable && (desc.set || desc.value) === item.wrapper) delete el[item.name];
      }
      guards.delete(el);
    }
    ["scrollTop", "scrollLeft", "scroll", "scrollTo", "scrollBy"].forEach(function (name) {
      var native = Object.getOwnPropertyDescriptor(proto, name);
      if (!native || Object.prototype.hasOwnProperty.call(el, name)) return;
      var desc = {configurable:true};
      if (native.get && native.set) {
        desc.get = native.get;
        desc.set = function (value) {
          if (this !== el || !active()) native.set.call(this, value);
        };
      } else if (typeof native.value === "function") {
        desc.writable = true;
        desc.value = function () {
          if (this !== el || !active()) return native.value.apply(this, arguments);
        };
      } else return;
      if (Reflect.defineProperty(el, name, desc)) {
        installed.push({name:name, native:native, wrapper:desc.set || desc.value});
      }
    });
    function acquire(owner) {
      if (!owners.has(owner)) owners.set(owner, release.bind(null, owner));
      return owners.get(owner);
    }
    guards.set(el, {acquire:acquire});
    var dispose = acquire(rule);
    el.addEventListener("scroll", reset, {passive:true});
    reset();
    return dispose;
  }
  watch(rules, function (el, rule) {
    if (el === document.body || el === document.documentElement) return;
    var attr = rule[0];
    var paint = safe(el);
    if (paint !== el.hasAttribute(attr)) el.toggleAttribute(attr, paint);
    if (!paint) return guard(el, rule);
  }, false, true);
}
