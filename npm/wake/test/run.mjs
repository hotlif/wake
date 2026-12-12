// Select the workspace binding before the CLI imports the public Node API.
import './select-built-native.mjs'

process.argv.splice(2, 0, 'test')
await import('../dist/bin/wake.mjs')
