import assert from "node:assert/strict";
import test from "node:test";
import installViewport from "./viewport.js";
import installHas from "./has.js";
import installClip from "./clip.js";
import installBalance from "./balance.js";

test("server and native browsers do not create registries", () => {
  installViewport(["dvh"]);
  installHas([]);
  globalThis.window = {document: {}, CSS: {supports: () => true}};
  try {
    installViewport(["dvh"]);
    installClip([], assert.fail);
    installBalance([], assert.fail);
    installHas([["data-test", "has", [[" ", ".active"]]]]);
    assert.equal(window.__wake_css_viewport__, undefined);
    assert.equal(window.__wake_css_has__, undefined);
  } finally {
    delete globalThis.window;
  }
});

test("lazy modules share listeners and coalesce viewport changes", () => {
  const props = new Map();
  const events = new Map();
  const frames = [];
  const add = (key, fn) => {
    assert(!events.has(key));
    events.set(key, fn);
  };
  globalThis.window = {
    document: {documentElement: {style: {setProperty: (k, v) => props.set(k,v)}}},
    innerHeight: 600, innerWidth: 800,
    addEventListener: add, requestAnimationFrame: fn => frames.push(fn)
  };
  try {
    installViewport(["dvh"]);
    assert.deepEqual([...props], [["--wake-dvh","6px"]]);
    installViewport(["svh","lvh","dvh","dvw"]);
    assert.equal(props.get("--wake-dvw"), "8px");
    for (const h of [400, 900]) {
      window.innerHeight = h;
      events.get("resize")();
      events.get("resize")();
      assert.equal(frames.length,1);
      frames.shift()();
      assert.equal(props.get("--wake-dvh"), h/100 + "px");
    }
    assert.equal(props.get("--wake-svh"),"4px");
    assert.equal(props.get("--wake-lvh"),"9px");
    events.get("orientationchange")();
    frames.shift()();
    assert.equal(props.get("--wake-svh"),"9px");
  } finally {
    delete globalThis.window;
  }
});

test("different predicates share one observer across chunks", () => {
  let observers = 0;
  globalThis.window = {
    document: {querySelectorAll: () => [], addEventListener() {}},
    MutationObserver: class { observe() { observers++; } }
  };
  try {
    const rule = ["data-wake-a", "has", [[">", ".active"]]];
    installHas([rule]);
    installHas([rule, ["data-wake-b", "has", [[" ", ".ready"]]]]);
    assert.equal(observers, 1);
    assert.equal(window.__wake_css_has__.size,2);
  } finally {
    delete globalThis.window;
  }
});

test("dynamic rules share a queue and do not re-register on lazy imports", async () => {
  const {default: watch} = await import("./watch.js");
  const frames = [];
  const values = new Map();
  const el = {
    style: {
      getPropertyValue: key => values.get(key),
      setProperty: (key, value) => values.set(key, value)
    }
  };
  let notify, observers = 0;
  globalThis.window = {
    document: {querySelectorAll: () => [el]},
    MutationObserver: class {
      constructor(fn) { notify = fn; }
      observe() { observers++; }
    },
    addEventListener() {},
    requestAnimationFrame(fn) { frames.push(fn); }
  };
  try {
    let size = "12px";
    watch([["--one", ".box"]], () => size);
    watch([["--one", ".box"], ["--two", ".box"]], () => "9px");
    await Promise.resolve();
    assert.equal(observers, 1);
    assert.equal(values.get("--one"), "12px");
    assert.equal(values.get("--two"), "9px");
    size = "25px";
    notify();
    notify();
    assert.equal(frames.length, 1);
    frames.shift()();
    assert.equal(values.get("--one"), "25px");
  } finally {
    delete globalThis.window;
  }
});

test("automatic scrollbars do not reduce the CSS viewport", () => {
  const props = new Map();
  globalThis.window = {
    document: {documentElement: {style: {setProperty: (k, v) => props.set(k,v)}}},
    innerWidth: 800, innerHeight: 600,
    visualViewport: {width:785,height:585,scale:1,addEventListener() {}},
    getComputedStyle: () => ({writingMode:"horizontal-tb"}),
    addEventListener() {}
  };
  try {
    installViewport(["dvi","dvmax","dvh"]);
    assert.equal(props.get("--wake-dvi"),"8px");
    assert.equal(props.get("--wake-dvmax"),"8px");
    assert.equal(props.get("--wake-dvh"),"6px");
  } finally {
    delete globalThis.window;
  }
});

test("clip releases paint containment when positioned descendants appear", () => {
  const nodes = [{position:"static"}];
  const doc = {
    createTreeWalker() {
      const iterator = nodes.values();
      return {nextNode: () => iterator.next().value};
    }
  };
  const attrs = new Set();
  const el = {
    getElementsByTagName: () => ({item: index => nodes[index]}),
    position:"static", addEventListener() {}, removeEventListener() {},
    hasAttribute: name => attrs.has(name),
    toggleAttribute: (name, on) => on ? attrs.add(name) : attrs.delete(name)
  };
  globalThis.window = {document:doc, CSS:{supports: key => key === "contain"}, getComputedStyle: node => node};
  globalThis.document = doc;
  try {
    installClip([["data-clip",".box"]], (rules, evaluate) => {
      for (const [position, expected] of [["static",true],["fixed",false],["absolute",false],["static",true]]) {
        nodes[0].position = position;
        evaluate(el, rules[0]);
        assert.equal(attrs.has("data-clip"), expected);
      }
      nodes.push(...Array(64).fill({position:"static"}));
      evaluate(el, rules[0]);
      assert.equal(attrs.has("data-clip"), true);
      nodes.push(...Array(256).fill({position:"static"}));
      evaluate(el, rules[0]);
      assert.equal(attrs.has("data-clip"), false);
    });
  } finally {
    delete globalThis.document;
    delete globalThis.window;
  }
});

test("local jobs skip unrelated mutations, refresh descendants and resize", async () => {
  const {default: watch} = await import("./watch.js");
  let notify, resize, frame, runs = 0;
  const child = {contains: () => false};
  const el = {contains: node => node === child};
  globalThis.window = {
    document: {querySelectorAll: () => [el]},
    MutationObserver: class {
      constructor(fn) { notify = fn; }
      observe() {}
    },
    addEventListener(name, fn) { if (name === "resize") resize = fn; },
    requestAnimationFrame(fn) { frame = fn; }
  };
  try {
    watch([["clip", ".box"]], () => { runs++; }, false, true);
    await Promise.resolve();
    const initial = runs;
    notify([{type:"attributes", target:{contains: () => false}}]);
    frame();
    assert.equal(runs, initial);
    notify([{type:"attributes", target:child}]);
    frame();
    assert.equal(runs, initial + 1);
    resize();
    frame();
    assert.equal(runs, initial + 2);
  } finally {
    delete globalThis.window;
  }
});

test("large clip guards synchronous writes, keeps native accessors and restores on exit", async () => {
  const {default: watch} = await import("./watch.js");
  let matches = true, notify, frame;
  class Element {
    constructor() { this.childElementCount = 500; this.top = 0; this.left = 0; }
    get scrollTop() { return this.top; }
    set scrollTop(value) { this.top = value; }
    get scrollLeft() { return this.left; }
    set scrollLeft(value) { this.left = value; }
    scrollTo(x,y) { this.top = y; this.left = x; }
    scrollBy(x,y) { this.top += y; this.left += x; }
    scroll(x,y) { this.scrollTo(x,y); }
    get isConnected() { return true; }
    matches() { return matches; }
    hasAttribute() { return false; }
    addEventListener() {}
    removeEventListener() {}
  }
  const el = new Element(), other = new Element();
  const original = Element.prototype.scrollTo;
  const custom = () => 123;
  Object.defineProperty(el,"scroll",{value:custom});
  const doc = {querySelectorAll: () => matches ? [el] : []};
  globalThis.document = doc;
  globalThis.window = {
    Element, document:doc, CSS:{supports:key=>key==="contain"},
    getComputedStyle:()=>({overflowX:"hidden",overflowY:"hidden"}),
    MutationObserver:class {constructor(fn) {notify=fn;} observe() {}},
    requestAnimationFrame(fn) { frame=fn; }, addEventListener() {}
  };
  try {
    installClip([["data-clip",".box"],["data-other",".also"]],watch);
    el.scrollTop = 10;
    el.scrollLeft = 5;
    el.scrollBy(10,20);
    el.scrollTo(20,40);
    assert.deepEqual([el.top,el.left],[0,0]);
    assert.equal(el.scroll,custom);
    assert.equal(Element.prototype.scrollTo,original);
    other.scrollTo(5,6);
    assert.equal(other.top,6);
    matches=false;
    el.scrollTop=21;
    assert.equal(el.top,21);
    notify();
    frame();
    for (const name of ["scrollLeft","scrollTop","scrollBy","scrollTo"]) {
      assert.equal(Object.hasOwn(el,name),false);
    }
    assert.equal(el.scroll,custom);
  } finally {
    delete globalThis.window;
    delete globalThis.document;
  }
});
