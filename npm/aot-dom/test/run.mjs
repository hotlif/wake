import { readdirSync } from 'node:fs'

const files = readdirSync(new URL('.', import.meta.url))
  .filter(name => name.endsWith('.test.mjs')).sort()
  .map(name => 'test/' + name)
if (!files.length) throw new Error('No AOT DOM behavior tests found')
process.argv.push(...files, '--environment', 'browser', '--serial')
await import('../../wake/test/run.mjs')
