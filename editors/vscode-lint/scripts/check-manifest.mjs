import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
const manifest = JSON.parse(await readFile(new URL('../package.json', import.meta.url), 'utf8'))
const workspace = JSON.parse(await readFile(new URL('../../../package.json', import.meta.url), 'utf8'))
if (manifest.name !== 'wake-lint' || manifest.main !== './dist/extension.js') throw new Error('invalid Wake lint extension manifest')
assert.deepEqual(manifest.activationEvents.filter(event => event.startsWith('onLanguage:')), [
  'onLanguage:javascript',
  'onLanguage:typescript',
])
const source = await readFile(new URL('../src/extension.ts', import.meta.url), 'utf8')
assert.deepEqual([...source.matchAll(/\{ scheme: 'file', language: '([^']+)' \}/g)]
  .map(([, language]) => language), ['javascript', 'typescript'])
if (manifest.version !== workspace.version) throw new Error('Wake lint extension version must match the workspace')
if (manifest.contributes?.configuration?.properties?.['wakeLint.serverPath']?.type !== 'string') {
  throw new Error('wakeLint.serverPath must be a string setting')
}
if (manifest.dependencies?.['vscode-languageclient'] !== '12.0.0') {
  throw new Error('Wake lint extension must pin vscode-languageclient')
}
console.log('wake-lint extension manifest ok')
