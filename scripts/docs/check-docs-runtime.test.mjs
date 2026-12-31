import assert from 'node:assert/strict'
import { readdirSync, readFileSync } from 'node:fs'
import test from 'node:test'
import { hasReactRuntime } from './check-docs-runtime.mjs'

test('the interactive tour shows the actual Counter and preserves the two different state reads', () => {
  const read = file => readFileSync(new URL('../../docs/' + file, import.meta.url), 'utf8').replaceAll('\r\n', '\n')
  const home = read('start/tour.mdx')
  assert.doesNotMatch(home, /React/)
  const demo = home.split('<CompileDemo>')[1].split('</CompileDemo>')[0]
  const blocks = [...demo.matchAll(/^```(?:tsx|js) title="(.+?)"\n([\s\S]*?)\n```/gm)]
  assert.deepEqual(blocks.map(match => match[1]), ['Counter.tsx', 'Counter.js'])
  assert.equal(blocks[0][2], read('site/Counter.tsx').trimEnd())
  const output = blocks[1][2].split('\n')
  assert.match(output[2], /jsxs\("button"/)
  assert.match(output[3], /setCount\(count\(\) \+ 1\)/)
  assert.match(output[4], /children: \["点击次数：", count\]/)
})

test('docs allow benchmark labels, source examples and AOT reactivity', () => {
  assert.equal(hasReactRuntime("const example = \"import App from 'react'\""), false)
  assert.equal(hasReactRuntime("// Symbol.for('react.element')"), false)
  assert.equal(hasReactRuntime('const tool = { name: "React" }; import "./reactivity.mjs"'), false)
})

test('docs reject React imports and bundled runtime signatures', () => {
  for (const code of [
    'import React from "react"', "import('react-dom/client')", 'require("react/jsx-runtime")',
    'import "react/jsx-dev-runtime"', 'Symbol.for("react.element")',
    "Symbol.for('react.transitional.element')", 'Symbol.for("react.portal")',
  ]) assert.equal(hasReactRuntime(code), true, code)
})

test('site and Docs styles keep navigation and highlights free of left accent bars', () => {
  for (const directory of ['docs/site', 'crates/wake_docs/runtime']) {
    const root = new URL('../../' + directory + '/', import.meta.url)
    for (const file of readdirSync(root).filter(name => name.endsWith('.css'))) {
      const css = readFileSync(new URL(file, root), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '')
      const source = directory + '/' + file
      assert.doesNotMatch(css, /\bborder-(?:left|inline-start)(?:-width)?\s*:\s*(?!\s*(?:0|none)\s*[;}])/i, source)
      assert.doesNotMatch(css, /\binset\s+[1-9][\d.]*px\s+0(?:px)?\s+(?!0\s+[1-9])/i, source)
      assert.doesNotMatch(css, /(?:\.active|\[aria-current[^\]]*\])::before\s*\{[^}]*\bwidth:\s*[1-4]px\b/i, source)
    }
  }
})
