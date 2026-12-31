import { readdirSync } from 'node:fs'
import { join } from 'node:path'
import assert from 'node:assert/strict'
import ts from 'typescript'
import { parse as toml } from 'smol-toml'
import { parse as yaml } from 'yaml'
import { read, write } from './fixtures.mjs'
import { checkTypes, checkShell } from './contracts.mjs'

const blocks = []
const covered = new Set()
const fileTitle = /^.+\.\w+$/
const script = b => ['js', 'ts', 'tsx'].includes(b.lang)
for (const file of readdirSync('docs', { recursive: true }).filter(f => f.endsWith('.mdx'))) {
  const page = file.slice(0, -4)
  const lines = read(join('docs', file)).split(/\r?\n/)
  for (let i = 0; i < lines.length; i++) {
    const match = /^ {0,3}(`{3,}|~{3,})(\w*)(.*)$/.exec(lines[i])
    if (!match) continue
    const [, fence, lang, meta] = match
    const start = ++i
    while (i < lines.length && lines[i].trim() !== fence) i++
    const where = file + ':' + start
    assert(i < lines.length, 'Unclosed fence at ' + where)
    const code = lines.slice(start, i).join('\n') + '\n'
    const name = /title=["']([^"']+)["']/.exec(meta)?.[1]
    blocks.push({ page, lang, code, name, where })
  }
}

export function validate(entries = blocks) {
  let cliCommands = 0
  const failures = []
  const contracts = []
  for (const entry of entries) {
    const { lang, code, where } = entry
    try {
      switch (lang) {
        case 'js': case 'ts': case 'tsx': {
          const file = ts.createSourceFile('sample.' + lang, code, ts.ScriptTarget.Latest)
          contracts.push(entry)
          for (const diagnostic of file.parseDiagnostics)
            failures.push(where + ' ' + ts.flattenDiagnosticMessageText(diagnostic.messageText, ' '))
          break
        }
        case 'json': JSON.parse(code); break
        case 'toml': toml(code); break
        case 'yaml': yaml(code); break
        case 'sh': case 'bash': cliCommands += checkShell(code); break
        case 'mdx': case 'html': case 'css': case 'text': case 'powershell': break
        default: throw Error('Unclassified language: ' + lang)
      }
    } catch (err) {
      failures.push(where + ' ' + err.message)
    }
  }
  checkTypes(contracts, failures)
  console.log('Validated', cliCommands, 'Wake commands against the installed CLI')
  assert(!failures.length, failures.join('\n'))
  console.log('Inventoried', blocks.length, 'fences across', new Set(blocks.map(b => b.page)).size, 'pages')
}

export function sample(page, name) {
  const matches = blocks.filter(b => b.page === page && b.name === name)
  assert.equal(matches.length, 1, page + ': ' + name)
  covered.add(matches[0])
  return matches[0].code
}

// Only materialize the files used by each tutorial. A new file must be connected to a
// fixture or explicitly read with sample(). Merely sharing a page is not coverage.
const projects = {
  'testing/first-test': ['src/add.ts', 'src/add.test.ts'],
  'testing/ci': ['wake.config.toml'],
  'reference/node-api/test': ['tools/test.mjs', 'tools/test-context.mjs'],
  'reference/cli/library': ['src/bin/tool.ts', 'wake.library.json'],
  'start/next-steps': ['main.ts'],
  'start/how-it-works': ['wake.config.toml', 'src/main.ts'],
  'start/create-aot-dom-app': ['wake.config.toml', 'tsconfig.json', 'src/entry.tsx', 'src/style.css', 'src/assets.d.ts'],
  'start/existing-project': ['wake.config.toml'],
  'reference/configuration/project': ['wake.config.toml', 'src/main.js'],
  'app/aot-dom-api': ['src/entry.tsx', 'src/Rows.tsx'],
  'app/aot-dom-typescript': ['tsconfig.json', 'src/Message.tsx'],
  'app/assets': ['src/Logo.tsx', 'src/assets.d.ts', 'src/editor.ts'],
  'app/browser-cache': ['src/main.ts', 'src/report.ts'],
  'app/library': ['src/index.ts'],
  'app/performance': ['src/report.ts'],
  'app/project-structure': ['src/Counter.tsx', 'src/entry.tsx'],
  'testing/dom': ['src/Counter.browser.test.tsx'],
  'styles/dynamic-values': ['meter.tsx'],
  'styles/local-styles': ['card.tsx'],
  'styles/global-styles': ['src/global-styles.ts'],
  'styles/static-boundary': ['src/StaticCard.tsx'],
  'integration/build-pipeline': ['tools/verify.mjs', 'tools/rebuild.mjs'],
  'integration/node-api': ['tools/build.mjs'],
  'integration/remote-isolated': ['wake.config.toml', 'components.json', 'src/card.ts', 'host/src/card.ts'],
  'wake-docs/create-site': ['wake.config.toml', 'docs/navigation.toml', 'docs/index.mdx'],
  'wake-docs/demos': ['docs/examples/counter.demo.tsx'],
  'wake-docs/pages-and-navigation': ['docs/navigation.toml'],
  'wake-docs/theming': ['site/theme.css'],
  'wake-docs/ui': ['site/ui.css'],
  'wake-docs/preview': ['site/preview.tsx', 'site/preview.css'],
  'wake-docs/ui-content': ['site/api-table.tsx', 'site/code.tsx', 'site/demo.tsx', 'site/states.tsx'],
  'wake-docs/ui-layout': ['site/shell.tsx', 'site/shell.css'],
  'wake-docs/ui-navigation': ['site/navigation.tsx', 'site/dialogs.tsx'],
  'wake-docs/props-api': ['src/notice.tsx'],
}

export function files(dir, ...pages) {
  for (const page of pages) {
    for (const name of projects[page]) write(dir, name, sample(page, name))
  }
}
// A new untitled script must not silently join a scenario that only uses its first block.
export function snippets(page, lang, expected = 1) {
  const parts = blocks.filter(b => b.page === page && b.lang === lang && !(script(b) && fileTitle.test(b.name)))
  if (['js', 'ts', 'tsx'].includes(lang)) {
    assert.equal(parts.length, expected, page + ': unexpected number of ' + lang + ' excerpts')
    for (const part of parts) covered.add(part)
  }
  return parts.map(b => b.code)
}
export function sections(page, name, count) {
  const parts = blocks.filter(b => b.page === page && b.name === name)
  assert.equal(parts.length, count, page + ': ' + name)
  for (const part of parts) covered.add(part)
  return parts.map(b => b.code)
}

export function testFiles() {
  const tests = blocks.filter(b => /\.test\.tsx?$/.test(b.name))
  for (const test of tests) covered.add(test)
  return tests
}

// These two documents show compiler output and GitHub workflow syntax, not app entry points.
const illustrations = new Set(['start/tour:Counter.js', 'app/ci:.github/workflows/check.yml'])
// These examples describe declarations, generated modules or caller-provided host services.
// Keep the list bounded: adding another script to the same page still requires a decision.
const contextual = new Map([
  ['integration/browser-preview', 3],
  ['integration/remote-isolated', 3],
  ['reference/configuration/federation', 1],
  ['reference/configuration/project', 5],
  ['reference/federation-runtime', 2],
  ['reference/css-api', 2],
  ['reference/docs-ui', 1],
])

export function verifyCoverage(entries = blocks) {
  const titled = entries.filter(b => fileTitle.test(b.name))
  const illustrated = titled.filter(b => illustrations.has(b.page + ':' + b.name))
  const missing = titled.filter(b => !covered.has(b) && !illustrated.includes(b))
  const excerpts = entries.filter(b => script(b) && !fileTitle.test(b.name) && !covered.has(b))
  for (const b of excerpts) {
    if (!contextual.has(b.page)) missing.push(b)
  }
  assert(!missing.length, 'Add a runnable fixture for:\n' + missing.map(b => b.where + ' ' + (b.name ?? b.lang)).join('\n'))
  for (const [page, count] of contextual) {
    assert.equal(excerpts.filter(b => b.page === page).length, count, page + ': review contextual scripts')
  }
  console.log(titled.length - illustrated.length, 'file examples linked to scenarios,', illustrated.length,
    'syntax-only illustrations,', excerpts.length, 'contextual scripts checked by type only')
}
