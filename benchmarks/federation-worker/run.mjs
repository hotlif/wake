import {readFile, writeFile, cp, mkdtemp, rm, readdir} from 'node:fs/promises'
import {execFileSync, spawn} from 'node:child_process'
import {once} from 'node:events'
import {createServer} from 'node:http'
import {join,resolve} from 'node:path'
import {tmpdir,cpus} from 'node:os'
import {createHash} from 'node:crypto'
import {gzipSync} from 'node:zlib'
import assert from 'node:assert/strict'
const dir = import.meta.dirname
const repo = resolve(dir,'../..')
const cli = process.env.WAKE_CLI || join(repo,'target/debug/wake')
const browser = process.env.WAKE_SYSTEM_BROWSER_PATH || 'chromium'
const tmp = await mkdtemp(join(tmpdir(),'wake-isolation-'))
const hash = data => createHash('sha256').update(data).digest('hex')
const modes = ['scope','isolated']
const files = new Map(), entry = {}, sizes = {}
const trial = await readFile(join(dir,'trial.js'),'utf8')
const samples = []
const pairs = Number(process.env.PAIRS || 12)
const cache = process.env.CACHE === 'warm' ? 'warm' : 'cold'
const plan = []
for(let i=-1;i<pairs;i++) for(const n of i%2 ? [4,1] : [1,4]) {
  for(const mode of (i%2 ? [...modes].reverse() : modes)) plan.push({i,n,mode})
}
let child,server
try {
  for(const file of ['logic.js','scope.js','isolated.js','view.tsx','model.js']) await cp(join(dir,file),join(tmp,file))
  for(const file of ['dist','package.json']) await cp(join(repo,'npm/aot-dom',file),join(tmp,'node_modules/@crab-dev/aot-dom',file),{recursive:true})
  for(const mode of modes) {
    execFileSync(cli,['build',mode+'.js','--outdir',mode],{cwd:tmp})
    const html = await readFile(join(tmp,mode,'index.html'),'utf8')
    entry[mode] = html.match(/<script[^>]*src="([^"]+\.js)"/)[1]
    sizes[mode] = []
    for(const file of await readdir(join(tmp,mode),{recursive:true})) {
      if(!file.endsWith('.js')) continue
      const body = await readFile(join(tmp,mode,file))
      files.set('/'+mode+'/'+file,body)
      if (mode === 'isolated' && file.startsWith('logic.')) files.set('/'+file,body)
      sizes[mode].push({file,bytes:body.length,gzip:gzipSync(body,{level:6}).length,hash:hash(body)})
      if(mode==='scope') assert.doesNotMatch(body.toString(),/new Worker|MessageChannel/)
    }
  }
  console.log(sizes,entry)
  let current=0, requests=[]
  const done=Promise.withResolvers()
  server=createServer(async(req,res)=>{
    const url=new URL(req.url,'http://localhost')
    const path=url.pathname
    if(path==='/result') {
      let body=''
      for await(const block of req) body+=block
      const data=JSON.parse(body)
      if(data.error) { done.reject(Error(data.error)); return res.end() }
      const row={...plan[current],requests,...data}
      samples.push(row)
      console.log(row.i,row.n,row.mode,row.ready,row.heavy,row.delay)
      current++
      requests=[]
      if(current===plan.length) done.resolve()
      return res.end(current===plan.length?'end':'next')
    }
    if(path==='/') {
      const {mode,n}=plan[current]
      res.setHeader('Content-Type','text/html')
      res.setHeader('Cache-Control','no-store')
      return res.end(`<!doctype html><body><script type="module">${trial}
        const report = data => fetch('/result',{method:'POST',body:JSON.stringify(data)}).then(r=>r.text()).then(x=>{if(x==='next') location.href='/?round='+Math.random()})
        trial(${n},'/${mode}/${entry[mode].replace(/^\.?\//,'')}').then(report,e=>report({error:e.stack}))
      </script>`)
    }
    if(!files.has(path)) {console.error('404',path);return res.writeHead(404).end()}
    requests.push(path)
    res.writeHead(200,{'Content-Type':'text/javascript','Cache-Control':cache==='warm'?'public, max-age=3600, immutable':'no-store'}).end(files.get(path))
  })
  server.listen(0,'127.0.0.1')
  await once(server,'listening')
  child=spawn(browser,['--headless','--no-first-run','--disable-background-networking','--user-data-dir='+join(tmp,'profile'),'http://127.0.0.1:'+server.address().port],{stdio:'ignore'})
  child.on('error',done.reject)
  const timer=setTimeout(()=>done.reject(Error('timeout')),120000)
  try {await done.promise} finally {clearTimeout(timer)}
  for(let i=0;i<samples.length;i+=2) {
    assert.deepEqual(samples[i].values,samples[i+1].values)
    assert.ok(samples[i].values.flat().every(x=>/^-?\d+$/.test(x)))
  }
  await writeFile(join(dir,cache+'.json'),JSON.stringify({cache,cpu:cpus()[0].model,quota:await readFile('/sys/fs/cgroup/cpu.max','utf8'),cli:hash(await readFile(cli)),browser:execFileSync(browser,['--version'],{encoding:'utf8'}).trim(),sizes,samples},null,2))
} finally {
  server?.close()
  server?.closeAllConnections()
  if(child?.exitCode===null && child.kill()) await once(child,'exit')
  await rm(tmp,{recursive:true,force:true})
}
