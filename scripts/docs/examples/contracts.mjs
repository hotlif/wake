import assert from 'node:assert/strict'
import { join } from 'node:path'
import { execFileSync } from 'node:child_process'
import ts from 'typescript'
import shell from 'shell-quote'
import { cli, work, write } from './fixtures.mjs'

// Parse literal arguments without evaluating examples as shell programs. In particular,
// never run the install, deployment, redirection or environment setup shown in prose.
export function commands(code) {
  return code.replace(/\\\r?\n/g, ' ').trim().split(/\r?\n/).map(line => shell.parse(line))
}

const validated = new Set()
export function checkShell(code) {
  execFileSync('bash', ['-n'], { input: code })
  let count = 0
  for (const line of commands(code)) {
    if (line[0] === 'npx') line.shift()
    if (line[0] === 'corepack' && line[1] === 'yarn') line.splice(0, 2)
    if (line[0] === 'WAKE_TRACE_SHAKING=src/entry.js') line.shift()
    if (line.shift() !== 'wake') continue
    // Usage synopsis with optional arguments, e.g. wake library build [PROJECT].
    if (line.some(arg => typeof arg === 'string' && arg.startsWith('['))) continue
    const redirect = line.findIndex(arg => arg.op === '>' || arg.op === '2>')
    if (redirect >= 0) line.splice(redirect)
    assert(line.every(arg => typeof arg === 'string') && !line.includes('--'), 'Unexpected shell operator')
    // clap checks unknown options and enum values before handling the trailing help flag.
    const key = JSON.stringify(line)
    if (!validated.has(key)) {
      execFileSync(cli, [...line, '--help'], { cwd: work, timeout: 10000, stdio: 'pipe' })
      validated.add(key)
    }
    count++
  }
  return count
}

// Supply only the dependencies assumed by excerpts. Keep the documented calls intact.
function context(block, first) {
  const { page, code, lang, name } = block
  switch (page) {
    case 'reference/node-api/build':
    case 'reference/node-api/docs':
      return !code.startsWith('import') ? first : ''
    case 'reference/node-api/dev-server':
      return code.startsWith('const server') ? 'import { startDevServer } from "@crab-dev/wake"' : ''
    case 'reference/node-api/federation':
      return lang === 'js' ? first : ''
    case 'reference/css-api':
      return 'import type { CSSInterpolation, ClassName, ClassValue, KeyframesName, CSSVar } from "@crab-dev/css"'
    case 'reference/federation-runtime':
      return `import type { FederationRuntime, FederationRemoteLock } from '@crab-dev/wake/federation'
        declare const runtime: FederationRuntime, lock: FederationRemoteLock`
    case 'app/aot-dom':
      return code.startsWith('useEffect(') ? `import { useEffect } from '@crab-dev/aot-dom'
        declare const roomId: string, connect: (id: string) => { close(): void }` : ''
    case 'app/live-reload':
      return lang === 'js' ? `type Data = { revision?: number }
        declare const module: { hot?: { data: Data, accept(): void, dispose(fn: (data: Data) => void): void } }` : ''
    case 'reference/test-api':
      return lang === 'tsx' ? 'declare function Login(): HTMLElement' : ''
    case 'testing/dom':
      return !name ? `import { waitFor } from '@crab-dev/wake/test/browser'
        import { expect } from '@crab-dev/wake/test'` : ''
    case 'styles/composition':
      return lang === 'ts' ? 'import { cx } from "@crab-dev/css"; declare const base: string' : ''
    case 'styles/local-styles':
      return lang === 'ts' ? 'import { css } from "@crab-dev/css"' : ''
    case 'integration/remote-isolated':
      if (lang === 'js') return `declare const locks: import('@crab-dev/federation').ComponentPolicy['locks']`
      return code.startsWith('const stop') ? `declare const link: HTMLAnchorElement, src: string
        declare const runtime: import('@crab-dev/federation').FederationComponents` : ''
    case 'integration/browser-preview':
      if (lang === 'js') return 'declare const self: ServiceWorkerGlobalScope'
      return `import type { BrowserBuildOptions } from '@crab-dev/wake/browser'
        declare const platformSharedIdentities: BrowserBuildOptions['hostShared']
        declare const platformSharedConfig: BrowserBuildOptions['federation']['shared']
        declare const files: Record<string, string>, signal: AbortSignal
        declare const registration: ServiceWorkerRegistration, previewElement: HTMLElement
        declare const hostFederationRuntime: import('@crab-dev/wake/federation').FederationRuntime
        declare function renderOffscreen(value: unknown): Promise<{ element: HTMLElement, unmount(): void }>
        ${code === first ? '' : first}`
    default: return ''
  }
}

export function checkTypes(blocks, failures) {
  const roots = new Map()
  const dir = join(work, 'contracts')
  function add(file, source, where = file) {
    assert(!roots.has(join(dir, file)), 'Duplicate source ' + file)
    write(dir, file, source)
    roots.set(join(dir, file), where)
  }
  const first = new Map()
  let checked = 0
  for (const b of blocks) {
    const { page, name, lang, code, where } = b
    if (page === 'start/tour' && name === 'Counter.js') continue // illustrative compiler output
    checked++
    if (!first.has(page)) first.set(page, code)
    const prefix = context(b, first.get(page))
    // A signature copied from a declaration file belongs in a .d.ts, never a program.
    let ext = lang
    if (lang === 'js' && /^(declare|type) /.test(prefix)) ext = 'ts'
    if (page === 'reference/docs-ui' && lang === 'ts') ext = 'd.ts'
    const path = /\.[cm]?[jt]sx?$/.test(name) ? name : 'example-' + where.split(':').at(-1) + '.' + ext
    const body = path.endsWith('.d.ts') ? code : code + '\nexport {}\n'
    add(page + '/' + path, prefix + '\n' + body, where)
  }
  if (!roots.size) return
  // Project files supplied by other pages or by the reader.
  const source = (page, name) => blocks.find(b => b.page === page && b.name === name)?.code
  for (const page of ['testing/dom', 'testing/environments', 'testing/overview']) {
    if (first.has(page)) add(page + '/src/Counter.tsx', source('app/project-structure', 'src/Counter.tsx'))
  }
  for (const page of ['app/modules', 'app/performance']) {
    if (first.has(page)) add(page + '/report.ts', source('app/performance', 'src/report.ts'))
  }
  if (first.has('app/modules')) add('app/modules/Counter.tsx', source('app/project-structure', 'src/Counter.tsx'))
  if (first.has('styles/global-styles')) add('styles/global-styles/global-styles.ts', source('styles/global-styles', 'src/global-styles.ts'))
  if (first.has('reference/configuration/project')) {
    for (const [name, value] of Object.entries({ Button: 'function Button(props:{label:string}): HTMLElement',
      user: 'interface User { name: string }', types: 'interface User {}', init: 'interface Settings {}',
      theme: 'interface Theme {}', accounts: 'interface User {}', orders: 'interface User {}' })) {
      add('reference/configuration/project/' + name + '.d.ts', 'export ' + value)
    }
  }
  add('ambient.d.ts', `declare module '*.css' {}
    declare module '*wake-components.lock.json' {
      const locks: Record<string, import('@crab-dev/federation').ComponentApproval>
      export default locks
    }
    declare module '*/local/host.mjs' {
      const host: import('@crab-dev/federation').ComponentPolicy['host']
      export default host
    }
    declare module '@@@/pages' {
      const pages: { frontmatter: { path: string } | null, component(): Promise<unknown> }[]
      export default pages
    }
    declare module '@@/src/pages/Login.page.tsx' {}`)
  const program = ts.createProgram([...roots.keys()], {
    noEmit: true, strict: true, allowJs: true, checkJs: true,
    module: ts.ModuleKind.ESNext, moduleResolution: ts.ModuleResolutionKind.Bundler,
    target: ts.ScriptTarget.ES2022, lib: ['lib.es2023.d.ts', 'lib.dom.d.ts', 'lib.dom.iterable.d.ts', 'lib.webworker.d.ts'],
    verbatimModuleSyntax: true, noUncheckedSideEffectImports: true, allowImportingTsExtensions: true,
    jsx: ts.JsxEmit.Preserve, jsxImportSource: '@crab-dev/aot-dom',
    types: ['node'], typeRoots: [join(work, 'node_modules/@types')],
    paths: {
      '@/Message': [join(dir, 'app/aot-dom-typescript/src/Message.tsx')],
      'catalog/greeting': [join(dir, 'integration/federation/remote/src/greeting.ts')],
      'catalog/Button': [join(dir, 'integration/remote-aot-dom/remote/src/Button.tsx')],
    },
  })
  // Include authored declarations, but do not lint third-party .d.ts internals.
  const diagnostics = [...program.getOptionsDiagnostics(), ...program.getGlobalDiagnostics()]
  for (const file of roots.keys()) {
    const source = program.getSourceFile(file)
    assert(source, file)
    diagnostics.push(...program.getSyntacticDiagnostics(source), ...program.getSemanticDiagnostics(source))
  }
  for (const d of diagnostics) {
    const file = d.file?.fileName
    failures.push((roots.get(file) ?? file ?? 'compiler') + ' TS' + d.code + ' ' + ts.flattenDiagnosticMessageText(d.messageText, ' '))
  }
  console.log('Checked', checked, 'JS/TS blocks including declaration and contextual examples')
}
