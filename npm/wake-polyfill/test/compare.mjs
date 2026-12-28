// Run separately from the fast unit suite. Each side has a fresh JS realm
// and module cache so earlier entries cannot install the method under test.
import { Worker, isMainThread, parentPort, workerData } from 'node:worker_threads'
import { createRequire } from 'node:module'
import { readdir } from 'node:fs/promises'
import assert from 'node:assert/strict'

const require = createRequire(import.meta.url)
const probes = {
  'es.promise.all-settled': [Promise,'allSettled',()=>Promise.allSettled([1,Promise.reject(2)])],
  'es.string.replace-all': [String.prototype,'replaceAll',()=>'aba'.replaceAll('a','b')],
  'es.object.has-own': [Object,'hasOwn',()=>Object.hasOwn(Object.create({x:1}),'x')],
  'es.array.to-sorted': [Array.prototype,'toSorted',()=>[2,1].toSorted()],
  'es.object.group-by': [Object,'groupBy',()=>Object.groupBy([1,2,3],n=>n%2)],
  'es.regexp.escape': [RegExp,'escape',()=>RegExp.escape('ab+c')],
  'es.iterator.take': [Iterator.prototype,'take',()=>Iterator.from([1,2,3]).take(2).toArray()],
  'es.set.union.v2': [Set.prototype,'union',()=>[...new Set([1,2]).union(new Set([2,3]))]],
  'es.uint8-array.to-hex': [Uint8Array.prototype,'toHex',()=>new Uint8Array([0,15,255]).toHex()],
  'es.map.get-or-insert': [Map.prototype,'getOrInsert',()=>new Map([['x',1]]).getOrInsert('x',2)],
  'es.math.sum-precise': [Math,'sumPrecise',()=>Math.sumPrecise([1e20,1,-1e20])],
  'es.promise.with-resolvers': [Promise,'withResolvers',()=>{
    const {promise,resolve}=Promise.withResolvers()
    resolve(42)
    return promise
  }],
  'es.array.from-async': [Array,'fromAsync',()=>Array.fromAsync([Promise.resolve(4)])],
}
// Compare observable property shapes without invoking getters or serializing functions.
function shapes() {
  const rows = []
  for (const owner of ['Object','Array','String','Number','Date','Symbol','RegExp','Function',
    'Promise','Map','Set','WeakMap','WeakSet','Iterator','Error','AggregateError','JSON',
    'Math','Reflect','ArrayBuffer','DataView','Uint8Array','DisposableStack','AsyncDisposableStack',
    'SuppressedError', 'Int8Array','Uint8ClampedArray','Int16Array','Uint16Array','Int32Array',
    'Uint32Array','Float32Array','Float64Array']) {
    const ctor = globalThis[owner]
    for (const [suffix, obj] of [['',ctor],['.prototype',ctor?.prototype]]) {
      if (!obj) continue
      for (const key of Reflect.ownKeys(obj)) {
        const d = Object.getOwnPropertyDescriptor(obj,key)
        rows.push([owner+suffix,String(key),d.enumerable,d.configurable,d.writable,
          typeof d.get,typeof d.set,typeof d.value,typeof d.value==='function' ? d.value.length : null])
      }
    }
  }
  return rows
}
if (!isMainThread) {
  const { name, direct } = workerData
  const probe = probes[name]
  if (probe) delete probe[0][probe[1]]
  const before = new Set(Object.keys(require.cache))
  if (direct) require('core-js/modules/' + name + '.js')
  else await import('@crab-dev/wake-polyfill/' + name)
  const loaded = Object.keys(require.cache).filter(p=>!before.has(p) && /core-js[/\\]modules[/\\]/.test(p)).map(p=>p.split(/[/\\]/).pop()).sort()
  const descriptor = probe && Object.getOwnPropertyDescriptor(probe[0],probe[1])
  const result = probe ? await probe[2]() : null
  parentPort.postMessage({ loaded, shapes: shapes(), result, enumerable: descriptor?.enumerable })
} else {
  const run = (name,direct)=>new Promise((resolve,reject)=>{
    const worker=new Worker(new URL(import.meta.url), {workerData:{name,direct}})
    worker.once('message',resolve)
    worker.once('error',reject)
    worker.once('exit',code=>{if(code)reject(new Error(name+' exit '+code))})
  })
  const files = (await readdir(new URL('../modules/', import.meta.url))).sort()
  assert.equal(files.length,109)
  for (const file of files) {
    const name=file.slice(0,-3)
    const [actual,expected]=await Promise.all([run(name,false),run(name,true)])
    assert.ok(actual.loaded.includes(file),name)
    assert.deepEqual(actual,expected,name)
    console.log(name,actual.loaded.length,JSON.stringify(actual.result))
  }
}
