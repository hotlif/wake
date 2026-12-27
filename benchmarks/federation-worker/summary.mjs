import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import assert from 'node:assert/strict'
function median(values) {
  const x = [...values].sort((a,b) => a-b)
  return (x[Math.floor((x.length-1)/2)] + x[Math.floor(x.length/2)])/2
}
const metrics = {
  requests:r=>r.requests.length,
  load:r=>r.load,
  mount:r=>r.mount,
  ready:r=>r.ready,
  click:r=>r.clicks.reduce((s,x)=>s+x,0)/r.clicks.length,
  rows:r=>r.rows.reduce((s,x)=>s+x,0)/r.rows.length,
  first:r=>r.heavy[0],
  repeat:r=>median(r.heavy.slice(1)),
  delay:r=>median(r.delay),
  teardown:r=>r.teardown,
}
for(const cache of ['cold','warm']) {
  const {sizes,samples} = JSON.parse(readFileSync(join(import.meta.dirname,cache+'.json')))
  const rows = samples.filter(r=>r.i>=0)
  for(const [mode,files] of Object.entries(sizes)) {
    console.log(cache,mode,files.reduce((s,f)=>s+f.bytes,0),files.reduce((s,f)=>s+f.gzip,0))
  }
  for(const n of [1,4]) {
    const group = mode=> rows.filter(r=>r.n===n && r.mode===mode)
    const a=group('scope'), b=group('isolated')
    assert.ok(a.length>0 && a.length===b.length)
    console.log(cache,n,a.length,'pairs: scope / worker / paired worker wins / parity split')
    for(const [name,value] of Object.entries(metrics)) {
      const diffs = b.map((r,i)=>value(r)-value(a[i]))
      const parity = [0,1].map(p=>median(diffs.filter((_,i)=>i%2===p)).toFixed(3))
      console.log(name,...[a,b].map(group=>median(group.map(value)).toFixed(3)),diffs.filter(d=>d<0).length,...parity)
    }
    for(const group of [a,b]) console.log('requests',group.map(r=>r.requests.length).join(','))
  }
}
