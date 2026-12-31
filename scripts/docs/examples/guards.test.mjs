import assert from 'node:assert/strict'
import { test } from 'node:test'
import { validate, verifyCoverage } from './blocks.mjs'

const example = (lang, code, name) => ({ page: 'negative', where: 'negative.mdx:10', lang, code, name })

test('a valid import cannot hide a bad call, even in an untitled block', () => {
  const bad = 'import { build } from "@crab-dev/wake"; await build({ outdir: 123 })'
  assert.throws(() => validate([example('ts', bad)]), /negative.mdx:10.*TS2322/)
})

test('valid shell syntax cannot hide a bad CLI option value', () => {
  for (const environment of ['node', 'dom']) {
    assert.throws(() => validate([example('bash', 'npx wake test --environment ' + environment)]),
      new RegExp("negative.mdx:10.*invalid value '" + environment + "'", 's'))
  }
})

test('untested Unicode file titles fail the coverage gate', () => {
  assert.throws(() => verifyCoverage([example('ts', 'export {}', 'src/示例.ts')]), /src\/示例.ts/)
})

test('an untitled executable example needs a scenario as well as a type check', () => {
  assert.throws(() => verifyCoverage([example('js', 'console.log(42)')]), /negative.mdx:10/)
})
