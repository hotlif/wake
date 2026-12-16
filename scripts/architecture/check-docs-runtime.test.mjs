import assert from 'node:assert/strict'
import test from 'node:test'
import { hasReactRuntime } from './check-docs-runtime.mjs'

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
