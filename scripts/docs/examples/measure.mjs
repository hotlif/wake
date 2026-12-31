import { createHash } from 'node:crypto'
import { cpus, release, arch, platform } from 'node:os'
import { readdirSync, readFileSync } from 'node:fs'
import assert from 'node:assert/strict'
import { join } from 'node:path'
import { project, read, write, wake, launch, serve, dev, work } from './fixtures.mjs'

const browser = await launch()
const samples = []
const rounds = 7
const hash = input => createHash('sha256').update(input).digest('hex')
function digest(dir) {
  const files = readdirSync(dir, { recursive: true, withFileTypes: true })
    .filter(f => f.isFile() && !f.name.startsWith('.'))
    .map(f => join(f.parentPath, f.name)).sort()
  return hash(files.map(f => f.slice(dir.length) + ':' + hash(readFileSync(f))).join('\n'))
}
const build = (dir, ...args) => wake(dir, 'build', '--outdir', 'dist', ...args)
const file = 'npm/aot-dom/bench/js-framework-benchmark/app.tsx'
const source = read(file).replace("getElementById('main')", "getElementById('root')")
const config = '[html]\nentry = "src/entry.tsx"\n[aot_dom]\nenabled = true\n'
const meta = {
  date: new Date().toISOString(), platform: [platform(), release(), arch()],
  cpu: cpus()[0].model, node: process.version, chromium: browser.version(),
  versions: JSON.parse(read(join(work, 'package.json'))).dependencies,
  command: 'node scripts/docs/run-examples.mjs --measure', file,
  warmup: 1, rounds, unit: 'ms', hash: 'SHA-256', tableInput: hash(config + source),
}
try {
  const page = await browser.newPage({ serviceWorkers: 'block' })
  page.setDefaultTimeout(10000)
  const dir = project('table')
  write(dir, 'wake.config.toml', config)
  write(dir, 'src/entry.tsx', source)
  build(dir)
  meta.tableOutput = digest(dir + '/dist')
  await serve(dir + '/dist', async url => {
    await page.goto(url)
    await page.waitForSelector('#run')
    for (let i = 0; i <= rounds; i++) {
      samples.push(await page.evaluate(async () => {
        async function click(id) {
          const el = document.getElementById(id)
          const start = performance.now()
          el.click()
          await Promise.resolve()
          return performance.now() - start
        }
        const rows = document.querySelector('tbody').rows
        const create = await click('run')
        if (rows.length !== 1000) throw Error('create')
        const second = rows[1], last = rows[998]
        const update = await click('update')
        if (![...rows].every((r, n) => r.cells[1].textContent.endsWith(' !!!') === (n % 10 === 0))) throw Error('update')
        const swap = await click('swaprows')
        if (rows[998] !== second || rows[1] !== last) throw Error('swap')
        const clear = await click('clear')
        if (rows.length) throw Error('clear')
        return { create, update, swap, clear }
      }))
    }
  })
  const ids = Array.from({ length: 200 }, (_, i) => i)
  const leaf = n => 'export const v: number = ' + n
  const sum = 19900
  for (const [i, sample] of samples.entries()) {
    const app = project('build-' + i)
    write(app, 'wake.config.toml', '[html]\nentry="src/main.ts"')
    for (const n of ids) write(app, 'src/m' + n + '.ts', leaf(n))
    write(app, 'src/main.ts', ids.map(n => 'import { v as v' + n + ' } from "./m' + n + '"').join('\n') +
      '\ndocument.body.textContent = String(' + ids.map(n => 'v' + n).join('+') + ')')
    meta.initialInput = digest(app + '/src')
    for (const key of ['cold', 'cached']) {
      if (key === 'cached') write(app, 'src/m0.ts', leaf(1))
      const start = performance.now()
      build(app, '--cache')
      sample[key] = performance.now() - start
      sample[key + 'Output'] = digest(app + '/dist')
      await serve(app + '/dist', async url => {
        await page.goto(url)
        assert.equal(await page.innerText('body'), String(sum + Number(key === 'cached')))
      })
    }
    meta.changedInput = digest(app + '/src')
  }
  const app = join(work, 'build-0')
  await dev(app, async url => {
    await page.goto(url)
    await page.waitForFunction(expected => document.body.textContent === String(expected), sum + 1)
    for (const [i, sample] of samples.entries()) {
      const start = performance.now()
      write(app, 'src/m0.ts', leaf(i + 2))
      await page.waitForFunction(expected => document.body.textContent === String(expected), sum + i + 2)
      sample.dev = performance.now() - start
    }
  })
  const median = {}
  for (const key of Object.keys(samples[0]).filter(k => typeof samples[0][k] === 'number')) {
    median[key] = samples.slice(1).map(row => row[key]).sort((a, b) => a - b)[Math.floor(rounds / 2)]
  }
  console.log(JSON.stringify({ meta, median, warmup: samples[0], samples: samples.slice(1) }, null, 2))
} finally {
  await browser.close()
}
