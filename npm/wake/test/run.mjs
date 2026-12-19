// Keep Node API fixtures on the binding produced by this workspace.
import './select-built-native.mjs'

process.argv.splice(2, 0, 'test')
await import('../dist/bin/wake.mjs')
