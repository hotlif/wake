import { execFileSync } from 'node:child_process'
import { appendFileSync, readFileSync } from 'node:fs'
import { relative, dirname } from 'node:path'

const all = ['js', 'native', 'wasm', 'browser', 'rust', 'lint', 'architecture', 'docs', 'css',
  'types', 'test262', 'miri', 'loom', 'bench', 'syntax', 'performance', 'full']
const v8 = ['wake_ecma_vm', 'wake_js_runtime', 'wake_test', 'wake_test_host']
const read = path => JSON.parse(readFileSync(path, 'utf8'))

export function changedPaths(base, head) {
  // Compare trees, including both sides of renames. No API pagination or path filter limits.
  return execFileSync('git', ['diff', '--no-renames', '--name-only', '-z', base, head, '--'],
    { encoding: 'utf8', maxBuffer: 16 << 20 }).split('\0').filter(Boolean)
}

export function affected(graph, roots) {
  const result = new Set(roots)
  for (const name of result) {
    for (const [consumer, deps] of graph) if (deps.includes(name)) result.add(consumer)
  }
  return result
}

function cargoGraph() {
  const { packages } = JSON.parse(execFileSync('cargo',
    ['metadata', '--no-deps', '--locked', '--offline', '--format-version=1'],
    { encoding: 'utf8', maxBuffer: 16 << 20 }))
  const graph = new Map()
  for (const pkg of packages) {
    if (!/^wake_[a-z0-9_]+$/.test(pkg.name)) throw Error('unknown Cargo package')
    graph.set(pkg.name, pkg.dependencies.filter(d => d.path).map(d => d.name))
  }
  return { graph, directories: new Map(packages.map(pkg =>
    [relative(process.cwd(), dirname(pkg.manifest_path)).replaceAll('\\', '/'), pkg.name])) }
}

function yarnGraph() {
  const graph = new Map(), directories = new Map()
  for (const pattern of read('package.json').workspaces) {
    const folders = pattern === 'npm/*'
      ? execFileSync('git', ['ls-files', '-z', ':(glob)npm/*/package.json'], { encoding: 'utf8' })
        .split('\0').filter(Boolean).map(dirname)
      : [pattern]
    for (const folder of folders) {
      const pkg = read(folder + '/package.json')
      directories.set(folder, pkg.name)
      graph.set(pkg.name, Object.keys({ ...pkg.dependencies, ...pkg.devDependencies,
        ...pkg.peerDependencies, ...pkg.optionalDependencies }))
    }
  }
  return { graph, directories }
}

function nativeMatrix(linuxOnly = false) {
  const include = [{ os: 'ubuntu-latest', target: 'x86_64-unknown-linux-gnu',
    platform: 'linux-x64-gnu', package_dir: 'wake-linux-x64-gnu' }]
  if (!linuxOnly) include.push({ os: 'windows-latest', target: 'x86_64-pc-windows-msvc',
    platform: 'win32-x64-msvc', package_dir: 'wake-win32-x64-msvc' })
  return { include }
}

function matrix(crates, linuxOnly = false) {
  const flags = names => names.map(name => '-p ' + name).join(' ')
  const windows = { os: 'windows-latest', target: 'x86_64-pc-windows-msvc' }
  const include = [{ os: 'ubuntu-latest', target: 'x86_64-unknown-linux-gnu',
    packages: crates ? flags(crates) : '--workspace' }]
  if (linuxOnly) return { include }
  const regular = crates ? flags(crates.filter(name => !v8.includes(name)))
    : '--workspace ' + v8.map(name => '--exclude ' + name).join(' ')
  const host = flags(crates ? crates.filter(name => v8.includes(name)) : v8)
  if (regular) include.push({ ...windows, packages: regular })
  if (host) include.push({ ...windows, packages: host, v8: true })
  return { include }
}

function complete(reason) {
  return { jobs: all, tests: matrix(), native: nativeMatrix(), packages: [], reason }
}

export function plan(paths, { full = false } = {}) {
  if (full || !paths.length) return complete('Full run or empty diff')
  const jobs = new Set(), sources = [], tests = [], workspaces = []
  const add = (...names) => names.forEach(name => jobs.add(name))
  for (const path of paths) {
    if (/^(README\.md|AGENTS\.md|engineering\/.+\.md|fixtures\/README\.md)$/.test(path)) {
      add('content')
      if (path.startsWith('engineering/decisions/')) add('architecture')
    } else if (/^(docs|public)\//.test(path)) {
      add('docs')
      if (path.startsWith('docs/site/')) add('architecture')
    } else if (path === 'scripts/conformance/check-typescript-checker.mjs' ||
        path.startsWith('conformance/typescript-checker/')) {
      add('native', 'types')
    } else if (/^scripts\/performance\/[^/]+\.test\.mjs$/.test(path)) {
      add('perf-tests')
    } else if (/^crates\/wake_\w+\/(src|tests|examples|benches)\/.+\.rs$/.test(path)) {
      const [, name, section] = path.split('/')
      const testOnly = section === 'tests' || /\/src\/tests[./]/.test(path)
      if (testOnly) tests.push(name)
      else sources.push(name)
      // These suites use #[ignore] and only execute with a real browser.
      if (testOnly && ['wake_test', 'wake_test_browser', 'wake_browser', 'wake_cli', 'wake_app'].includes(name)) {
        add('browser')
      }
      if (section === 'benches') add('bench', 'performance')
      if (name.startsWith('wake_ecma_')) add('syntax')
    } else if (/^npm\/aot-dom\/test\/[^/]+\.(test\.mjs|tsx)$/.test(path)) {
      add('dom-tests', 'css')
    } else if (/^npm\/[^/]+\/(src|types|test|bench|modules)\//.test(path)) {
      workspaces.push(path)
    } else {
      return complete('Unclassified change')
    }
  }

  let crates, packages = []
  if (sources.length || tests.length) {
    const { graph, directories } = cargoGraph()
    if ([...sources, ...tests].some(name => directories.get('crates/' + name) !== name)) {
      return complete('Unknown crate')
    }
    const impacted = affected(graph, sources)
    crates = [...new Set([...impacted, ...tests])].sort()
    add('rust', 'architecture')
    if (crates.includes('wake_dataflow_engine')) add('loom', 'miri')
    if (crates.includes('wake_ecma_ast')) add('miri')
    if (sources.length) {
      // CLI fixtures, bundled runtimes and generated inputs are not all Cargo edges.
      if (['wake_bundler', 'wake_compiler', 'wake_compiler_core', 'wake_common',
        'wake_dataflow_engine', 'wake_resolver', 'wake_ecma_parser'].some(n => impacted.has(n))) {
        const result = complete('Shared compiler or runtime dependency')
        result.jobs = all.filter(job => !['miri', 'loom'].includes(job) || jobs.has(job))
        return result
      }
      if (impacted.has('wake_node') || impacted.has('wake_cli') || impacted.has('wake_launcher')) {
        add('native', 'browser', 'performance', 'bench', 'types', 'docs', 'css')
      }
      if (impacted.has('wake_browser') || crates.some(n => n.startsWith('wake_test'))) add('browser')
      if (impacted.has('wake_lint_lsp') || impacted.has('wake_app')) add('lint')
      if (impacted.has('wake_ecma_vm') || impacted.has('wake_js_runtime')) add('test262')
      if (crates.some(n => n.startsWith('wake_css'))) add('css')
      if (impacted.has('wake_docs')) add('docs')
    }
  }

  if (workspaces.length) {
    const { graph, directories } = yarnGraph()
    const roots = workspaces.map(path => directories.get(path.split('/').slice(0, 2).join('/')))
    if (roots.some(name => !['@crab-dev/aot-dom', '@crab-dev/css', '@crab-dev/wake-polyfill',
      '@crab-dev/wake-lint-sdk'].includes(name))) return complete('Shared or unknown workspace')
    packages = [...affected(graph, roots)].sort()
    if (packages.includes('@crab-dev/wake')) {
      add('browser', 'types', 'docs', 'css', 'architecture')
      if (workspaces.every(path => /^npm\/(aot-dom|css)\/src\//.test(path))) add('runtime', 'dom-tests')
      else add('native')
    }
    if (roots.includes('@crab-dev/wake-polyfill')) add('polyfill', 'native', 'browser')
    if (roots.includes('@crab-dev/wake-lint-sdk')) add('lint', 'native')
  }
  if (jobs.has('bench')) jobs.delete('perf-tests')
  if (jobs.has('performance')) add('native')
  if (jobs.has('native') || jobs.has('browser')) add('wasm')
  if (jobs.has('native')) jobs.delete('dom-tests')
  if ([...jobs].some(j => !['content', 'perf-tests'].includes(j))) add('js')
  if (jobs.has('docs')) jobs.delete('content')
  const checkerOnly = paths.every(path => path === 'scripts/conformance/check-typescript-checker.mjs' ||
    path.startsWith('conformance/typescript-checker/'))
  // Keep both runners for filesystem, process, runtime and other platform-sensitive suites.
  const portableTests = tests.length > 0 && !sources.length &&
    tests.every(name => ['wake_css_language', 'wake_css', 'wake_ecma_ast', 'wake_ecma_parser'].includes(name)) &&
    !paths.some(path => /windows|win32|msvc|platform|native|path|file_system/i.test(path))
  return { jobs: [...jobs].sort(), packages, tests: matrix(crates, portableTests),
    native: nativeMatrix(checkerOnly), reason: 'Changed paths: ' + paths.length }
}

function select(args) {
  if (args[0] === '--paths') return plan(args.slice(1))
  if (args[0] === '--diff') return plan(changedPaths(args[1], args[2]))
  const event = read(process.env.GITHUB_EVENT_PATH)
  if (args.includes('--scope-push') && process.env.GITHUB_EVENT_NAME === 'push') {
    const previous = execFileSync('git', ['rev-parse', 'HEAD^1'], { encoding: 'utf8' }).trim()
    if (previous !== event.before) return complete('Multi-commit or rewritten push')
    return plan(changedPaths('HEAD^1', 'HEAD'))
  }
  if (process.env.GITHUB_EVENT_NAME !== 'pull_request' || /\[full ci\]/i.test(event.pull_request.title)) {
    return complete('Non-PR or explicit full CI')
  }
  const parents = execFileSync('git', ['rev-list', '--parents', '-1', 'HEAD'], { encoding: 'utf8' }).trim().split(' ')
  if (parents.length !== 3 || parents[1] !== event.pull_request.base.sha ||
      parents[2] !== event.pull_request.head.sha) return complete('Unverified merge parents')
  const paths = changedPaths('HEAD^1', 'HEAD')
  const selection = plan(paths)
  if (!paths.length || selection.jobs.every(job => ['content', 'perf-tests'].includes(job))) return selection
  return { ...selection, jobs: ['fast', 'js'], reason: 'Fast PR checks. Use [full ci] for the full matrix.' }
}

if (import.meta.main) {
  let result
  try {
    result = select(process.argv.slice(2))
  } catch (error) {
    console.warn('Impact analysis unavailable:', error.message)
    result = complete('Analysis failed')
  }
  console.log(JSON.stringify(result, null, 2))
  if (process.env.GITHUB_OUTPUT) {
    for (const key of ['jobs', 'tests', 'native']) appendFileSync(process.env.GITHUB_OUTPUT, key + '=' + JSON.stringify(result[key]) + '\n')
    appendFileSync(process.env.GITHUB_STEP_SUMMARY, [
      '### CI selection', result.reason, 'Jobs: ' + result.jobs.join(', '),
      'Rust: ' + (result.jobs.includes('rust') ? result.tests.include[0].packages : 'skipped'),
      'Native: ' + (result.jobs.includes('native') ? result.native.include.map(row => row.platform).join(', ') : 'skipped'),
      'Yarn: ' + (result.packages.join(', ') || 'see jobs'), '',
    ].join('\n\n'))
  }
}
