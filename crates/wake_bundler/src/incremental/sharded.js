  // Download registrations immediately. Only dynImport may evaluate factories.
  var metadata = new Map(), registrations = new Map(), requests = new Map();
  var decoder = new TextDecoder("utf-8", {fatal:true});
  function hex(bytes) {
    return Array.from(bytes, function(b) { return b.toString(16).padStart(2,"0"); }).join("");
  }
  function memo(map, key, start) {
    if (!map.has(key)) {
      var pending = start();
      map.set(key, pending);
      pending.catch(function() { map.delete(key); });
    }
    return map.get(key);
  }
  function directory(id) {
    return "assets/chunks/0" + (1 + id%2) + "/0" + (id>>>1).toString(16);
  }
  function healthy() {
    var c = navigator.connection;
    return !c || !(c.saveData || /2g|3g/.test(c.effectiveType) || c.rtt > 500);
  }
  var demanded=new Set();
  function table(id, idle) {
    if (!idle) demanded.add(id);
    return memo(metadata,id,async function() {
      var pin = W.plan.versions[id], groups = W.plan.release, version = pin || groups[id % groups.length];
      var url = W.publicPath + directory(id) + "/m.bin?" + (pin ? "shard=" : "release=")+version;
      for (var attempt=0; ; attempt++) {
        try {
          var r = await fetch(url,{cache:"no-store",priority:!demanded.has(id)?"low":"high",
            signal:typeof AbortSignal !== "undefined" && AbortSignal.timeout ? AbortSignal.timeout(30000) : undefined});
          if (!r.ok) throw Object.assign(new Error("wake: metadata " + r.status), {status:r.status});
          var bytes = new Uint8Array(await r.arrayBuffer());
          break;
        } catch(e) {
          if (!demanded.has(id) || attempt >= 2 || (e.status < 500 && e.status !== 408 && e.status !== 429)) throw e;
          await new Promise(function(resolve) { setTimeout(resolve, attempt ? 1000 : 300); });
        }
      }
      var view = new DataView(bytes.buffer);
      if (bytes.length < 48 || bytes.length > 16384 || view.getUint32(16) !== 0x574b4d33 ||
          view.getUint32(20,true) !== id ||
          hex(pin ? bytes.subarray(0,16) : bytes.subarray(32,48)) !== version)
        throw new Error("wake: incompatible asset snapshot");
      if (crypto.subtle && hex(new Uint8Array(await crypto.subtle.digest("SHA-256", bytes.subarray(16))).subarray(0,16)) !== hex(bytes.subarray(0,16)))
        throw new Error("wake: corrupt asset metadata");
      return view;
    });
  }
  async function selection(route) {
    var id = route>>>8, view = await table(id), bytes = new Uint8Array(view.buffer);
    function u16(p) { return view.getUint16(p,true); }
    function check(ok) { if (!ok) throw new Error("wake: invalid asset selection"); }
    var base = 48+30*u16(24), slot = route&255, groups = u16(28), names = u16(30);
    check(slot < u16(26) && base+4*u16(26) === groups && groups < names && names < bytes.length);
    var pos = u16(base+4*slot), p = u16(base+4*slot+2);
    check(pos>=48 && pos<base && (pos-48)%30===0 && p>=groups && p<names && u16(pos+28)===(slot&1));
    var start=u16(pos+24), end=start+u16(pos+26);
    check(start>=names && end<=bytes.length);
    var name=decoder.decode(bytes.subarray(start,end));
    check(/^[^/\\?#]+\.(js|css)$/.test(name) && name.endsWith(slot&1?".css":".js"));
    function read() {
      var n=0;
      for (var shift=0;shift<=28;shift+=7) {
        check(p<names);
        var b=bytes[p++];
        n+=(b&127)*Math.pow(2,shift);
        if (b<128) { check(n<=4294967295); return n; }
      }
      check(false);
    }
    var tag=bytes[p++], deps=[], n=read();
    if (tag===2) {
      var span=read();
      check(span<8*(names-p) && n+span<=4294967295);
      for (var i=0;i<=span;i++) if (bytes[p+(i>>>3)]&(1<<(i%8))) deps.push(n+i);
    } else {
      check(tag<=1 && n<=16384);
      if (tag===1) {
        var first=read(), step=read();
        check(step && first+(n-1)*step<=4294967295);
      }
      for (var j=0;j<n;j++) deps.push(tag ? first+j*step : read());
    }
    return {deps:deps,file:directory(id)+"/"+hex(bytes.subarray(pos,pos+8))+"/"+
      encodeURIComponent(name)+"?wake="+hex(bytes.subarray(pos+8,pos+24))};
  }
  var preloads=new Map();
  async function acquire(cid) {
    var nodes=new Map(), scripts=[], hints=new Set(), closed=false;
    function preload(file) {
      if (!file || hints.has(file) || stylePromises[file] || registrations.has(file)) return;
      hints.add(file);
      var item=preloads.get(file);
      if (item) { item.count++; return; }
      var link=document.createElement("link");
      link.rel="preload"; link.as=file.includes(".css?wake=")?"style":"script";
      link.href=W.publicPath+file;
      preloads.set(file,{link:link,count:1});
      document.head.appendChild(link);
    }
    function script(file) {
      scripts.push(memo(registrations,file,function(){ return loadFile(file); }));
    }
    async function visit(id) {
      if (id<0) id=W.slot(await table(-id),cid);
      if (nodes.has(id)) return;
      nodes.set(id,null);
      if (healthy()) {
        preload(W.plan.cold[id]);
        if (!(id&1)) preload(W.plan.cold[id+1]);
      }
      var item=await selection(id);
      if (closed) return;
      nodes.set(id,item);
      if (id&1) preload(item.file); else script(item.file);
      await Promise.all(item.deps.map(visit));
    }
    try {
      if (W.plan.start[cid]) W.plan.start[cid].forEach(script);
      else {
        var index=W.plan.hints[-(cid>>>8)];
        if (index===undefined && !(cid&256)) index=W.plan.hints[0];
        var deps=W.plan.hints[cid] || W.plan.groups[index] || [];
        await Promise.all([cid].concat(typeof deps==="function" ? deps(cid) : deps).map(visit));
        // Styles are leaves. Replay the compiler's dependency order irrespective of arrival.
        var stack=[cid], seen=new Set();
        while (stack.length) {
          var id=stack.pop();
          if (seen.has(id)) continue;
          seen.add(id);
          var item=nodes.get(id);
          if (id&1) scripts.push(loadStyle(item.file));
          else for (var i=item.deps.length-1;i>=0;i--) stack.push(item.deps[i]);
        }
      }
      await Promise.all(scripts);
    } finally {
      closed=true;
      hints.forEach(function(file) {
        var item=preloads.get(file);
        if (!--item.count) { item.link.remove(); preloads.delete(file); }
      });
    }
  }
  function ensure(cid) {
    return memo(requests,cid,function() {return acquire(cid);});
  }
  function warm() {
    if (!healthy() || document.hidden) return;
    var sw = navigator.serviceWorker;
    if (sw && sw.controller) sw.controller.postMessage("wake:warm-tables");
    W.plan.warm.forEach(function(id) {
      table(id,true).catch(function(){});
    });
  }
  if (typeof window!=="undefined" && window.requestIdleCallback)
    window.addEventListener("load",function(){ window.requestIdleCallback(warm); },{once:true});
