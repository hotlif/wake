// Observe live closure tables in a separate debugger session after the timing
// runs. No debug globals, counters or alternate bytes are shipped in the app.
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { navigate, click } from './observe.mjs'
import { paths } from './metrics.mjs'

async function observeTables(tab, host, release, strategy) {
  const candidate = strategy === 'candidate'
  const file = release.inventory.find((f) => f.kind === (candidate ? 'runtime' : 'entry'))
  const code = readFileSync(join(release.root, file.url.slice(1)), 'utf8')
  const lineNumber = code
    .split('\n')
    .findIndex((line) => line.includes(candidate ? 'var hit = instances[id]' : 'var hit = cache[id]'))
  assert.ok(lineNumber >= 0, 'unrecognised require implementation')
  await tab.call('Debugger.enable')
  const { breakpointId } = await tab.call('Debugger.setBreakpointByUrl', {
    url: host.origin + file.url,
    lineNumber,
    condition: candidate
      ? '(globalThis.__probe=()=>[Object.keys(instances).length,Object.values(resources).map(r=>r.promise).filter(Boolean)],false)'
      : '(globalThis.__probe=()=>[Object.keys(cache).length,[...Object.values(chunkPromises),...Object.values(stylePromises)]],false)',
  })
  await tab.evaluate("nav('orders')")
  await tab.call('Debugger.removeBreakpoint', { breakpointId })
  await tab.call('Debugger.disable')
  assert.equal(
    await tab.evaluate('typeof __probe'),
    'function',
    'inspector could not capture the live tables',
  )
}

export async function stress(browser, host, release, strategy) {
  return browser.isolated(async (create) => {
    const tab = await create()
    try {
      host.reset(release.files, 'orders')
      await navigate(tab, host, paths.orders, 'A')
      await click(tab, 'dialog', 'A')
      const target = release.inventory.find((f) => f.modules?.some((m) => m.source === 'src/excel.js')).url
      host.fail = target
      assert.equal(
        await tab.evaluate("document.querySelector('#confirm').click();task.then(()=>false,()=>true)"),
        true,
      )
      await click(tab, 'excel', 'A')
      assert.deepEqual(
        host.sent.filter((x) => x.url === target).map((x) => x.status),
        [503, 200],
      )
      await observeTables(tab, host, release, strategy)
      const cycle = `(async()=>{
        for(const name of ['home','reports','orders'])await nav(name)
        for(const id of ['open','confirm','close','pair','panel','nested']){
          document.getElementById(id).click()
          await task
        }
        return document.querySelector('section').innerText
      })()`
      const series = []
      let warmed
      for (let i = 0; i <= 30; i++) {
        assert.equal(await tab.evaluate(cycle), 'Details')
        if (![0, 10, 30].includes(i)) continue
        warmed ??= host.sent.length
        assert.equal(host.sent.length, warmed, 'repeated action caused network traffic')
        await tab.call('HeapProfiler.collectGarbage')
        const { usedSize: heap } = await tab.call('Runtime.getHeapUsage')
        const counters = await tab.evaluate(`(async()=>{
          const [instances,items]=__probe(), pending={}
          const states=await Promise.all(items.map(p=>Promise.race([p,Promise.resolve(pending)]).catch(()=>null)))
          const styles=Array.from(document.querySelectorAll('link[rel=stylesheet]'),n=>n.href)
          return {instances,retained:items.length,pending:states.filter(s=>s===pending).length,
            sheets:styles.length,duplicates:styles.length-new Set(styles).size,
            recovered:effects.excel===1&&effects.virtual===1}
        })()`)
        series.push({ strategy, cycles: i, heap, ...counters, pending: counters.pending + host.pending })
      }
      return series
    } finally {
      await tab.close()
    }
  })
}
