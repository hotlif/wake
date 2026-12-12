import { fork } from 'node:child_process'
import { once } from 'node:events'
import { closeSync, mkdirSync, openSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { pathToFileURL } from 'node:url'

export function* blocks(entries, count, batchSize) {
  for (let block = 0, completed = 0; completed < count; block++) {
    const offset = entries.length > 2 ? Math.floor(block / 2) % entries.length : 0
    const order = [...entries.slice(offset), ...entries.slice(0, offset)]
    if (block % 2) order.reverse()
    const size = Math.min(batchSize, count - completed)
    yield { order, size }
    completed += size
  }
}

async function sample(webdriver, options, env, log, framework, benchmarkId, config) {
  const fd = openSync(log, 'a')
  let child
  try {
    child = fork(join(webdriver, 'dist/forkedBenchmarkRunnerPuppeteer.js'), {
      cwd: webdriver, env, stdio: ['ignore', fd, fd, 'ipc'],
    })
  } finally {
    closeSync(fd)
  }
  let reply
  child.on('message', message => { reply = message })
  const finished = once(child, 'close')
  child.send({ framework, benchmarkId, benchmarkOptions: options, config })
  const [code] = await finished
  if (code !== 0 || reply?.error || reply?.result?.length !== options.batchSize) {
    throw new Error('Upstream CPU worker failed for ' + framework.name + ' ' + benchmarkId
      + ' (' + (reply?.error ?? code) + '). See ' + log)
  }
  return reply
}

export async function runInterleaved({ webdriver, output, port, env, chrome, cases, platforms, count, batchSize }) {
  const load = name => import(pathToFileURL(join(webdriver, 'dist', name + '.js')).href)
  const { config, initializeFrameworks } = await load('common')
  const { BenchmarkType } = await load('benchmarksCommon')
  const { writeResults } = await load('writeResults')
  const resultsDirectory = join(output, 'upstream-results')
  mkdirSync(resultsDirectory)
  const options = {
    port, host: env.HOST, chromeBinaryPath: chrome, headless: true,
    allowThrottling: true, puppeteerSleep: 0, resultsDirectory,
  }
  const available = await initializeFrameworks(options, directory => platforms.includes(directory))
  const frameworks = platforms.map(platform => available.find(item => 'keyed/' + item.name === platform))
  if (frameworks.some(item => !item?.keyed)) throw new Error('Interleaving requires keyed framework metadata')

  const schedule = []
  const log = join(output, 'cpu.log')
  for (const benchmark of cases) {
    const results = new Map(frameworks.map(framework => [framework, []]))
    let index = 0
    for (const block of blocks(frameworks, count + benchmark.additionalNumberOfRuns, batchSize)) {
      const tracesDirectory = join(output, 'traces', benchmark.id, String(++index))
      mkdirSync(tracesDirectory, { recursive: true })
      const samples = []
      for (const framework of block.order) {
        console.log(benchmark.id, 'block', index, framework.name)
        const reply = await sample(webdriver, { ...options, tracesDirectory, batchSize: block.size },
          env, log, framework, benchmark.id, config)
        results.get(framework).push(...reply.result)
        samples.push({ framework: framework.name, values: reply.result, warnings: reply.warnings })
      }
      schedule.push({ case: benchmark.id, index, samples })
      writeFileSync(join(output, 'blocks.json'), JSON.stringify(schedule, null, 2) + '\n')
    }
    for (const [framework, samples] of results) {
      await writeResults(resultsDirectory, { framework, benchmark, results: samples, type: BenchmarkType.CPU })
    }
  }
  return resultsDirectory
}
