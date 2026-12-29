import assert from 'node:assert/strict'
import {
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join, relative } from 'node:path'
import { fileURLToPath } from 'node:url'
import { test } from '@crab-dev/wake/test'
import { platformSuffixes } from '../shared/native-platforms.mjs'
import {
  checkYarnRepository,
  parseRepositoryFiles,
  parseCargoTreePackages,
  validateAdrs,
  validateCargoManifestSources,
  validateCargoProvenance,
  validateCargoTreeRules,
  validateYarnProvenance,
  validatePolicy,
  validateRepositorySources,
} from './check-architecture.mjs'
import { parseCargoLock } from '../shared/cargo-lock.mjs'
import { validateSkill, validateSkills } from './check-skills.mjs'

const workspaceRoot = fileURLToPath(new URL('../../', import.meta.url))
const readWorkspace = path => readFileSync(join(workspaceRoot, path), 'utf8')

const decision = 'engineering/decisions/0044-architecture-decision-routing.md'
const indexed = (status = 'accepted') => ({ status, indexed: true })

test('repository discovery follows unstaged crate moves and excludes deleted paths', () => {
  const output = [
    '? new crate/Cargo.toml', '? extra.ts', 'H old/Cargo.toml', 'R old/Cargo.toml',
    'H package.json', 'H yarn.lock', 'R yarn.lock', 'H R file.ts', '',
  ].join('\0')
  assert.deepEqual(parseRepositoryFiles(output), ['R file.ts', 'extra.ts', 'new crate/Cargo.toml', 'package.json'])
})

test('missing required lockfiles still fail even when excluded from discovery', () => {
  const root = join(tmpdir(), `wake-lockfile-${Date.now()}-${Math.random().toString(16).slice(2)}`)
  mkdirSync(root)
  try {
    writeFileSync(join(root, 'package.json'), '{}')
    const policy = { dependencyProvenance: { yarn: { manifest: 'package.json', lockfile: 'yarn.lock' } } }
    const errors = checkYarnRepository(root, { policy, files: ['package.json'] })
    assert(errors.some(error => error.includes('yarn.lock')))
  } finally {
    rmSync(root, { recursive: true, force: true })
  }
})

test('browser compilation and portable Federation assembly cannot own native product services', () => {
  const saved = JSON.parse(readWorkspace('engineering/architecture-boundaries.json'))
  const names = ['wake_browser', 'wake_federation_build', 'wake_bundler', 'wake_common', 'wake_resolver', 'wake_federation_contract', 'wake_dependency_center', 'wake_app', 'wake_dev_server', 'wake_node']
  const records = activeAdrRecords
  for (const id of ['browser-build-reuses-portable-compiler', 'federation-build-is-portable-assembly']) {
    const rule = saved.rules.find(candidate => candidate.id === id)
    assert.ok(rule, `${id} must be enforced`)
    const fixture = policy({ crates: names, groups: {}, rules: [rule] })
    const packages = new Map(names.map(name => [name, new Set()]))
    packages.set(rule.from[0], new Set(rule.allowOnly))
    assert.deepEqual(validatePolicy({ policy: fixture, packages, adrRecords: records }), [])
    for (const forbidden of ['wake_app', 'wake_dev_server', 'wake_node']) {
      packages.get(rule.from[0]).add(forbidden)
      assert(validatePolicy({ policy: fixture, packages, adrRecords: records }).some(error => error.includes(`[${id}]`)))
      packages.get(rule.from[0]).delete(forbidden)
    }
  }
})

test('lint cache persists opaque bytes without depending on analysis owners', () => {
  const saved = JSON.parse(readWorkspace('engineering/architecture-boundaries.json'))
  const rule = saved.rules.find((candidate) => candidate.id === 'lint-cache-keeps-payloads-opaque')
  assert.ok(rule, 'lint cache payload ownership needs an enforced boundary')
  const names = ['wake_cache', 'wake_common', 'wake_lint_core', 'wake_ecma_parser', 'wake_ecma_semantic', 'wake_app']
  const fixture = policy({ crates: names, groups: {}, rules: [rule] })
  for (const owner of names.slice(2, 5)) {
    const packages = new Map(names.map((name) => [name, new Set()]))
    packages.get('wake_cache').add('wake_common')
    assert.deepEqual(validatePolicy({ policy: fixture, packages, adrRecords: activeAdrRecords }), [])
    packages.get('wake_cache').add(owner)
    assert(validatePolicy({ policy: fixture, packages, adrRecords: activeAdrRecords }).some((error) => error.includes('[lint-cache-keeps-payloads-opaque]')))
  }
})

test('target planning stays independent of project and AST owners', () => {
  const saved = JSON.parse(readWorkspace('engineering/architecture-boundaries.json'))
  const rule = saved.rules.find((candidate) => candidate.id === 'browserslist-owns-target-data')
  const names = ['wake_browserslist', 'wake_config', 'wake_ecma_ast', 'wake_app']
  const fixture = policy({ crates: names, groups: {}, rules: [rule] })
  const packages = new Map(names.map((name) => [name, new Set()]))
  const check = () => validatePolicy({ policy: fixture, packages, adrRecords: activeAdrRecords })
  assert.deepEqual(check(), [])
  for (const owner of names.slice(1)) {
    packages.set('wake_browserslist', new Set([owner]))
    assert(check().some((error) => error.includes('[browserslist-owns-target-data]')))
  }
})
test('native lint core rejects product dependencies at its registered boundary', () => {
  const saved = JSON.parse(readWorkspace('engineering/architecture-boundaries.json'))
  const rule = saved.rules.find((candidate) => candidate.id === 'lint-core-is-source-analysis')
  assert.ok(rule, 'the native lint core needs an enforced ownership boundary')
  const names = ['wake_lint_core', 'wake_common', 'wake_ecma_ast', 'wake_ecma_parser', 'wake_ecma_semantic', 'wake_graph', 'wake_typescript_checker', 'wake_app']
  const fixture = policy({ crates: names, groups: {}, rules: [rule] })
  const packages = new Map(names.map((name) => [name, new Set()]))
  packages.set('wake_lint_core', new Set(['wake_common', 'wake_ecma_ast', 'wake_ecma_parser', 'wake_ecma_semantic', 'wake_graph', 'wake_typescript_checker']))
  const adrRecords = activeAdrRecords
  assert.deepEqual(validatePolicy({ policy: fixture, packages, adrRecords }), [])
  packages.get('wake_lint_core').add('wake_app')
  assert(validatePolicy({ policy: fixture, packages, adrRecords }).some((error) => error.includes('[lint-core-is-source-analysis]')))
})
const activeAdrRecords = new Map([
  ['0003-compiler-and-shell-boundaries.md', indexed()],
  ['0010-shared-css-syntax-tree.md', indexed()],
  ['0020-react-browser-test-runtime.md', indexed()],
  ['0021-local-platform-package-links.md', indexed('superseded')],
  ['0022-yarn-pnp-ownership.md', indexed()],
  ['0025-wake-native-federation-contract.md', indexed()],
  ['0027-build-session-ownership-and-lifetime.md', indexed()],
  ['0028-build-generation-ownership-and-observation-cache.md', indexed()],
  ['0029-node-contract-and-federation-control-ownership.md', indexed()],
  ['0030-live-reload-capability-boundary.md', indexed()],
  ['0031-docs-page-identity-and-source-provenance.md', indexed()],
  ['0032-federation-development-snapshot-leases.md', indexed()],
  ['0033-structured-module-emit-provenance.md', indexed()],
  ['0034-transactional-persistent-cache-boundary.md', indexed()],
  ['0035-parser-owned-crab-runtime-resolution.md', indexed()],
  ['0036-input-disjoint-exact-output-transactions.md', indexed()],
  ['0037-typed-development-watch-and-candidate-generations.md', indexed()],
  ['0038-docs-generation-transaction.md', indexed()],
  ['0039-owned-immutable-filesystem-overlay.md', indexed()],
  ['0040-parser-owned-frozen-declaration-graph.md', indexed()],
  ['0043-react-module-compiler-boundary.md', indexed()],
  ['0044-architecture-decision-routing.md', indexed()],
  ['0050-native-single-file-lint-core.md', indexed()],
  ['0051-lint-source-fix-transactions.md', indexed()],
  ['0052-lint-effective-configuration.md', indexed()],
  ['0053-source-semantic-facts-for-lint.md', indexed()],
  ['0054-lint-control-flow-completions.md', indexed()],
  ['0055-content-addressed-lint-cache.md', indexed()],
  ['0084-browser-preview-builds.md', indexed()],
  ['0095-aot-dom.md', indexed()],
  ['0115-single-native-cli.md', indexed()],
])

test('lint source fixes use snapshot validation and the shared publication owner', () => {
  const app = readWorkspace('crates/wake_app/src/lint.rs')
  const output = readWorkspace('crates/wake_app/src/output.rs')
  assert.match(app, /LintSourceSnapshot::read/)
  assert.match(app, /cancellation\.commit\(\|\|\s*(?:\{\s*)?replace_lint_source/)
  assert.doesNotMatch(app, /std::fs::write|atomic_write|publish_exact_outputs|\.persist\(/)
  const replacement = /fn replace_lint_source_with\s*\([\s\S]*?\n}\r?\n/.exec(output)?.[0]
  assert.ok(replacement)
  assert.match(replacement, /acquire_output_commit_lock[\s\S]*snapshot\.validate\(\)[\s\S]*tempfile_in[\s\S]*sync_all\(\)[\s\S]*snapshot\.validate\(\)[\s\S]*drop\(snapshot\.identity\)[\s\S]*persist/)
  assert.match(output, /self\.identity != current\.identity/)
  assert.match(output, /self\.text != current\.text/)
  assert.match(output, /lint_link_count/)
})

function rustSources(directory, root = directory) {
  const sources = []
  for (const entry of readdirSync(directory)) {
    const path = join(directory, entry)
    const stats = statSync(path)
    if (stats.isDirectory()) {
      sources.push(...rustSources(path, root))
    } else if (stats.isFile() && entry.endsWith('.rs')) {
      sources.push({
        path,
        repositoryPath: relative(root, path).replaceAll('\\', '/'),
      })
    }
  }
  return sources
}

// Keep checks on the whole implementation when a Rust module has out-of-line children.
function rustModuleSource(modulePath) {
  const directory = join(workspaceRoot, modulePath)
  const children = rustSources(directory)
    .filter(({ repositoryPath }) => !/(^|\/)tests(\.rs|\/)/.test(repositoryPath))
    .sort((left, right) => left.repositoryPath.localeCompare(right.repositoryPath))
    .map(({ path }) => readFileSync(path, 'utf8'))
  return [readWorkspace(modulePath + '.rs'), ...children].join('\n')
}

function beforeCfgTestModule(source, repositoryPath) {
  const marker = /^[ \t]*#\[cfg\(test\)\][ \t]*\r?\n[ \t]*(?:pub(?:\(crate\))?[ \t]+)?mod[ \t]+tests[ \t]*[{;]/m.exec(source)
  assert.ok(marker, `${repositoryPath} must retain an explicit cfg(test) module boundary`)
  return source.slice(0, marker.index)
}

test('parser cache identity covers scoped polyfill imports and ECMAScript JSX locations', () => {
  assert.match(
    readWorkspace('crates/wake_ecma_parser/src/lib.rs'),
    /pub const PIPELINE_VERSION:\s*&str\s*=\s*"wake-ecma-parser-v69"/,
    'scoped polyfill imports and corrected JSX locations must invalidate parsed modules',
  )
})

test('generated JavaScript remains output-only at the bundler emit boundary', () => {
  const incremental = rustModuleSource('crates/wake_bundler/src/incremental')
  const cache = readWorkspace('crates/wake_cache/src/lib.rs')
  const typedCodegen = readWorkspace('crates/wake_ecma_codegen/src/typed.rs')
  const typedModules = rustModuleSource('crates/wake_ecma_minify/src/typed_modules')
  const optimizer = readWorkspace('crates/wake_ecma_minify/src/optimizer.rs')

  for (const helper of [
    'is_pure_reg_body',
    'for_each_require',
    'redirect_require_targets',
    'strip_hoisted_requires_and_barrels',
    'compact_body_names',
    'exported_names',
    'reassigns_module_exports',
    'strip_standalone_requires',
    'replace_eager_discarded_static_requests',
    'bind_runtime_remote_imports',
  ]) {
    assert.doesNotMatch(
      incremental,
      new RegExp(`\\bfn\\s+${helper}\\b`),
      `${helper} must not recreate semantic facts from emitted JavaScript (ADR 0033)`,
    )
  }
  for (const spelling of ['module\\.exports', 'exports', '__wake_require__']) {
    assert.doesNotMatch(
      incremental,
      new RegExp(`\\.replace\\(\\s*["']${spelling}`),
      `factory bindings must be selected before codegen, not replaced in generated bodies`,
    )
  }
  assert.doesNotMatch(
    incremental,
    /\.contains\(\s*["']__wake_(?:interop_default|interop_star|require__\.metaUrl)/,
    'runtime capabilities must come from typed body metadata, never generated token scans',
  )

  for (const graphOwner of ['cyclic_module_ids', 'concat_cycle_source_ids', 'topo_sort_modules']) {
    assert.match(
      incremental,
      new RegExp(`fn\\s+${graphOwner}(?:<'[a-zA-Z_]\\w*>)?\\s*\\([\\s\\S]{0,320}retained_edges:\\s*&FxHashMap<u32, ModuleEdges>`),
      `${graphOwner} must consume optimizer-retained ModuleEdges`,
    )
  }
  assert.match(
    incremental,
    /struct EmitLinkerData\s*\{[\s\S]*?runtime_import_expose:\s*Option<String>/,
    'Federation expose identity must participate in typed body-linker identity',
  )
  assert.match(
    typedCodegen,
    /generated_module_requests\.push\(GeneratedModuleRequest\s*\{/,
    'the same typed token walk must emit exact request ranges',
  )
  assert.match(
    typedCodegen,
    /meta_url:\s*plan\.runtime_capabilities\(\)\.meta_url/,
    'metaUrl runtime installation must be a sealed typed capability',
  )
  assert.match(
    typedCodegen,
    /GeneratedModuleRuntimeNames\s*\{[\s\S]*?module:\s*emitted\(plan\.runtime\(\)\.module\.symbol\)[\s\S]*?exports:\s*emitted\(plan\.runtime\(\)\.exports\.symbol\)[\s\S]*?require:\s*emitted\(plan\.runtime\(\)\.internal_require\.symbol\)/,
    'wrapper parameters must come from the finalized typed symbol table',
  )
  assert.match(
    typedModules,
    /fn bind_bundled_wrapper_references\s*\([\s\S]{0,1800}occurrence\.syntax\(\) != NameSyntax::Identifier\s*\|\|\s*occurrence\.symbol\(\)\.is_some\(\)\s*\{\s*return None;\s*\}[\s\S]{0,600}program\.set_name_symbol\(name, Some\(binding\.symbol\)\)/,
    'only unresolved source references may bind to collision-free wrapper symbols',
  )
  assert.match(
    incremental,
    /!runtime_names_by_id\.get\(id\)\.is_some_and\(\|names\|\s*\{\s*names\.module == concat_names\.module\s*&& names\.exports == concat_names\.exports\s*&& names\.require == concat_names\.require\s*\}\)/,
    'concat must retain modules whose typed wrapper names conflict with the shared factory',
  )
  const requestDto = /pub struct CachedModuleRequest\s*\{[\s\S]*?\n\}/.exec(cache)
  assert.ok(requestDto, 'cache must publish the stable request DTO')
  assert.match(requestDto[0], /pub specifier:\s*String/)
  assert.doesNotMatch(
    requestDto[0], /target_module_id/,
    'persistent request DTOs must not carry traversal-local module IDs',
  )
  const runtimeNamesDto = /pub struct CachedModuleRuntimeNames\s*\{[\s\S]*?\n\}/.exec(cache)
  assert.ok(runtimeNamesDto, 'cache must persist typed wrapper names with body metadata')
  assert.match(runtimeNamesDto[0], /pub module:\s*String/)
  assert.match(runtimeNamesDto[0], /pub exports:\s*String/)
  assert.match(runtimeNamesDto[0], /pub require:\s*String/)
  assert.match(runtimeNamesDto[0], /pub capabilities:\s*CachedModuleRuntimeCapabilities/)
  const runtimeCapabilitiesDto =
    /pub struct CachedModuleRuntimeCapabilities\s*\{[\s\S]*?\n\}/.exec(cache)
  assert.ok(runtimeCapabilitiesDto, 'cache must persist the closed typed runtime capability set')
  for (const capability of [
    'meta_url',
    'external_require',
    'promise_resolve',
    'object_assign',
    'object_keys',
    'object_define_property',
    'runtime_import',
    'shared',
  ]) {
    assert.match(runtimeCapabilitiesDto[0], new RegExp(`pub ${capability}:\\s*bool`))
  }
  assert.match(
    cache,
    /pub struct CachedModuleMappings\s*\{[\s\S]*?pub runtime_names:\s*CachedModuleRuntimeNames/,
    'runtime names and generated request facts must share the body metadata owner',
  )
  assert.match(
    optimizer,
    /pub const PIPELINE_VERSION:\s*&str\s*=\s*"wake-closure-minifier-v47"/,
    'changes to module evaluation, retained requests or JSX helper bindings must invalidate optimized artifacts',
  )
  assert.doesNotMatch(
    typedModules,
    /TypedModuleRequestKind::DynamicImport\s*\)[\s\S]{0,240}TypedModuleRequestKind::StaticImport/,
    'bundled request resolution must not fall back from dynamic to static request identity',
  )
  assert.doesNotMatch(
    typedModules,
    /specifier_rewrites:\s*BTreeMap<String,\s*String>/,
    'bundled specifier rewrites must retain request kind',
  )
  assert.doesNotMatch(
    typedModules,
    /factory\.global\(\s*["'](?:require|Promise|Object)["']\s*\)/,
    'bundled compiler intrinsics must use typed runtime services instead of capturable globals',
  )
  assert.match(
    typedModules,
    /fn preserved_host_global\s*\([\s\S]{0,520}plan\.mode\s*==\s*TypedModuleMode::BundledCommonJs[\s\S]{0,520}factory\.global\(name\)/,
    'the only host-global escape hatch must reject bundled finalization',
  )
  assert.doesNotMatch(
    incremental,
    /body\.is_empty\(\)\s*\}\s*else\s*\{\s*"function/,
    'factory async classification must never be inferred from generated body emptiness',
  )
  const chunk = readWorkspace('crates/wake_bundler/src/chunk.rs')
  assert.match(
    chunk,
    /struct ModuleEdges\s*\{[\s\S]*?requests:\s*Vec<ResolvedModuleRequest>/,
    'the final graph owner must retain source-ordered request kind and target identity',
  )
  for (const graphConsumer of [
    'live_modules',
    'css_emission_order',
    'namespace_identity_module_ids',
    'async_module_ids_with_edges',
    'retained_module_edges',
    'dyn_chunks_of',
  ]) {
    assert.match(
      incremental,
      new RegExp(`fn\\s+${graphConsumer}\\s*\\([\\s\\S]{0,420}ModuleEdges`),
      `${graphConsumer} must consume the final typed ModuleEdges owner`,
    )
  }
})

test('persistent cache remains derived, transactional, and non-fatal', () => {
  const cache = readWorkspace('crates/wake_cache/src/lib.rs')
  const incremental = rustModuleSource('crates/wake_bundler/src/incremental')
  const loader = readWorkspace('crates/wake_bundler/src/loader.rs')
  const app = readWorkspace('crates/wake_app/src/lib.rs')
  const cli = readWorkspace('crates/wake_cli/src/lib.rs')

  assert.match(cache, /const SCHEMA:\s*u32\s*=\s*24;/)
  assert.match(cache, /const STAGE_BUDGET_SCHEMA:\s*u32\s*=\s*25;/)
  assert.match(cache, /!matches!\(schema, SCHEMA \| STAGE_BUDGET_SCHEMA\)/,
    'ordinary snapshots must reject unknown schema versions')
  assert.match(cache, /const HEADER_LEN:\s*usize\s*=\s*32;/)
  for (const outcome of ['Loaded', 'Missing', 'Incompatible', 'Corrupt', 'Io']) {
    assert.match(cache, new RegExp(`\\b${outcome}\\b`), `cache load must retain ${outcome}`)
  }
  assert.match(cache, /fn envelope_checksum[\s\S]{0,320}hasher\.update\(prefix\)[\s\S]{0,160}hasher\.update\(payload\)[\s\S]{0,80}for part in parts \{\s*hasher\.update\(part\)/)
  assert.match(cache, /fn acquire_lock[\s\S]{0,360}try_lock\(\)[\s\S]{0,520}timed out waiting for persistent cache lock/)
  assert.match(cache, /fn store_inner\([\s\S]{0,400}self\.store_prepared\(path, worker_limits, lock_timeout, before_replace, None\)/)
  assert.match(cache, /impl PreparedStore\s*\{[\s\S]{0,250}self\.writer\s*\.store_prepared\(path, None, LOCK_WAIT_TIMEOUT, \|\| Ok\(\(\)\), self\.first\.take\(\)\)/)
  const store = /^    fn store_prepared\([\s\S]*?^    \}/m.exec(cache)?.[0]
  assert.ok(store, 'cache publication must have a shared transaction')
  assert.match(
    store,
    /acquire_lock\(&lock_file, lock_timeout\)[\s\S]*?first\.filter\([\s\S]*?File::open\(path\)\.is_err_and\(\|e\| e\.kind\(\) == io::ErrorKind::NotFound\)[\s\S]*?self\.reload_and_merge\([\s\S]*?NamedTempFile::new_in\(parent\)/,
    'pre-encoded bytes require an authoritative missing-file check under the lock',
  )
  assert.match(
    store,
    /let size = bytes\.len\(\) \+ parts\.iter\(\)\.map\(Vec::len\)\.sum::<usize>\(\);[\s\S]*?size > limits\.max_bytes/,
    'the cache budget must include every encoded partition',
  )
  assert.match(
    store,
    /NamedTempFile::new_in\(parent\)[\s\S]*?temporary\s*\.write_all\(&bytes\)[\s\S]*?for part in &parts \{\s*temporary\s*\.write_all\(part\)[\s\S]*?sync_all\(\)[\s\S]*?make_room\(path, size\)[\s\S]*?persist_snapshot\(temporary, path\)[\s\S]*?self\.dirty = false/,
    'all partitions must be staged and synced before eviction and atomic replacement',
  )
  const persist = /^fn persist_snapshot\([\s\S]*?^\}/m.exec(cache)?.[0]
  assert.ok(persist, 'cache snapshots must be installed by atomic replacement')
  assert.match(persist, /temporary\s*\.persist\(path\)/)
  assert.match(cache, /fn put_emission\s*\([\s\S]{0,900}authored_bodies\.insert\(key\)[\s\S]{0,160}authored_mappings\.insert\(key\)/)
  assert.doesNotMatch(cache, /pub fn put_(?:body|mappings)\b/)
  assert.doesNotMatch(
    cache,
    /\b(?:FileStamp|CachedSource|PathEntry)\b|pub fn (?:cached_source|put_source)\b/,
    'persistent storage must not own source/path snapshots',
  )

  assert.match(
    incremental,
    /CacheLoadOutcome::Missing\s*\|\s*CacheLoadOutcome::Incompatible[\s\S]{0,160}BuildCache::new\(\),\s*None/,
    'missing and incompatible cache files must remain silent misses',
  )
  assert.match(incremental, /Diagnostic::warning\([\s\S]{0,240}with_code\("WAKE_CACHE"\)/)
  assert.match(incremental, /self\.one_shot\s*&&\s*!self\.load_cache_enabled/)
  assert.match(incremental, /cache\.put_emission\(/)
  assert.doesNotMatch(incremental, /cache\.put_(?:body|mappings)\(/)
  assert.doesNotMatch(
    `${incremental}\n${loader}`,
    /\b(?:FileStamp|CachedSource|persistent_source_variant|cached_source_type|put_source)\b/,
    'fresh processes must always read and hash real loader output',
  )

  const cachePath = /fn persistent_cache_path\s*\([\s\S]{0,420}\n\}/.exec(app)?.[0]
  assert.ok(cachePath, 'wake_app must retain one cache-path helper')
  assert.match(cachePath, /enabled\.then\(/)
  assert.doesNotMatch(cachePath, /create_dir/)

  const rebuildStart = cli.indexOf('fn execute_build_watch_rebuild(')
  const rebuildEnd = cli.indexOf('fn next_watch_retry_delay(', rebuildStart)
  assert.ok(
    rebuildStart >= 0 && rebuildEnd > rebuildStart,
    'build watch success/diagnostic boundary must exist',
  )
  const watch = cli.slice(rebuildStart, rebuildEnd)
  assert.equal(
    [...watch.matchAll(/record_successful_build_diagnostics\(/g)].length,
    1,
    'the shared TUI success branch must retain diagnostics for every rebuild',
  )
  assert.match(watch, /if dashboard\.is_some\(\)[\s\S]*?record_successful_build_diagnostics/)
  assert.match(watch, /else if initial[\s\S]*?ui\.build_result\("Initial build completed"/)
  assert.match(watch, /for diagnostic in &result\.diagnostics[\s\S]{0,120}ui\.diagnostic\(diagnostic\)/)
})

test('Rust product, integration, and benchmark sources use only the BuildSession owner', () => {
  const cratesRoot = join(workspaceRoot, 'crates/')
  const violations = []
  for (const { path, repositoryPath } of rustSources(cratesRoot)) {
    // The engine implementation and its unit-level proofs remain inside the owning crate. Public
    // integration tests, examples, and benches are deliberately outside this sole exemption.
    if (repositoryPath.startsWith('wake_bundler/src/')) continue
    const source = readFileSync(path, 'utf8')
    for (const [contract, pattern] of [
      ['IncrementalBundler', /\bIncrementalBundler\b/],
      ['BuildSession::from_incremental', /\bBuildSession\s*::\s*from_incremental\b/],
    ]) {
      const match = pattern.exec(source)
      if (match) {
        const line = source.slice(0, match.index).split(/\r?\n/).length
        violations.push(`${repositoryPath}:${line}: ${contract}`)
      }
    }
  }
  assert.deepEqual(
    violations,
    [],
    'product callers must construct typed retained/one-shot BuildSession values (ADR 0027)',
  )
}, { timeout: 30_000 })

test('wake_app Federation production candidates use one BuildGeneration owner', () => {
  const generationOwner = readWorkspace('crates/wake_bundler/src/generation.rs')
  const bundlerRoot = readWorkspace('crates/wake_bundler/src/lib.rs')
  const app = readWorkspace('crates/wake_app/src/lib.rs')
  const federationPath = 'crates/wake_app/src/federation.rs'
  const federation = beforeCfgTestModule(
    readWorkspace(federationPath),
    federationPath,
  )

  assert.match(generationOwner, /\bpub struct BuildGeneration\s*\{/)
  assert.match(generationOwner, /\bpub fn retained_session\s*\(/)
  assert.match(generationOwner, /\bpub fn build_once\s*\(\s*&mut self\b/)
  assert.match(
    bundlerRoot,
    /pub\s+use\s+generation::(?:BuildGeneration|\{[^}]*\bBuildGeneration\b[^}]*\})\s*;/,
    'wake_bundler must expose the sole BuildGeneration product owner (ADR 0028)',
  )
  assert.match(
    app,
    /struct\s+ProjectBuildSession\s*\{[\s\S]*?\bgeneration:\s*BuildGeneration\s*,[\s\S]*?\bapplication:\s*BuildSession\s*,[\s\S]*?\}/,
    'a retained application context must store its BuildGeneration owner beside its session',
  )
  assert.match(
    app,
    /session\s*\.\s*generation\s*\.\s*advance_generation\s*\(\s*\)\s*;[\s\S]*?session\s*\.\s*application\s*\.\s*invalidate/,
    'a watcher batch must advance the observation generation before invalidating the application',
  )
  assert.match(federation, /\bgeneration:\s*&mut\s+BuildGeneration\b/)
  const transientBuilds = federation.match(/\bgeneration\s*\.\s*build_once\s*\(/g) ?? []
  assert.ok(
    transientBuilds.length >= 2,
    'container and shared-provider production views must be generation-owned one-shot builds',
  )
  assert.doesNotMatch(
    federation,
    /\bBuildSession\s*::\s*(?:new|new_one_shot|from_incremental)\s*\(/,
    'production Federation code must not construct a BuildSession outside BuildGeneration',
  )
  const binder = /pub\(super\) fn bind_production_generation\s*\([\s\S]*?\n\}/.exec(federation)?.[0]
  assert.ok(binder, 'Federation must expose one read-only generation binder')
  assert.match(binder, /generation_fs:\s*Arc<dyn FileSystem>/)
  assert.match(binder, /load_production_lock_from_fs\(prepared, generation_fs\)/)
  const artifacts = /pub\(super\) fn build_artifacts\s*\([\s\S]*?\n\}/.exec(federation)?.[0]
  assert.ok(artifacts, 'Federation artifact materialization must remain inspectable')
  assert.doesNotMatch(
    artifacts,
    /load_production_lock(?:_from_fs)?\s*\(/,
    'artifact materialization must consume the lock captured by the generation binder',
  )
})

test('wake_dev_server generation owns Federation and diagnostic source views', () => {
  const devServerPath = 'crates/wake_dev_server/src/lib.rs'
  const devServer = beforeCfgTestModule(
    readWorkspace(devServerPath),
    devServerPath,
  )
  const app = readWorkspace('crates/wake_app/src/lib.rs')
  const pnpFileSystem = readWorkspace('crates/wake_resolver/src/pnpfs.rs')

  assert.match(
    devServer,
    /struct\s+MountBuildSession\s*\{[\s\S]*?\bgeneration:\s*BuildGeneration\s*,[\s\S]*?\bsession:\s*BuildSession\s*,[\s\S]*?\}/,
    'a development mount must retain its BuildGeneration owner beside its BuildSession',
  )
  assert.match(
    devServer,
    /fn\s+invalidate_filesystem\s*\([\s\S]{0,500}?generation\.advance_generation\(\)[\s\S]{0,300}?session\.invalidate_filesystem\(\)/,
    'full development invalidation must advance the filesystem epoch and retained session together',
  )
  assert.match(
    devServer,
    /fn\s+invalidate_paths\s*\([\s\S]{0,500}?generation\.advance_generation\(\)[\s\S]{0,300}?session\.invalidate_paths\(/,
    'path development invalidation must advance the filesystem epoch and retained session together',
  )
  const rebuild = /^fn rebuild_mount\([\s\S]*?^\}/m.exec(devServer)?.[0]
  assert.ok(rebuild, 'the development mount must retain its rebuild boundary')
  assert.match(
    rebuild,
    /let generation_fs = session\.session\.file_system_view\(\);\s*let \(out, deferred, maps\) = if spec\.federation\.enabled \{/,
    'the HTTP build must capture its generation view before choosing how to publish maps',
  )
  assert.match(
    rebuild,
    /if spec\.federation\.enabled \{[^{}]*?let \(out, deferred\) = session\s*\.session\s*\.build_for_dev_server_shared\(BuildRequest::new\(entry\)\);\s*\(out, deferred, None\)\s*\} else \{\s*let \(out, deferred, maps\) = session\s*\.session\s*\.build_for_dev_server_lazy\(BuildRequest::new\(entry\)\);\s*\(out, deferred, Some\(maps\)\)/,
    'Federation needs the complete artifact and ordinary mounts must return maps from the same build',
  )
  assert.match(
    rebuild,
    /federation::FederationSnapshot::assemble\(\s*&spec\.federation,\s*&out,\s*generation_fs,/,
    'Federation assembly must receive the same generation view paired with the runtime build',
  )
  assert.match(
    pnpFileSystem,
    /fn\s+read_to_string\s*\([\s\S]{0,900}?None\s*=>\s*self\.inner\.read_to_string\(&physical\)/,
    'ordinary PnP text reads must preserve the generation read_to_string query family',
  )
  assert.match(
    devServer,
    /pub\s+struct\s+DiagnosticSource\s*\{\s*pub\s+path:\s*PathBuf,\s*pub\s+text:\s*String,\s*\}/,
    'development diagnostics must carry source bytes across the event boundary',
  )
  assert.match(
    rebuild,
    /capture_diagnostic_sources\(&diagnostics,\s*generation_fs\.as_ref\(\)\)[\s\S]*?ServerEvent::Diagnostics\s*\{\s*diagnostics,\s*sources,\s*\}/,
    'build failures must capture sources through the runtime build generation view',
  )
  assert.match(
    app,
    /ServerEvent::Diagnostics\s*\{\s*diagnostics,\s*sources,\s*\}\s*=>\s*\{[\s\S]{0,300}?diagnostic_infos_from_captured_sources\(&diagnostics,\s*sources\)/,
    'the application event adapter must consume generation-captured diagnostic sources',
  )
  const capturedDiagnosticAdapter =
    /fn\s+diagnostic_infos_from_captured_sources\s*\([\s\S]*?\n\}\r?\n\r?\n#\[derive/.exec(app)?.[0]
  assert.ok(capturedDiagnosticAdapter, 'the captured diagnostic adapter must remain inspectable')
  assert.doesNotMatch(
    capturedDiagnosticAdapter,
    /\bread_to_string\s*\(|\bstd::fs\b|\bOsFileSystem\b/,
    'event consumers must not reopen a mutable filesystem path for diagnostic locations',
  )
})

test('Rust and npm expose exact output-kind and Federation error-code sets', () => {
  const outputOwner = readWorkspace('crates/wake_app/src/output.rs')
  const nodeTypes = readWorkspace('npm/wake/types/index.d.ts')
  const rustOutputKinds = [
    ...outputOwner.matchAll(/Self::[A-Za-z]+\s*=>\s*"([a-z-]+)"/g),
  ].map((match) => match[1])
  const outputType = /export type OutputFileKind\s*=([\s\S]*?)\r?\n\r?\nexport interface OutputFile/.exec(nodeTypes)
  assert.ok(outputType, 'index.d.ts must publish the closed OutputFileKind union')
  const typescriptOutputKinds = [...outputType[1].matchAll(/'([^']+)'/g)].map((match) => match[1])
  assert.equal(new Set(rustOutputKinds).size, rustOutputKinds.length, 'Rust output wire names must be unique')
  assert.equal(
    new Set(typescriptOutputKinds).size,
    typescriptOutputKinds.length,
    'TypeScript output wire names must be unique',
  )
  assert.deepEqual(
    [...typescriptOutputKinds].sort(),
    [...rustOutputKinds].sort(),
    'OutputFileKind must not drift across Rust serialization and the npm declaration',
  )

  const rustErrors = readWorkspace('crates/wake_federation_contract/src/error.rs')
  const federationRuntime = readWorkspace('npm/wake/src/federation.ts')
  const federationTypes = readWorkspace('npm/wake/types/federation.d.ts')
  const rustErrorCodes = [...rustErrors.matchAll(/Self::[A-Za-z]+\s*=>\s*"(FED_[A-Z_]+)"/g)]
    .map((match) => match[1])
  const runtimeBlock = /const FEDERATION_ERROR_CODES\s*=\s*Object\.freeze\(\{([\s\S]*?)\}\)/.exec(federationRuntime)
  const typeBlock = /FEDERATION_ERROR_CODES:\s*Readonly<\{([\s\S]*?)\}>/.exec(federationTypes)
  assert.ok(runtimeBlock, 'Federation runtime must publish one literal error-code table')
  assert.ok(typeBlock, 'Federation declarations must publish one literal error-code table')
  const runtimeErrorCodes = [...runtimeBlock[1].matchAll(/:\s*'(FED_[A-Z_]+)'/g)]
    .map((match) => match[1])
  const typeErrorCodes = [...typeBlock[1].matchAll(/:\s*'(FED_[A-Z_]+)'/g)]
    .map((match) => match[1])
  for (const [owner, values] of [
    ['Rust', rustErrorCodes],
    ['runtime', runtimeErrorCodes],
    ['TypeScript', typeErrorCodes],
  ]) {
    assert.equal(new Set(values).size, values.length, `${owner} Federation error codes must be unique`)
  }
  assert.deepEqual([...runtimeErrorCodes].sort(), [...rustErrorCodes].sort())
  assert.deepEqual([...typeErrorCodes].sort(), [...rustErrorCodes].sort())
  assert.match(nodeTypes, /\|\s*FederationContractErrorCode/)
  for (const code of ['WAKE_FED_INIT_CONFIG', 'WAKE_FED_INIT_IO', 'WAKE_FED_INIT_CONFLICT']) {
    assert.match(nodeTypes, new RegExp(`\\|\\s*'${code}'`))
  }
  const applicationErrors = [
    readWorkspace('crates/wake_app/src/lib.rs'),
    readWorkspace('crates/wake_app/src/output.rs'),
  ].join('\n')
  for (const code of ['WAKE_OUTPUT_COLLISION', 'WAKE_WATCH_SNAPSHOT_CHANGED']) {
    assert.match(applicationErrors, new RegExp(`WakeError::new\\(\\s*"${code}"`))
    assert.match(nodeTypes, new RegExp(`\\|\\s*'${code}'`))
  }
})

test('Federation declarations stay parser-owned, frozen, and bind without text rescans', () => {
  const parser = readWorkspace('crates/wake_ecma_parser/src/declaration.rs')
  const parserCore = readWorkspace('crates/wake_ecma_parser/src/lib.rs')
  const tsdoc = beforeCfgTestModule(
    readWorkspace('crates/wake_tsdoc/src/lib.rs'),
    'crates/wake_tsdoc/src/lib.rs',
  )
  const federationTypes = beforeCfgTestModule(
    readWorkspace('crates/wake_app/src/federation_types.rs'),
    'crates/wake_app/src/federation_types.rs',
  )
  const federationSync = beforeCfgTestModule(
    readWorkspace('crates/wake_app/src/federation_type_sync.rs'),
    'crates/wake_app/src/federation_type_sync.rs',
  )
  const devFederation = beforeCfgTestModule(
    readWorkspace('crates/wake_dev_server/src/federation.rs'),
    'crates/wake_dev_server/src/federation.rs',
  )

  assert.match(parserCore, /declaration:\s*Option<declaration::DeclarationCollector/)
  assert.match(parser, /pub fn parse_declaration_facts[\s\S]{0,500}parse_with_collector/)
  assert.match(parser, /pub struct DeclarationFacts\b/)
  assert.match(parser, /pub enum DeclarationImportUsage\s*\{/)
  for (const usage of ['TypeOnly', 'ReferencedValue', 'RuntimeSideEffect']) {
    assert.match(parser, new RegExp(`\\b${usage}\\b`))
  }
  assert.doesNotMatch(parser, /\bstruct\s+Analyzer\b|\bfn\s+tokenize\b/)

  assert.match(tsdoc, /pub struct FrozenDeclarationGraph\b/)
  assert.match(tsdoc, /pub trait DeclarationFileSystem\b/)
  assert.match(tsdoc, /pub fn render_ambient_with\b/)
  assert.match(
    tsdoc,
    /if is_declaration_file_path\(&path\)\s*\{\s*validate_declaration_module_allow_any\(&source, source_type\)\s*\}\s*else\s*\{\s*parse_declaration_facts\(&source, source_type\)/,
    'declaration files require ambient validation and implementation files require parser facts',
  )
  assert.match(tsdoc, /DeclarationImportUsage::RuntimeSideEffect/)
  assert.match(
    tsdoc,
    /if runtime_side_effect && !is_declaration_file_path\(&path\)/,
    'runtime resource imports from implementation sources must not enter the declaration graph',
  )

  assert.match(federationTypes, /struct FrozenFederationTypes\b/)
  assert.match(federationTypes, /prepare_library_declarations_with_file_system/)
  assert.match(federationTypes, /\.render_ambient_with\(/)
  assert.match(federationSync, /wake_tsdoc::validate_ambient_declaration_body/)
  for (const retired of [
    'emit_federation_types',
    'rebind_federation_type_output',
    'rewrite_relative_specifiers',
    'is_module_string_context',
    'quoted_end',
    'contains_any_keyword',
    'normalize_ambient_body',
    'validate_module_body',
  ]) {
    const declaration = new RegExp('\\bfn\\s+' + retired + '\\b')
    assert.doesNotMatch(federationTypes, declaration)
    assert.doesNotMatch(federationSync, declaration)
  }

  assert.match(devFederation, /pub struct FederationTypeGeneration\b/)
  assert.doesNotMatch(
    devFederation,
    /canonical_type_identity|type_identity_placeholder|rebind_federation_type_output/,
  )
})

test('filesystem canonical identity follows the active immutable generation', () => {
  const common = beforeCfgTestModule(
    readWorkspace('crates/wake_common/src/fs.rs'),
    'crates/wake_common/src/fs.rs',
  )
  const generation = beforeCfgTestModule(
    readWorkspace('crates/wake_bundler/src/generation.rs'),
    'crates/wake_bundler/src/generation.rs',
  )
  const pnp = beforeCfgTestModule(
    readWorkspace('crates/wake_resolver/src/pnpfs.rs'),
    'crates/wake_resolver/src/pnpfs.rs',
  )
  const federationTypes = beforeCfgTestModule(
    readWorkspace('crates/wake_app/src/federation_types.rs'),
    'crates/wake_app/src/federation_types.rs',
  )

  assert.match(
    common,
    /pub trait FileSystem[\s\S]{0,320}fn canonicalize\(&self, path: &Path\) -> io::Result<PathBuf>;/,
    'logical canonicalization must be required of every filesystem implementation',
  )
  const overlayCanonicalize =
    /impl FileSystem for OwnedOverlayFileSystem\s*\{\s*fn canonicalize[\s\S]*?\n    fn read_to_string/.exec(common)?.[0]
  assert.ok(overlayCanonicalize, 'the owned overlay canonical identity boundary must remain inspectable')
  assert.match(overlayCanonicalize, /if let Some\(relative\) = self\.owned_relative\(&normalized\)/)
  assert.match(overlayCanonicalize, /return Ok\(normalized\)/)
  assert.match(overlayCanonicalize, /return Err\(path_error\(/)
  assert.match(overlayCanonicalize, /match self\.base\.canonicalize\(path\)/)
  assert.ok(
    overlayCanonicalize.indexOf('return Err(path_error(') <
      overlayCanonicalize.indexOf('match self.base.canonicalize(path)'),
    'owned-root misses must fail closed before the base filesystem can be consulted',
  )

  assert.match(generation, /struct GenerationState\s*\{[\s\S]*?canonical_paths:\s*QueryCache<CachedIo<PathBuf>>/)
  assert.match(
    generation,
    /impl FileSystem for GenerationFileSystem[\s\S]{0,520}state\.canonical_paths\.cell\(path\)[\s\S]{0,220}self\.shared\.source\.canonicalize\(path\)/,
    'canonical identities must be replayed from the same generation epoch as file contents',
  )
  assert.match(
    pnp,
    /impl FileSystem for PnpFileSystem[\s\S]{0,900}if physical == logical\s*\{\s*Ok\(canonical\)\s*\}\s*else\s*\{\s*Ok\(logical\)/,
    'PnP projections must validate physical content without leaking its path identity',
  )
  assert.match(
    federationTypes,
    /impl wake_tsdoc::DeclarationFileSystem for GenerationDeclarationFileSystem[\s\S]{0,300}self\.file_system\s*\.canonicalize\(path\)/,
    'Federation declarations must canonicalize through their generation filesystem',
  )
})

test('the Cargo binary and platform launcher call the same Rust CLI without using Node', () => {
  const standalone = readWorkspace('crates/wake_cli/src/main.rs')
  const cli = readWorkspace('crates/wake_cli/src/lib.rs')
  const entry = readWorkspace('crates/wake_node/src/cli.rs')
  const launcher = readWorkspace('crates/wake_launcher/src/main.rs')
  assert.match(standalone, /wake_cli::run\(/)
  assert.match(cli, /pub fn run\(\w+: Vec<OsString>\)/)
  assert.doesNotMatch(cli, /\bargs_os\(/, 'the command parser must use caller-supplied arguments')
  assert.match(entry, /unsafe extern "C" fn wake_cli_main_v1\(argc: usize, argv: \*const \*const ArgUnit\) -> i32/)
  assert.match(entry, /catch_unwind[\s\S]*wake_cli::run\(/)
  assert.doesNotMatch(entry, /\bnapi\b|\bnapi_derive\b/)
  for (const { path, repositoryPath } of rustSources(join(workspaceRoot, 'crates/wake_node/src'))) {
    if (repositoryPath === 'cli.rs') continue
    assert.doesNotMatch(readFileSync(path, 'utf8'), /\bwake_cli\b|wake_cli_main_v1/, repositoryPath)
  }
  assert.match(launcher, /unsafe extern "C" fn\(usize, \*const \*const ArgUnit\) -> i32/)
  for (const source of [entry, launcher]) {
    assert.match(source, /#\[cfg\(windows\)\]\s*type ArgUnit = u16;/)
    assert.match(source, /#\[cfg\(not\(windows\)\)\]\s*type ArgUnit = u8;/)
  }
  for (const suffix of platformSuffixes) assert(launcher.includes('wake.' + suffix + '.node'), suffix)
  assert.match(launcher, /wake_cli_main_v1/)
  assert.match(launcher, /current_exe\(/)
  // Only the host can be overridden, after the package's engine path is fixed.
  const hostOverride = 'std::env::var_os("WAKE_TEST_HOST_PATH")'
  assert.match(launcher, /let path = engine_path\(&std::env::current_exe\(\)\?\.canonicalize\(\)\?\)\?;/)
  assert.ok(launcher.indexOf(hostOverride) > launcher.indexOf('let path = engine_path('))
  assert.match(launcher, /Library::new\(&path\)/)
  assert.doesNotMatch(launcher.replace(hostOverride, ''), /\b(?:current_dir|var_os|var)\(|Command::new|WAKE_NATIVE_PATH/)
  for (const source of ['index.ts', 'experimental.ts']) {
    assert.doesNotMatch(readWorkspace('npm/wake/src/' + source), /wake_cli_main_v1|wakeCliMainV1/)
  }
})

test('npm forwards the original arguments and terminal to the Rust CLI', () => {
  for (const path of ['npm/wake/src/bin/wake.ts', 'npm/wake/dist/bin/wake.mjs']) {
    const launcher = readWorkspace(path)
    assert.match(launcher, /from ['"]node:child_process['"]/, path)
    assert.match(launcher, /\bspawn\(/, path)
    assert.match(launcher, /process\.argv\.slice\(2\)/, path)
    assert.match(launcher, /stdio:\s*['"]inherit['"]/, path)
    assert.doesNotMatch(launcher, /\bshell:\s*true\b|\bsetRawMode\b|\bloadNative\b/, path)
    assert.doesNotMatch(launcher, /['"]\.\.\/(?:index|experimental)\.|['"]\.\/(?:console|terminal|summary)\./, path)
    assert.doesNotMatch(launcher, /\bHMR\b|Live [Rr]eload/, 'the native CLI owns capability descriptions')
  }
  for (const module of ['console', 'terminal', 'summary']) {
    assert.equal(existsSync(join(workspaceRoot, 'npm/wake/src/bin', module + '.ts')), false)
  }
  for (const [owner, fixture] of [
    ['console.rs', 'console'],
    ['dashboard/tests.rs', 'dashboard'],
    ['ui.rs', 'diagnostic'],
    ['dashboard/tests.rs', 'display'],
  ]) {
    assert.ok(readWorkspace('crates/wake_cli/src/' + owner).includes('fixtures/terminal-' + fixture + '-contract.json'))
  }
})

test('Node owns exact closed request and Docs response DTOs', () => {
  const node = readWorkspace('crates/wake_node/src/lib.rs')
  const nodeTypes = readWorkspace('npm/wake/types/index.d.ts')

  const rustFields = (name) => {
    const block = new RegExp(`struct ${name}\\s*\\{([\\s\\S]*?)\\n\\}`).exec(node)
    assert.ok(block, `wake_node must own ${name}`)
    assert.match(
      node.slice(Math.max(0, block.index - 100), block.index),
      /#\[serde\(default, rename_all = "camelCase", deny_unknown_fields\)\]/,
      `${name} must be a closed camelCase boundary`,
    )
    return [...block[1].matchAll(/^\s+([a-z_]+):/gm)].map((match) => match[1]).sort()
  }
  const expectedRustFields = new Map([
    ['RawBuildOptions', ['cache', 'config_path', 'cwd', 'define', 'entry', 'federation', 'outdir', 'source_map']],
    ['RawFederationBuildOptions', ['cache', 'components', 'config_path', 'cwd', 'define', 'federation', 'outdir', 'source_map']],
    ['RawBundleOptions', ['banner', 'cache', 'config_path', 'cwd', 'define', 'entry', 'external', 'footer', 'format', 'minify', 'outfile', 'platform', 'source_map', 'target']],
    ['RawGenerateCssTokenOptions', ['config_path', 'cwd']],
    ['RawGenerateDocgenOptions', ['cwd', 'entry']],
    ['RawLibraryBuildOptions', ['cwd', 'entry', 'modules']],
    ['RawDocsOptions', ['base_path', 'config_path', 'cwd', 'mode', 'outdir']],
    ['RawApplicationDevServerOptions', ['config_path', 'cwd', 'define', 'entry', 'federation', 'host', 'open', 'port', 'worker_cache']],
    ['RawDocsDevServerOptions', ['config_path', 'cwd', 'host', 'mode', 'open', 'port']],
    ['RawTestOptions', [
      'allow_no_tests',
      'bail',
      'browser_path',
      'changed',
      'changed_since',
      'coverage',
      'environment',
      'headful',
      'name_pattern',
      'patterns',
      'projects',
      'related',
      'root',
      'seed',
      'serial',
      'shard',
      'shuffle',
      'update_snapshots',
      'workers',
    ]],
  ])
  for (const [name, fields] of expectedRustFields) {
    assert.deepEqual(rustFields(name), [...fields].sort(), `${name} field set drifted`)
  }

  const typeFields = (name) => {
    const block = new RegExp(`export interface ${name}[^\\{]*\\{([\\s\\S]*?)\\n\\}`).exec(nodeTypes)
    assert.ok(block, `index.d.ts must publish ${name}`)
    return [...block[1].matchAll(/^\s+([A-Za-z][A-Za-z0-9]*)\??:/gm)]
      .map((match) => match[1])
      .sort()
  }
  assert.deepEqual(typeFields('DevServerOptions'), [
    'define',
    'entry',
    'federation',
    'host',
    'open',
    'port',
    'workerCache',
  ])
  assert.deepEqual(typeFields('DocsDevServerOptions'), ['host', 'mode', 'open', 'port'])
  const testOptionFields = [
    'allowNoTests',
    'bail',
    'browserPath',
    'changed',
    'changedSince',
    'coverage',
    'environment',
    'headful',
    'namePattern',
    'patterns',
    'projects',
    'related',
    'root',
    'seed',
    'serial',
    'shard',
    'shuffle',
    'updateSnapshots',
    'workers',
  ].sort()
  assert.deepEqual(typeFields('TestOptions'), testOptionFields)

  // The Node API constructs this request independently of CLI argument parsing.
  const intoApp = /impl RawTestOptions\s*\{[\s\S]*?wake_app::TestOptions\s*\{([\s\S]*?)\n\s*\}\)/.exec(node)?.[1]
  assert.ok(intoApp, 'the native Node test request must remain inspectable')
  for (const field of rustFields('RawTestOptions')) {
    assert.match(intoApp, new RegExp('\\b' + field + ':\\s*self\\s*\\.' + field + '\\b'))
  }
  assert.match(intoApp, /watch:\s*false,/)
  assert.match(intoApp, /reporter:\s*None,/)
  assert.match(intoApp, /output:\s*None,/)

  assert.match(node, /struct NodeDocsRoute\b/)
  assert.match(node, /struct NodeDocsBuildResult\b/)
  const buildDocs = /pub fn build_docs\s*\([\s\S]*?\n\}/.exec(node)?.[0]
  assert.ok(buildDocs, 'wake_node must retain an inspectable buildDocs boundary')
  assert.match(buildDocs, /node_docs_result_value\(&result\)/)
  assert.doesNotMatch(buildDocs, /node_result_value\(&result/)
})

test('Node boundary unions, runtime exports, and event contracts remain exact', () => {
  const node = readWorkspace('crates/wake_node/src/lib.rs')
  const testContract = readWorkspace('crates/wake_test_contract/src/lib.rs')
  const testProtocol = readWorkspace('crates/wake_test_contract/src/protocol.rs')
  const app = readWorkspace('crates/wake_app/src/lib.rs')
  const nodeSource = readWorkspace('npm/wake/src/index.ts')
  const esm = readWorkspace('npm/wake/dist/index.mjs')
  const nodeTypes = readWorkspace('npm/wake/types/index.d.ts')
  const nodeErrors = readWorkspace('npm/wake/src/errors.ts')
  const nodeRequestBoundary = beforeCfgTestModule(node, 'crates/wake_node/src/lib.rs')

  const structFields = (source, name) => {
    const block = new RegExp(`struct ${name}\\s*\\{([\\s\\S]*?)\\n\\}`).exec(source)
    assert.ok(block, `${name} must remain inspectable`)
    return [...block[1].matchAll(/^\s+([a-z_]+):/gm)].map((match) => match[1]).sort()
  }
  const federationDtos = new Map([
    ['RawNodeFederationEnabledOptions', ['enabled', 'exposes', 'name', 'remotes', 'shared']],
    ['RawNodeFederationDisabledOptions', ['enabled']],
    ['RawNodeFederationRemoteOptions', ['allowed_origins', 'dev_follow', 'manifest_url']],
    ['RawNodeFederationExposeOptions', ['allow_global_css', 'entry', 'mode', 'scope', 'shadow']],
    ['RawNodeFederationSharedOptions', [
      'coherence_group',
      'fallback',
      'owner',
      'required_version',
      'scope',
      'singleton',
      'strict',
    ]],
  ])
  for (const [name, fields] of federationDtos) {
    assert.deepEqual(structFields(node, name), [...fields].sort(), `${name} field set drifted`)
    const declaration = new RegExp(
      `#\\[serde\\([^\\]]*rename_all = "camelCase"[^\\]]*deny_unknown_fields[^\\]]*\\)\\]\\s*struct ${name}`,
    )
    assert.match(node, declaration, `${name} must reject unknown and snake_case fields`)
  }
  assert.match(
    node,
    /federation:\s*Option<RawNodeFederationOptions>/,
    'Node build and development inputs must use the Node-owned Federation union',
  )
  assert.doesNotMatch(node, /federation:\s*Option<wake_app::FederationOptions>/)
  assert.doesNotMatch(
    node,
    /struct RawNodeFederation(?:Remote|Expose|Shared)Options[\s\S]*?#\[serde\(alias/,
    'Node Federation DTOs must not inherit TOML snake_case aliases',
  )
  assert.match(
    node,
    /#\[serde\(rename_all = "camelCase", deny_unknown_fields\)\]\s*struct RawNodeWatchControlFields/,
  )
  assert.match(
    testProtocol,
    /#\[serde\(rename_all = "camelCase", deny_unknown_fields\)\]\s*struct RawWatchControl/,
  )

  assert.equal(
    [...nodeRequestBoundary.matchAll(/serde_json::from_str/g)].length,
    1,
    'all Node-owned JSON requests must enter through the single non-null deserializer',
  )
  assert.match(nodeRequestBoundary, /let value = serde_json::from_str::<Value>\(json\)/)
  assert.match(
    nodeRequestBoundary,
    /if let Some\(pointer\) = explicit_null_pointer\(&value, &mut String::new\(\)\)/,
  )
  assert.match(nodeRequestBoundary, /serde_json::from_value\(value\)/)
  assert.match(
    nodeRequestBoundary,
    /explicit null is not allowed in a Node request at \{pointer\}; omit the field to use its default/,
  )
  for (const owner of [
    'RawFederationProjectOptions',
    'RawFederationBuildOptions',
    'RawBuildOptions',
    'RawGenerateCssTokenOptions',
    'RawGenerateDocgenOptions',
    'RawLibraryBuildOptions',
    'RawBundleOptions',
    'RawApplicationDevServerOptions',
    'RawDocsDevServerOptions',
    'RawDocsOptions',
  ]) {
    assert.match(
      nodeRequestBoundary,
      new RegExp(
        `impl ${owner}\\s*\\{\\s*fn parse\\([^)]*\\)[^{]*\\{\\s*parse_optional_node_request\\(value, "WAKE_CONFIG"\\)`,
      ),
      `${owner} must use the unified Node request deserializer`,
    )
  }
  assert.match(
    nodeRequestBoundary,
    /fn parse_test_options\([\s\S]{0,320}parse_optional_node_request::<RawTestOptions>\(options_json, "WAKE_TEST_CONFIG"\)/,
  )
  assert.match(
    nodeRequestBoundary,
    /deserialize_node_request::<RawNodeWatchControl>\(&control_json\)/,
  )
  assert.match(nodeErrors, /if \(options === undefined\) return \[\{\}, undefined\]/)
  assert.match(nodeErrors, /options === null \|\| typeof options !== 'object'/)
  assert.match(nodeErrors, /if \(signal === null\)/)
  assert.doesNotMatch(nodeErrors, /options == null/)
  assert.match(nodeErrors, /options\.cause !== undefined \? \{ cause: options\.cause \} : undefined/)
  assert.match(nodeTypes, /export class WakeError extends Error \{\s+constructor\(code: WakeErrorCode, message: string, options\?: WakeErrorOptions\)/)
  assert.match(nodeTypes, /export function bundle\(options\?: BundleOptions\): Promise<BundleResult>/)
  assert.match(nodeSource, /const INTERNAL_CONTEXT_CONSTRUCTOR = Symbol\(/)
  assert.match(nodeSource, /function assertInternalContextConstructor\(token: symbol, name: string, factory: string\)/)
  for (const className of ['BuildContext', 'DevServer', 'LintContext', 'TestContext']) {
    const declaration = new RegExp(
      `export class ${className}(?: extends EventEmitter)? \\{([\\s\\S]*?)^\\}`,
      'm',
    ).exec(nodeTypes)
    assert.ok(declaration, `${className} declaration must remain inspectable`)
    assert.match(declaration[1], /^\s+private constructor\(\)/m, `${className} must remain factory-owned`)
    assert.match(
      nodeSource,
      new RegExp(`class ${className}[\\s\\S]*?constructor\\(handle, token\\) \\{[\\s\\S]{0,120}assertInternalContextConstructor\\(token, '${className}'`),
      `${className} must reject direct JavaScript construction`,
    )
  }

  const expectedExports = [
    'BuildContext',
    'LintContext',
    'DevServer',
    'TestContext',
    'WakeError',
    'build',
    'buildDocs',
    'buildFederation',
    'buildLibrary',
    'bundle',
    'createBuildContext',
    'createLintContext',
    'createTestContext',
    'generateCssToken',
    'generateDocgen',
    'generateFederationLock',
    'initializeFederation',
    'lint',
    'runTests',
    'testDocs',
    'startDevServer',
    'startDocsDevServer',
    'version',
  ].sort()
  const objectKeys = (block, label) => {
    assert.ok(block, `${label} export block must remain inspectable`)
    return [...block[1].matchAll(/^\s+([A-Za-z][A-Za-z0-9]*)(?:\s*:\s*typeof\s+[A-Za-z][A-Za-z0-9]*)?,?\s*$/gm)]
      .map((match) => match[1])
      .sort()
  }
  assert.deepEqual(
    objectKeys(/export\s*\{([\s\S]*?)\n\}/.exec(nodeSource), 'TypeScript source'),
    expectedExports,
  )
  assert.deepEqual(
    [...readWorkspace('npm/wake/dist/index.cjs').matchAll(/Object\.defineProperty\(exports, "([^"]+)", \{ enumerable: true/g)]
      .map(match => match[1]).sort(),
    expectedExports,
  )
  assert.deepEqual(
    [...esm.matchAll(/export \{ binding\d+ as "([^"]+)" \}/g)].map(match => match[1]).sort(),
    expectedExports,
  )
  assert.deepEqual(
    objectKeys(/declare const wake:\s*\{([\s\S]*?)\n\}/.exec(nodeTypes), 'TypeScript default'),
    expectedExports,
  )

  const rustVariants = (source, name) => {
    const block = new RegExp(`pub enum ${name}\\s*\\{([\\s\\S]*?)^\\}`, 'm').exec(source)
    assert.ok(block, `${name} must remain inspectable`)
    return [...block[1].matchAll(/^ {4}([A-Z][A-Za-z0-9]+)(?:\s*\{|\s*,)\s*$/gm)]
      .map((match) => match[1][0].toLowerCase() + match[1].slice(1))
      .sort()
  }
  const typeEvents = (className) => {
    const block = new RegExp(`export class ${className} extends EventEmitter \\{([\\s\\S]*?)^\\}`, 'm')
      .exec(nodeTypes)
    assert.ok(block, `${className} event overloads must remain inspectable`)
    return [...block[1].matchAll(/on\(event: '([^']+)'/g)].map((match) => match[1]).sort()
  }
  const testDispatch = /#dispatchEvents\(events\)\s*\{([\s\S]*?)^  \}\s*^\s*#startEventPoll/m
    .exec(nodeSource)
  assert.ok(testDispatch, 'TestContext event dispatch must remain inspectable')
  const commonTestEvents = [...testDispatch[1].matchAll(/case '([^']+)'/g)]
    .map((match) => match[1])
    .sort()
  const expectedTestEvents = [
    'closed',
    'diagnostic',
    'runComplete',
    'runStart',
    'suiteResult',
    'testCaseResult',
  ].sort()
  assert.deepEqual(rustVariants(app, 'TestSessionEvent'), expectedTestEvents)
  assert.deepEqual(commonTestEvents, expectedTestEvents)
  assert.deepEqual(typeEvents('TestContext'), expectedTestEvents)

  const devDrain = /#drainEvents\(\)\s*\{([\s\S]*?)^  \}\s*^\s*async close/m.exec(nodeSource)
  assert.ok(devDrain, 'DevServer event dispatch must remain inspectable')
  const commonDevEvents = [...devDrain[1].matchAll(/event\.type === '([^']+)'/g)]
    .map((match) => match[1])
    .sort()
  const expectedDevEvents = [
    'closed',
    'diagnostic',
    'federationUpdated',
    'rebuildStart',
    'rebuilt',
    'workspaceState',
  ].sort()
  assert.deepEqual(rustVariants(app, 'DevServerEvent'), expectedDevEvents)
  assert.deepEqual(commonDevEvents, expectedDevEvents)
  assert.deepEqual(typeEvents('DevServer'), expectedDevEvents)

  const camelCase = (value) => value.replace(/_([a-z])/g, (_, letter) => letter.toUpperCase())
  const rustVariantFields = (enumName, variantName) => {
    const enumBlock = new RegExp(`pub enum ${enumName}\\s*\\{([\\s\\S]*?)^\\}`, 'm').exec(app)
    assert.ok(enumBlock, `${enumName} must remain inspectable`)
    const variant = new RegExp(`^    ${variantName} \\{([\\s\\S]*?)^    \\},?$`, 'm')
      .exec(enumBlock[1])
    assert.ok(variant, `${enumName}::${variantName} must remain inspectable`)
    return [...variant[1].matchAll(/^        ([a-z_]+):/gm)]
      .map((match) => camelCase(match[1]))
      .sort()
  }
  const interfaceFields = (name) => {
    const block = new RegExp(`export interface ${name} \\{([\\s\\S]*?)^\\}`, 'm').exec(nodeTypes)
    assert.ok(block, `${name} must remain inspectable`)
    return [...block[1].matchAll(/^\s+(?:readonly )?([A-Za-z][A-Za-z0-9]*)\??:/gm)]
      .map((match) => match[1])
      .sort()
  }
  const testEventProjections = new Map([
    ['RunStart', ['TestRunStartEvent', 'runStart']],
    ['TestCaseResult', ['TestCaseResultEvent', 'testCaseResult']],
    ['SuiteResult', ['TestSuiteResultEvent', 'suiteResult']],
  ])
  for (const [variant, [typeName, eventName]] of testEventProjections) {
    const expectedFields = rustVariantFields('TestSessionEvent', variant)
    assert.deepEqual(interfaceFields(typeName), expectedFields, `${typeName} field set drifted`)
    const projection = new RegExp(
      `(?:case '${eventName}':|case '${eventName}':\\s*)[\\s\\S]*?this\\.emit\\('${eventName}', \\{([\\s\\S]*?)\\}\\)`,
    ).exec(testDispatch[1])
    assert.ok(projection, `${eventName} JavaScript projection must remain inspectable`)
    const projectedFields = [...projection[1].matchAll(/([A-Za-z][A-Za-z0-9]*):\s*event\./g)]
      .map((match) => match[1])
      .sort()
    assert.deepEqual(projectedFields, expectedFields, `${eventName} JavaScript field set drifted`)
  }
  assert.match(testDispatch[1], /case 'diagnostic':[\s\S]{0,100}this\.emit\('diagnostic', event\.diagnostic\)/)
  assert.match(testDispatch[1], /case 'runComplete':[\s\S]{0,100}this\.emit\('runComplete', event\.result\)/)

  const devEventProjections = new Map([
    ['RebuildStart', ['DevServerRebuildStartEvent', 'rebuildStart']],
    ['Rebuilt', ['DevServerRebuiltEvent', 'rebuilt']],
    ['WorkspaceState', ['DevServerWorkspaceStateEvent', 'workspaceState']],
    ['FederationUpdated', ['DevServerFederationUpdatedEvent', 'federationUpdated']],
  ])
  for (const [variant, [typeName, eventName]] of devEventProjections) {
    const expectedFields = ['type', ...rustVariantFields('DevServerEvent', variant)].sort()
    assert.deepEqual(interfaceFields(typeName), expectedFields, `${typeName} field set drifted`)
    assert.match(
      devDrain[1],
      new RegExp(`event\\.type === '${eventName}'[\\s\\S]{0,100}this\\.emit\\('${eventName}', event\\)`),
      `${eventName} must forward the exact typed Rust payload`,
    )
  }

  assert.deepEqual(rustVariants(testContract, 'TestSuiteStatus'), ['failed', 'passed', 'skipped'])
  assert.deepEqual(rustVariants(testContract, 'TestEnvironmentKind'), ['browser', 'v8'])
  assert.deepEqual(rustVariants(testContract, 'TestLeakKind'), [
    'listener',
    'network',
    'other',
    'socket',
    'task',
    'timer',
  ])
  assert.match(nodeTypes, /export type TestSuiteStatus = 'passed' \| 'failed' \| 'skipped'/)
  assert.match(nodeTypes, /kind: 'v8' \| 'browser'/)
  assert.match(nodeTypes, /kind: 'timer' \| 'listener' \| 'task' \| 'socket' \| 'network' \| 'other'/)
})

test('Federation types distinguish canonical wire nulls from normalized absence', () => {
  const contract = beforeCfgTestModule(
    readWorkspace('crates/wake_federation_contract/src/manifest.rs'),
    'crates/wake_federation_contract/src/manifest.rs',
  )
  const types = readWorkspace('npm/wake/types/federation.d.ts')
  const runtime = readWorkspace('npm/wake/src/federation.ts')

  const serializedOptionFields = [...contract.matchAll(/^\s+pub ([a-z_]+): Option<[^>]+>,/gm)]
    .map((match) => match[1])
    .sort()
  assert.deepEqual(serializedOptionFields, [
    'asset',
    'coherence_group',
    'development',
    'fallback',
    'owner',
    'remote_entry_source_map',
    'source_map',
    'types',
    'types_integrity',
  ])
  assert.match(
    contract,
    /#\[serde\(skip_serializing_if = "Option::is_none"\)\]\s+pub types_integrity: Option<String>/,
    'the lock is the sole Option field omitted rather than serialized as null',
  )

  for (const [wireType, fieldPattern] of [
    ['FederationExposeWire', 'sourceMap: FederationAsset \\| null'],
    ['SharedPolicyWire', 'coherenceGroup: string \\| null[\\s\\S]*?owner: string \\| null'],
    ['SharedOfferWire', 'asset: FederationAsset \\| null'],
    ['SharedRequirementWire', 'fallback: FederationAsset \\| null'],
    ['FederationManifestWire', 'remoteEntrySourceMap: FederationAsset \\| null[\\s\\S]*?types: FederationTypeArtifact \\| null[\\s\\S]*?development:[\\s\\S]*?\\| null'],
  ]) {
    assert.match(types, new RegExp(`export type ${wireType}[\\s\\S]*?${fieldPattern}`))
  }
  const normalizedPolicy = /export interface SharedPolicy \{([\s\S]*?)^\}/m.exec(types)
  const normalizedManifest = /export interface FederationManifest \{([\s\S]*?)^\}/m.exec(types)
  assert.ok(normalizedPolicy && normalizedManifest)
  assert.doesNotMatch(normalizedPolicy[1], /\b(?:coherenceGroup|owner)\??:[^\n]*\bnull\b/)
  assert.doesNotMatch(normalizedManifest[1], /\b(?:remoteEntrySourceMap|types|development)\??:[^\n]*\bnull\b/)
  assert.match(types, /interface FederationTransportManifestResult \{[\s\S]*?readonly manifest: unknown/)

  for (const marker of [
    /rawManifest\.remoteEntrySourceMap === undefined \|\| rawManifest\.remoteEntrySourceMap === null/,
    /rawExpose\.sourceMap === undefined \|\| rawExpose\.sourceMap === null/,
    /offer\.asset === undefined \|\| offer\.asset === null/,
    /requirement\.fallback === undefined \|\| requirement\.fallback === null/,
    /rawManifest\.types !== undefined && rawManifest\.types !== null/,
    /rawManifest\.development !== undefined && rawManifest\.development !== null/,
    /const coherenceGroup = rawPolicy\.coherenceGroup \?\? undefined/,
    /const owner = rawPolicy\.owner \?\? undefined/,
  ]) assert.match(runtime, marker)
})

test('Federation development snapshots are retained only by bounded typed leases', () => {
  const contractRoot = readWorkspace('crates/wake_federation_contract/src/lib.rs')
  const contractDev = readWorkspace('crates/wake_federation_contract/src/dev.rs')
  const snapshotOwner = beforeCfgTestModule(
    readWorkspace('crates/wake_dev_server/src/federation.rs'),
    'crates/wake_dev_server/src/federation.rs',
  )
  const server = beforeCfgTestModule(
    readWorkspace('crates/wake_dev_server/src/lib.rs'),
    'crates/wake_dev_server/src/lib.rs',
  )
  const runtime = readWorkspace('npm/wake/src/federation.ts')
  const embeddedRuntime = readWorkspace('crates/wake_app/assets/federation-runtime.mjs')
  const types = readWorkspace('npm/wake/types/federation.d.ts')

  for (const source of [contractRoot, runtime, types]) {
    assert.match(source, /wake\.federation\.dev-lease\.v1/)
  }
  assert.match(contractRoot, /FEDERATION_DEV_MAX_BUILD_LEASES:\s*usize\s*=\s*8/)
  assert.match(runtime, /FEDERATION_DEV_MAX_BUILD_LEASES\s*=\s*8/)
  assert.match(types, /FEDERATION_DEV_MAX_BUILD_LEASES:\s*8/)

  const rustReasons = /enum DevLeaseReloadReason\s*\{([\s\S]*?)\}/.exec(contractDev)
  const runtimeReasons = /DEV_LEASE_RELOAD_REASONS\s*=\s*new Set\(\[([^\]]+)\]\)/.exec(runtime)
  const typeReasons = /type FederationDevLeaseReloadReason\s*=([^\n]+)/.exec(types)
  assert.ok(rustReasons && runtimeReasons && typeReasons)
  const toKebab = (value) => value.replace(/([a-z0-9])([A-Z])/g, '$1-$2').toLowerCase()
  const rustReasonValues = [...rustReasons[1].matchAll(/^\s*([A-Z][A-Za-z0-9]+),/gm)]
    .map((match) => toKebab(match[1]))
    .sort()
  const runtimeReasonValues = [...runtimeReasons[1].matchAll(/'([^']+)'/g)]
    .map((match) => match[1])
    .sort()
  const typeReasonValues = [...typeReasons[1].matchAll(/'([^']+)'/g)]
    .map((match) => match[1])
    .sort()
  assert.deepEqual(runtimeReasonValues, rustReasonValues)
  assert.deepEqual(typeReasonValues, rustReasonValues)

  assert.match(snapshotOwner, /FEDERATION_SNAPSHOT_GRACE_GENERATIONS:\s*u64\s*=\s*2/)
  assert.match(snapshotOwner, /history:\s*BTreeMap<BuildId,\s*RetiredFederationRoutes>/)
  assert.match(snapshotOwner, /lease_counts:\s*BTreeMap<BuildId,\s*usize>/)
  assert.doesNotMatch(snapshotOwner, /history:\s*BTreeMap<String,\s*FederationSnapshot>/)
  assert.match(snapshotOwner, /pub fn replace_leases\s*\(/)
  assert.match(snapshotOwner, /pub fn release_leases\s*\(/)
  assert.match(snapshotOwner, /FederationRouteLookup::Gone/)
  assert.match(snapshotOwner, /FederationRouteLookup::NotFederation/)

  assert.match(server, /HttpResponse::Gone\(\)/)
  assert.match(server, /Access-Control-Expose-Headers/)
  assert.match(server, /FederationRouteLookup::Missing[\s\S]*?HttpResponse::NotFound\(\)/)
  assert.match(server, /duplicate enabled Federation container name/)
  assert.match(server, /mount\.federation_tx\.subscribe\(\)/)
  const appState = /struct AppState\s*\{([\s\S]*?)\n\}/.exec(server)
  const mountedState = /struct MountedAppState\s*\{([\s\S]*?)\n\}/.exec(server)
  assert.ok(appState && mountedState)
  assert.doesNotMatch(appState[1], /federation_tx/)
  assert.match(mountedState[1], /federation_tx:\s*broadcast::Sender<String>/)
  assert.match(server, /collect::<BTreeMap<_,\s*_>>\(\)/)
  const goneResponse = /fn federation_gone_response\s*\([\s\S]*?\n\}/.exec(server)
  assert.ok(goneResponse)
  assert.doesNotMatch(
    goneResponse[0],
    /federation_tx|\.send\s*\(/,
    'public HTTP 410 lookup must remain a read-only, non-broadcast boundary',
  )
  assert.match(server, /Err\(broadcast::error::RecvError::Lagged\(_\)\)[\s\S]*?DevLeaseReloadReason::UpdateLagged/)

  assert.equal(readWorkspace('npm/wake/dist/federation.mjs'), embeddedRuntime, 'published and embedded Federation runtimes must be byte-identical')
  assert.match(runtime, /activeDevBuildIds:\s*new Set\(\)/)
  assert.doesNotMatch(runtime, /retiredBuildIds/)
  assert.match(runtime, /response\.status === 410/)
  assert.match(runtime, /identity\?\.development === true/)
  assert.match(runtime, /control\.remote === identity\.name/)
  assert.match(runtime, /control\.expiredBuildId === identity\.buildId/)
  assert.match(runtime, /control\.generation > identity\.generation/)
  assert.match(runtime, /control\.currentBuildId !== accepted\.currentBuildId/)
  assert.match(runtime, /control\.generation !== accepted\.generation/)
  assert.match(runtime, /JSON\.stringify\(\[lease\.buildIds, cursor\.currentBuildId, cursor\.generation\]\)/)
  assert.match(runtime, /development: remote\.mode === 'development'/)
  assert.doesNotMatch(runtime, /development:\s*true|development:\s*manifest\.development/)
})

test('Federation build, init and lock stay application-owned across Rust and npm frontends', () => {
  const app = readWorkspace('crates/wake_app/src/federation_init.rs')
  const rustCliPath = 'crates/wake_cli/src/lib.rs'
  const rustCli = beforeCfgTestModule(
    readWorkspace(rustCliPath),
    rustCliPath,
  )
  const node = readWorkspace('crates/wake_node/src/lib.rs')
  const nodeSource = readWorkspace('npm/wake/src/index.ts')
  const npmCli = readWorkspace('npm/wake/src/bin/wake.ts')

  assert.match(app, /pub fn initialize_federation_types\s*\(/)
  assert.match(app, /persist_noclobber/)
  assert.doesNotMatch(rustCli, /struct FederationInitError|FEDERATION_DECLARATION|tempfile::Builder/)

  for (const [exportName, appCall] of [
    ['buildFederation', 'build_federation'],
    ['initializeFederation', 'initialize_federation_types'],
    ['generateFederationLock', 'generate_project_federation_lock'],
  ]) {
    assert.match(rustCli, new RegExp(`wake_app::${appCall}\\s*\\(`))
    assert.match(node, new RegExp(`#\\[napi\\(js_name = "${exportName}"\\)\\]`))
    assert.match(node, new RegExp(`wake_app::${appCall}\\s*\\(`))
    assert.match(nodeSource, new RegExp(`native\\.${exportName}\\s*\\(`))
    assert.doesNotMatch(npmCli, new RegExp(`\\b${exportName}\\b`))
  }
  for (const action of ['Build', 'Init', 'Lock']) {
    assert.match(rustCli, new RegExp('FederationCommand::' + action + '\\b'))
  }
})

test('ordinary browser updates retain the ADR 0030 Live Reload fallback', () => {
  const devServerPath = 'crates/wake_dev_server/src/lib.rs'
  const devServer = beforeCfgTestModule(
    readWorkspace(devServerPath),
    devServerPath,
  )
  const app = readWorkspace('crates/wake_app/src/lib.rs')
  const config = readWorkspace('crates/wake_config/src/lib.rs')
  const node = readWorkspace('crates/wake_node/src/lib.rs')
  const nodeTypes = readWorkspace('npm/wake/types/index.d.ts')
  const navigation = readWorkspace('docs/navigation.toml')

  assert.match(
    devServer,
    /const LIVE_RELOAD_ENDPOINT:\s*&str\s*=\s*"\/__wake_live_reload"\s*;/,
    'wake_dev_server must own the one ordinary browser-update endpoint',
  )
  assert.match(devServer, /#\[serde\(tag\s*=\s*"type"\)\]\s*enum LiveReloadMessage/)
  for (const variant of ['Ready', 'Reload', 'Error']) {
    assert.match(devServer, new RegExp(`\\b${variant}\\b`))
  }
  for (const encoder of ['msg_ready', 'msg_reload', 'msg_error']) {
    assert.match(
      devServer,
      new RegExp(`fn ${encoder}\\b[\\s\\S]*?encode_live_reload\\(LiveReloadMessage::`),
      `${encoder} must encode a typed LiveReloadMessage`,
    )
  }
  assert.doesNotMatch(
    devServer,
    /\{\\?"type\\?"\s*:\s*\\?"(?:ready|reload|error)\\?"/,
    'ordinary Live Reload frames must not be assembled from JSON string literals',
  )
  assert.match(devServer, /m\.type === "reload"\) \{ clearError\(\); location\.reload\(\); \}/)
  assert.doesNotMatch(devServer, /\/__wake_hmr/)

  assert.match(
    app,
    /\("import\.meta\.hot"\.to_string\(\),\s*"false"\.to_string\(\)\)/,
    'application builds must lower the unsupported module-hot API to false',
  )
  assert.match(app, /if key == "import\.meta\.hot" \{\s*continue;\s*\}/)
  assert.match(config, /fn deserialize_defines\b[\s\S]*?contains_key\("import\.meta\.hot"\)/)
  assert.match(
    config,
    /#\[serde\(default, deny_unknown_fields\)\]\s*pub struct DevServer/,
    'wake.config.toml must reject fake development-server capabilities',
  )
  assert.match(
    node,
    /#\[serde\(default, rename_all = "camelCase", deny_unknown_fields\)\]\s*struct RawApplicationDevServerOptions/,
    'the Node bridge must reject fake development-server capabilities',
  )
  const devServerOptions = /export interface DevServerOptions[^\{]*\{([\s\S]*?)\n\}/.exec(nodeTypes)
  assert.ok(devServerOptions, 'index.d.ts must retain DevServerOptions')
  assert.doesNotMatch(devServerOptions[1], /\b(?:hmr|hot|liveReload)\??\s*:/)

  assert.equal(
    existsSync(join(workspaceRoot, 'docs/app/hmr.mdx')),
    false,
    'the old HMR documentation route must not survive the atomic rename',
  )
  assert.equal(
    existsSync(join(workspaceRoot, 'docs/app/live-reload.mdx')),
    true,
  )
  assert.match(navigation, /app\/live-reload/)
  assert.doesNotMatch(navigation, /app\/hmr/)

  const currentCapabilitySurfaces = [
    'README.md',
    'crates/wake_cli/src/lib.rs',
    'crates/wake_cli/src/dashboard.rs',
    'docs/index.mdx',
    'docs/app/dev-server.mdx',
    'docs/app/live-reload.mdx',
    'docs/reference/cli/dev.mdx',
    'docs/reference/configuration/dev-server.mdx',
    'docs/reference/node-api/dev-server.mdx',
    'engineering/ARCHITECTURE.md',
    'engineering/DESIGN.md',
    'engineering/history/PLAN.md',
  ].map((path) => [
    path,
    path === 'crates/wake_cli/src/dashboard.rs'
      ? [readWorkspace(path), readWorkspace('crates/wake_cli/src/dashboard/tests.rs')].join('\n')
      : readWorkspace(path),
  ])
  const guide = readWorkspace('docs/app/live-reload.mdx')
  assert.match(guide, /只有通过 AOT DOM 开发运行时实际挂载的组件/)
  assert.match(guide, /状态槽数量改变[^。]*整页刷新/, 'state recovery must document the reload boundary')
  for (const [path, source] of currentCapabilitySurfaces) {
    assert.match(source, /Live [Rr]eload/, `${path} must name the current browser capability honestly`)
    assert.doesNotMatch(
      source,
      /HMR on|HMR ·|HMR WebSocket|可 HMR|利于 HMR|获得开发服务器、HMR|保持组件状态|保留组件状态/,
      `${path} must not restore the removed module-HMR or state-preservation promise`,
    )
  }
})

const publicTestContractFiles = [
  '.github/workflows/release-npm.yml',
  'crates/wake_cli/src/lib.rs',
  'crates/wake_test/Cargo.toml',
  'docs/reference/cli/test.mdx',
  'docs/reference/compatibility.mdx',
  'docs/reference/configuration/test.mdx',
  'docs/reference/errors.mdx',
  'docs/reference/node-api/test.mdx',
  'npm/wake/CHANGELOG.md',
  'npm/wake/dist/bin/wake.mjs',
  'npm/wake/dist/index.cjs',
  'npm/wake/types/index.d.ts',
  'npm/wake/dist/index.mjs',
  'npm/wake/package.json',
  'npm/wake/dist/test.cjs',
  'npm/wake/types/test.d.ts',
  'npm/wake/dist/test.mjs',
  'npm/wake/dist/test-browser.cjs',
  'npm/wake/types/test-browser.d.ts',
  'npm/wake/dist/test-browser.mjs',
]

const removedTestContracts = [
  ['Jest compatibility surface', /\bJest\b/i],
  ['Boa engine promise', /\bBoa(?:_engine|_gc)?\b/i],
  ['jsdom environment promise', /\bjsdom\b/i],
  ['test config initializer', /\binitTestConfig\b/],
  ['old runtime filename', /jest-runtime\.js/i],
  ['camelCase name flag', /\btestNamePattern\b/],
  ['run-in-band compatibility field', /\brunInBand\b/],
  ['singular snapshot update field', /\bupdateSnapshot\b/],
  ['legacy no-tests field', /\bpassWithNoTests\b/],
  ['legacy watch flag', /\bwatchAll\b/],
  ['legacy randomization field', /\brandomize\b/],
  ['legacy init flag', /--init\b/],
  ['legacy JSON flag', /--json\b/],
  ['legacy dashed name flag', /--test-name-pattern\b/],
  ['legacy dashed serial flag', /--run-in-band\b/],
  ['legacy dashed snapshot flag', /--update-snapshot\b/],
  ['legacy dashed no-tests flag', /--pass-with-no-tests\b/],
  ['legacy dashed watch flag', /--watch-all\b/],
  ['legacy flattened failure field', /\bfailureMessages\b/],
  ['legacy flattened result count', /\bnumPassedTestSuites\b/],
  ['inline source snapshot matcher', /\btoMatchInlineSnapshot\b/],
  ['intra-DOM concurrent test API', /readonly\s+concurrent\s*:/],
  ['legacy fake timer promise', /legacy\s+(?:fake\s+)?timer/i],
  ['Babel coverage promise', /Babel\s+coverage/i],
]

test('public test surfaces contain only the ADR 0020 Wake-native contract', () => {
  for (const path of publicTestContractFiles) {
    const source = readWorkspace(path)
    for (const [contract, pattern] of removedTestContracts) {
      assert.doesNotMatch(source, pattern, `${path} still exposes ${contract}`)
    }
  }
})

test('active test kernel contains one versioned Wake result wire', () => {
  for (const path of [
    'crates/wake_test/src/lib.rs',
    'crates/wake_test/runtime/wake-test-runtime.js',
  ]) {
    const source = readWorkspace(path)
    assert.match(source, /wake\.test\.runtime\.v1/, `${path} is missing the private result schema`)
    for (const [contract, pattern] of removedTestContracts) {
      assert.doesNotMatch(source, pattern, `${path} retains ${contract}`)
    }
    assert.doesNotMatch(source, /#\[cfg\(any\(\)\)\]/, `${path} retains a disabled compatibility path`)
    assert.doesNotMatch(source, /\b(?:ancestorTitles|numPassingAsserts)\b/, `${path} retains an old result field`)
  }
})

test('embedded V8 conformance uses one immutable selected Test262 ES2024 manifest', () => {
  const manifest = JSON.parse(readWorkspace('engineering/manifests/test262-es2024.json'))
  assert.equal(manifest.contract, 'ADR-0020')
  assert.equal(manifest.target, 'ES2024')
  assert.match(manifest.commit, /^[0-9a-f]{40}$/)
  assert.match(manifest.sha256, /^[0-9a-f]{64}$/)
  assert.ok(manifest.selectedRoots.length > 0)
  assert.equal(new Set(manifest.selectedRoots).size, manifest.selectedRoots.length)
  assert.deepEqual(
    new Set(manifest.excludedTests),
    new Set(Object.keys(manifest.exclusionReasons)),
  )

  const runner = readWorkspace('scripts/conformance/run-test262.mjs')
  assert.match(runner, /createHash\('sha256'\)/)
  assert.match(runner, /wake_ecma_vm/)
  assert.match(runner, /'--locked'/)
  assert.match(runner, /'--offline'/)
  const ci = readWorkspace('.github/workflows/ci.yml')
  assert.match(ci, /node scripts\/conformance\/run-test262\.mjs/)
  assert.match(ci, /prepare-rusty-v8\.mjs --target x86_64-unknown-linux-gnu/)
  assert.match(ci, /browser-conformance:/)
  for (const platform of [
    'windows-latest',
    'ubuntu-24.04',
  ]) {
    assert.match(ci, new RegExp(platform.replaceAll('.', '\\.')))
  }
  assert.match(ci, /cargo test --locked --offline -p wake_test_browser --lib -- --ignored/)
  assert.match(ci, /cargo test --locked --offline -p wake_test \$\{\{ matrix\.v8_target \}\} --lib -- --ignored/)
  assert.match(ci, /v8_target: --target x86_64-pc-windows-msvc/)
})

test('system browser evidence separates experimental publication from stable readiness', () => {
  const manifest = JSON.parse(readWorkspace('engineering/manifests/system-browser-conformance.json'))
  assert.equal(manifest.schemaVersion, 3)
  assert.equal(manifest.contract, 'ADR-0020')
  assert.equal(manifest.scope, 'ci-release-browser-evidence')
  assert.equal(manifest.versionSource, 'cdp-browser-get-version')
  assert.equal(manifest.requiredHeadless, true)
  assert.equal(manifest.browserBinaryPolicy, 'system-only-no-download')
  assert.deepEqual(manifest.acceptedKinds, ['chrome', 'edge', 'chromium'])
  assert.equal(manifest.stableReadiness.policy, 'shared-exact-major')
  assert.equal(manifest.stableReadiness.major, 151)
  assert.deepEqual(
    Object.keys(manifest.targets).sort(),
    [
      'darwin-arm64',
      'darwin-x64',
      'linux-arm64-gnu',
      'linux-x64-gnu',
      'win32-x64-msvc',
    ],
  )
  assert.equal(manifest.targets['win32-x64-msvc'].experimental.mode, 'reviewed-major-conformance')
  assert.deepEqual(manifest.targets['win32-x64-msvc'].experimental.majors, [151, 152, 155, 156, 157, 158, 159])
  assert.equal(manifest.targets['linux-x64-gnu'].experimental.mode, 'reviewed-major-conformance')
  assert.deepEqual(manifest.targets['linux-x64-gnu'].experimental.majors, [151, 152, 155, 156, 157, 158])
  assert.equal(manifest.targets['linux-arm64-gnu'].experimental.mode, 'unavailable')
  assert.deepEqual(
    manifest.targets['linux-arm64-gnu'].reviewedRunnerEvidence[0].browserVersions,
    {},
  )
  assert.equal(manifest.targets['darwin-x64'].experimental.mode, 'reviewed-major-smoke')
  assert.deepEqual(manifest.targets['darwin-x64'].experimental.majors, [150, 151, 158, 159])
  assert.equal(manifest.targets['darwin-arm64'].experimental.mode, 'reviewed-major-smoke')
  assert.deepEqual(manifest.targets['darwin-arm64'].experimental.majors, [150, 152, 157, 158, 159])
  for (const policy of Object.values(manifest.targets)) {
    assert(Array.isArray(policy.reviewedRunnerEvidence))
    for (const evidence of policy.reviewedRunnerEvidence) {
      assert.match(
        evidence.source,
        /^https:\/\/github\.com\/actions\/runner-images\/blob\/[0-9a-f]{40}\//,
      )
      assert.match(evidence.imageVersion, /^\d+\.\d+\.\d+$/)
    }
  }

  const checker = readWorkspace('scripts/conformance/check-system-browser-conformance.mjs')
  const identityExample = readWorkspace('crates/wake_test_browser/examples/system_browser_identity.rs')
  const ci = readWorkspace('.github/workflows/ci.yml')
  const release = readWorkspace('.github/workflows/release-npm.yml')
  assert.match(identityExample, /BrowserDriver::launch/)
  assert.match(identityExample, /driver\.installation/)
  assert.match(identityExample, /WAKE_SYSTEM_BROWSER_PATH/)
  assert.match(ci, /check-system-browser-conformance\.mjs/)
  assert.match(ci, /--identity/)
  assert.match(ci, /--target linux-arm64-gnu --unavailable true/)
  assert.match(ci, /name: browser-evidence-ci-linux-arm64-gnu/)
  assert.doesNotMatch(ci, /ubuntu-24\.04-arm/)
  assert.match(ci, /--stable-readiness blocked/)
  assert.match(ci, /name: browser-stable-readiness-ci/)
  assert.match(ci, /WAKE_SYSTEM_BROWSER_PATH: \$\{\{ matrix\.browser_path \}\}/)
  for (const browserPath of [
    'C:/Program Files/Google/Chrome/Application/chrome.exe',
    '/usr/bin/google-chrome',
  ]) {
    const pattern = new RegExp(
      `browser_path: ['"]?${browserPath.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}`,
    )
    assert.match(ci, pattern)
    assert.match(release, pattern)
  }
  assert.match(release, /--reporter json/)
  assert.match(release, /--result browser-result\.json/)
  assert.match(release, /--unavailable true/)
  assert.match(release, /--stable-readiness blocked/)
  assert.ok(
    release.indexOf('--result browser-result.json') <
      release.indexOf('  publish:'),
    'the pinned browser result must be checked before publish',
  )
  assert.doesNotMatch(checker, /from ['"]node:(?:http|https|net)['"]|\bfetch\s*\(/)
  for (const source of [ci, release]) {
    assert.doesNotMatch(
      source,
      /playwright|puppeteer|chrome-for-testing|setup-chrome|browser-actions/i,
    )
  }
  assert.doesNotMatch(
    release,
    /for command_name in google-chrome-stable google-chrome chromium/,
    'release evidence must use the reviewed matrix path instead of Chrome-first discovery',
  )
})

test('engineering checks can run before staging a Node addon', () => {
  const scripts = JSON.parse(readWorkspace('package.json')).scripts
  assert.match(scripts['architecture:test'], /^node npm\/wake\/dist\/bin\/wake\.mjs test --root scripts\/architecture /)
  const docs = readWorkspace('scripts/docs/test-docs-ui.mjs')
  assert.ok(docs.includes("'npm/wake/dist/bin/wake.mjs', 'test'"))
  assert.ok(docs.includes("'dev-loader.test.mjs'"))
  const tests = scripts['scripts:test'].split(' ')
  for (const name of [
    'build/rusty-v8-archive-path',
    'build/profile-shared-native',
    'conformance/module-hot',
    'shared/test-runtime-sources',
  ]) {
    assert.ok(tests.includes(`scripts/${name}.test.mjs`), name)
  }
})

test('architecture CI fetches the complete lock graph before its offline target-all check', () => {
  const ci = readWorkspace('.github/workflows/ci.yml')
  const start = ci.indexOf('  architecture:')
  const end = ci.indexOf('\n  fmt:', start)
  assert.notEqual(start, -1)
  assert.notEqual(end, -1)
  const job = ci.slice(start, end)
  const markers = [
    'corepack yarn install --immutable',
    'node --test scripts/ci/*.test.mjs',
    'corepack yarn scripts:test',
    'cargo fetch --locked',
    'node scripts/build/prepare-rusty-v8.mjs --target x86_64-unknown-linux-gnu',
    'cargo build -p wake_test_host -p wake_cli --locked --offline',
    'corepack yarn release:check',
    'corepack yarn architecture:test',
    'corepack yarn docs:ui:test',
    'corepack yarn architecture:check',
  ]
  let previous = -1
  for (const marker of markers) {
    const index = job.indexOf(marker)
    assert.ok(index > previous, `${marker} must follow the preceding clean-cache gate`)
    previous = index
  }
  assert.doesNotMatch(job, /cargo fetch --locked --target/)
  assert.match(job, /cargo tree --target all --offline/)

  const checker = readWorkspace('scripts/architecture/check-architecture.mjs')
  assert.match(checker, /'--offline',[\s\S]*?'--target',[\s\S]*?'all'/)
})

test('npm packages own independent runtime and consumer checks', () => {
  const root = JSON.parse(readWorkspace('package.json')).scripts
  const scripts = name => JSON.parse(readWorkspace('npm/' + name + '/package.json')).scripts
  for (const name of ['wake', 'css', 'aot-dom', 'wake-lint-sdk']) {
    assert.ok(scripts(name)?.test, name + ' must participate in npm:test')
    if (name !== 'wake-lint-sdk') assert.ok(scripts(name).typecheck, name + ' consumer checks')
  }
  assert.match(root['npm:test'], /workspaces foreach .*@crab-dev\/\*.*run test$/)
  assert.match(root['npm:typecheck'], /npm:typecheck:src && .*workspaces foreach .*@crab-dev\/\*.*run typecheck$/)
  const wake = scripts('wake')
  assert.deepEqual(wake.test.split(' && '), ['yarn test:cli', 'yarn test:addon', 'yarn test:federation'])
  for (const task of ['test:cli', 'test:addon', 'test:federation']) {
    assert.doesNotMatch(wake[task], /&&|\byarn\b/)
  }
  assert.match(wake['test:cli'], /^node test\/run\.mjs --root test\b/)
  for (const name of ['cli', 'components-state']) {
    assert.ok(wake['test:cli'].split(' ').includes(name + '.test.mjs'), name)
  }
  const cliSuite = readWorkspace('npm/wake/test/cli.test.mjs')
  assert.match(cliSuite, /\.\.\/dist\/bin\/wake\.mjs/)
  assert.match(cliSuite, /spawnSync\([^,]+,\s*\[[^\]]*\bcli,\s*\.\.\.args\]/)
  assert.match(wake['test:addon'], /--test test\/api\.test\.mjs test\/shared-engine\.test\.mjs$/)
  assert.match(scripts('css').test, /runtime\.test\.mjs .*node --test test\/realm\.node\.mjs/)
})

test('Node tests load the local addon and startup uses the workspace PnP loaders', () => {
  const manifest = JSON.parse(readWorkspace('npm/wake/package.json'))
  const startupCheck = readWorkspace('scripts/performance/check-startup.mjs')
  const nativeAddonSelection = readWorkspace('npm/wake/test/select-built-native.mjs')
  assert.match(nativeAddonSelection, /new URL\(`\.\.\/dist\/wake\.\$\{suffix\}\.node`, import\.meta\.url\)/)
  assert.match(nativeAddonSelection, /process\.env\.WAKE_NATIVE_PATH\s*=\s*nativePath/)
  assert.doesNotMatch(nativeAddonSelection, /wake-(?:win32|linux|darwin)-[^/]*\//)
  assert.match(manifest.scripts['test:addon'], /^node --import \.\/test\/select-built-native\.mjs /)
  const launcher = readWorkspace('npm/wake/test/run.mjs')
  assert.match(launcher, /import '\.\/select-built-native\.mjs'[\s\S]*await import\('\.\.\/dist\/bin\/wake\.mjs'\)/)
  assert.match(readWorkspace('npm/css/package.json'), /node \.\.\/wake\/test\/run\.mjs /)
  assert.match(readWorkspace('npm/aot-dom/test/run.mjs'), /\.\.\/\.\.\/wake\/test\/run\.mjs/)
  for (const marker of ['.pnp.cjs', '.pnp.loader.mjs', 'pathToFileURL', "'--experimental-loader'"]) {
    assert.match(startupCheck, new RegExp(marker.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')))
  }
})

test('Crab CSS editor tests use only the freshly built Wake CLI and sibling host', () => {
  const workflow = readWorkspace('.github/workflows/vscode-css.yml')
  const architecturePolicy = JSON.parse(readWorkspace('engineering/architecture-boundaries.json'))
  const manifest = JSON.parse(readWorkspace('editors/vscode-css/package.json'))
  const build = readWorkspace('editors/vscode-css/scripts/build.mjs')
  const launcher = readWorkspace('editors/vscode-css/scripts/run-wake-tests.mjs')
  const binaryResolver = readWorkspace('editors/vscode-css/scripts/wake-binary.mjs')
  const packageScript = readWorkspace('editors/vscode-css/scripts/package-vsix.mjs')
  assert.equal(
    manifest.scripts.check,
    'yarn compile && node scripts/run-wake-tests.mjs test/manifest.test.mjs',
  )
  assert.deepEqual(
    architecturePolicy.dependencyProvenance.networkFreeBuild.offlineCargoBuildFiles,
    ['.github/workflows/release-npm.yml', '.github/workflows/vscode-css.yml'],
  )
  assert.equal(
    workflow.match(/scripts\/build\/rusty-v8-archive-path\*\.mjs/g)?.length,
    2,
    'both VSIX path filters must include the Rusty V8 archive identity helper',
  )
  assert.match(binaryResolver, /process\.env\.WAKE_BIN/)
  assert.match(binaryResolver, /isAbsolute\(wakeBinary\)/)
  assert.match(build, /spawnSync\(wakeBinary, args/)
  assert.match(launcher, /spawnSync\(wakeBinary, \['test', \.\.\.testFiles, '--serial'\]/)
  assert.match(packageScript, /'--no-dependencies'/)
  for (const source of [manifest.scripts.check, build, launcher, binaryResolver]) {
    assert.doesNotMatch(source, /npm\/wake\/bin\/wake\.mjs|node_modules|releaseBinary|['"]cargo['"]|https?:\/\//)
  }

  const verifyStart = workflow.search(/\r?\n  verify:\r?\n/)
  const verifyEnd = workflow.search(/\r?\n  extension-host:\r?\n/)
  assert.notEqual(verifyStart, -1)
  assert(verifyEnd > verifyStart)
  const verify = workflow.slice(verifyStart, verifyEnd)
  const markers = [
    'corepack yarn install --immutable --check-cache',
    'cargo fetch --locked',
    'node scripts/build/prepare-rusty-v8.mjs --target x86_64-unknown-linux-gnu',
    'cargo build --release -p wake_test_host -p wake_cli --locked --offline',
    'corepack yarn release:check',
    'corepack yarn workspace crab-css check',
    'WAKE_BIN: ${{ github.workspace }}/target/release/wake',
  ]
  let previous = -1
  for (const marker of markers) {
    const index = verify.indexOf(marker)
    assert(index > previous, `${marker} must follow the preceding VSIX verify stage`)
    previous = index
  }
  assert.match(verify, /CARGO_NET_OFFLINE: "true"/)
  assert.doesNotMatch(verify, /native:build|build-native\.mjs|napi[ :]build|stage-test-host/)
  assert.doesNotMatch(verify, /cargo fetch --locked --target/)

  const jobSource = (name, nextName) => {
    const start = workflow.search(new RegExp(`\\r?\\n  ${name}:\\r?\\n`))
    const end = workflow.search(new RegExp(`\\r?\\n  ${nextName}:\\r?\\n`))
    assert.notEqual(start, -1)
    assert(end > start)
    return workflow.slice(start, end)
  }
  const buildJobs = [
    {
      name: 'extension-host',
      source: jobSource('extension-host', 'package-native'),
      fetch: 'cargo fetch --locked --target x86_64-unknown-linux-gnu',
      build: 'cargo build --release -p wake_css_lsp -p wake_cli --locked --offline',
    },
    {
      name: 'package-native',
      source: jobSource('package-native', 'package-linux'),
      fetch: 'cargo fetch --locked --target ${{ matrix.rust_target }}',
      build: 'cargo build --release -p wake_css_lsp -p wake_cli --target ${{ matrix.rust_target }} --locked --offline',
    },
    {
      name: 'package-linux',
      source: jobSource('package-linux', 'github-release'),
      fetch: 'cargo fetch --locked --target ${{ matrix.rust_target }}',
      build: 'cargo build --release -p wake_css_lsp -p wake_cli --target ${{ matrix.rust_target }} --locked --offline',
    },
  ]
  for (const { name, source, fetch, build: buildMarker } of buildJobs) {
    const fetchIndex = source.indexOf(fetch)
    const buildIndex = source.indexOf(buildMarker)
    const offlineIndex = source.indexOf('CARGO_NET_OFFLINE: "true"')
    assert(fetchIndex >= 0, `${name} is missing its target-scoped Cargo fetch`)
    assert(buildIndex > fetchIndex, `${name} must build only after its Cargo fetch`)
    assert(offlineIndex > buildIndex, `${name} must force Cargo offline during its build`)
    assert.equal(
      source.split(/\r?\n/).filter((line) => line.includes('- run: cargo build')).length,
      1,
      `${name} must contain one Cargo build`,
    )
    assert.doesNotMatch(source, /prepare-rusty-v8\.mjs/)
  }
})

function policy(overrides = {}) {
  return {
    schemaVersion: 3,
    decision,
    dependencyProvenance: {
      decision,
      forbiddenTrackedPaths: ['vendor/**'],
      forbiddenTrackedBinaryExtensions: [],
      cargo: {
        allowedRegistrySources: ['registry+https://github.com/rust-lang/crates.io-index'],
        pathDependencies: 'workspace-members-only',
      },
      yarn: {
        decision: 'engineering/decisions/0022-yarn-pnp-ownership.md',
        packageManager: 'yarn@4.19.0',
        allowedResolutionProtocols: ['npm:', 'workspace:', 'patch:'],
        workspaceLocators: 'declared-workspaces-only',
        internalWorkspacePackages: {
          '@crab-dev/wake-win32-x64-msvc': 'npm/wake-win32-x64-msvc',
        },
      },
    },
    crates: ['wake_common', 'wake_ecma_parser', 'wake_app'],
    groups: { compiler: ['wake_common', 'wake_ecma_parser'] },
    cargoTreeRules: [{
      id: 'app-no-engine',
      description: 'app closure cannot contain the engine',
      from: ['wake_app'],
      denyPackages: ['deno_core'],
      decision,
      suggestion: 'spawn the isolated host',
    }],
    rules: [{
      id: 'compiler-no-app',
      description: 'compiler cannot depend on app',
      fromGroups: ['compiler'],
      deny: ['wake_app'],
      decision,
      suggestion: 'invert the dependency',
    }],
    ...overrides,
  }
}

test('rejects a forbidden compiler to app dependency', () => {
  const packages = new Map([
    ['wake_common', new Set()],
    ['wake_ecma_parser', new Set(['wake_common', 'wake_app'])],
    ['wake_app', new Set()],
  ])
  const errors = validatePolicy({ policy: policy(), packages, adrRecords: activeAdrRecords })
  assert(errors.some((error) => error.includes('[compiler-no-app] wake_ecma_parser -> wake_app')))
})

test('expands allow-only groups and rejects dependencies outside the declared layer', () => {
  const packages = new Map([
    ['wake_common', new Set()],
    ['wake_ecma_parser', new Set(['wake_common'])],
    ['wake_app', new Set(['wake_ecma_parser'])],
  ])
  const layered = policy({
    groups: { compiler: ['wake_common', 'wake_ecma_parser'] },
    rules: [{
      id: 'app-only-compiler',
      description: 'app test boundary',
      from: ['wake_app'],
      allowOnlyGroups: ['compiler'],
      decision,
      suggestion: 'use the compiler layer',
    }],
  })
  assert.deepEqual(validatePolicy({ policy: layered, packages, adrRecords: activeAdrRecords }), [])

  packages.get('wake_app').add('wake_app')
  const errors = validatePolicy({ policy: layered, packages, adrRecords: activeAdrRecords })
  assert(errors.some((error) => error.includes('[app-only-compiler] wake_app -> wake_app')))
})

test('repository policy rejects foundation, parser, and shell boundary regressions', () => {
  const repositoryPolicy = JSON.parse(readWorkspace('engineering/architecture-boundaries.json'))
  const packages = new Map(repositoryPolicy.crates.map((name) => [name, new Set()]))
  packages.set('wake_transform_aot_dom', new Set(['wake_common', 'wake_ecma_ast', 'wake_ecma_semantic', 'wake_transform']))
  packages.set('wake_browser', new Set(['wake_bundler', 'wake_common', 'wake_resolver', 'wake_federation_contract', 'wake_federation_build']))
  packages.set('wake_federation_build', new Set(['wake_bundler', 'wake_federation_contract', 'wake_dependency_center']))
  packages.get('wake_common').add('wake_css')
  packages.get('wake_ecma_parser').add('wake_ecma_semantic')
  packages.get('wake_cli').add('wake_bundler')

  const errors = validatePolicy({
    policy: repositoryPolicy,
    packages,
    adrRecords: activeAdrRecords,
  })
  assert(errors.some((error) => error.includes('[common-is-workspace-foundation] wake_common -> wake_css')))
  assert(errors.some((error) => error.includes('[parser-does-not-own-semantic] wake_ecma_parser -> wake_ecma_semantic')))
  assert(errors.some((error) => error.includes('[shells-use-app-or-compiler] wake_cli -> wake_bundler')))
})

function repositoryPackageFixture() {
  const repositoryPolicy = JSON.parse(readWorkspace('engineering/architecture-boundaries.json'))
  const packages = new Map(repositoryPolicy.crates.map((name) => [name, new Set()]))
  packages.set('wake_transform_aot_dom', new Set(['wake_common', 'wake_ecma_ast', 'wake_ecma_semantic', 'wake_transform']))
  packages.set('wake_browser', new Set(['wake_bundler', 'wake_common', 'wake_resolver', 'wake_federation_contract', 'wake_federation_build']))
  packages.set('wake_federation_build', new Set(['wake_bundler', 'wake_federation_contract', 'wake_dependency_center']))
  packages.set('wake_lint_core', new Set(['wake_common', 'wake_ecma_ast', 'wake_ecma_parser', 'wake_ecma_semantic', 'wake_graph', 'wake_typescript_checker']))
  packages.get('wake_compiler_core').add('wake_ecma_parser')
  packages.get('wake_compiler_core').add('wake_ecma_minify')
  packages.get('wake_compiler_core').add('wake_ecma_codegen')
  packages.get('wake_compiler').add('wake_compiler_core')
  packages.get('wake_tsdoc').add('wake_ecma_parser')
  packages.get('wake_test').add('wake_test_contract')
  packages.get('wake_test_host').add('wake_test_contract')
  packages.get('wake_test_host').add('wake_test')
  packages.get('wake_app').add('wake_test_contract')
  packages.set('wake_cli', new Set(['wake_app', 'wake_common']))
  packages.set('wake_node', new Set(['wake_app', 'wake_common', 'wake_cli', 'napi']))
  packages.set('wake_launcher', new Set(['libloading']))
  return { policy: repositoryPolicy, packages, adrRecords: activeAdrRecords }
}

test('Rust transform contracts stay independent of implementations and product hosts', () => {
  for (const [source, dependency] of [
    ['wake_transform', 'wake_transform_jsx'],
    ['wake_transform_jsx', 'wake_ecma_parser'],
    ['wake_typescript_checker', 'wake_ecma_parser'],
    ['wake_transform', 'wake_transform_typescript'],
    ['wake_transform_typescript', 'wake_ecma_parser'],
    ['wake_transform', 'wake_transform_aot_dom'],
    ['wake_transform', 'wake_transform_css_in_js'],
    ['wake_transform_aot_dom', 'wake_ecma_minify'],
    ['wake_transform_css_in_js', 'wake_bundler'],
  ]) {
    const fixture = repositoryPackageFixture()
    fixture.packages.get(source).add(dependency)
    const edge = source + ' -> ' + dependency
    assert(validatePolicy(fixture).some(error => error.includes('] ' + edge + ':')), edge)
  }
})

test('only the Node artifact may compose the Rust CLI and the native launcher stays independent', () => {
  const fixture = repositoryPackageFixture()
  const { policy, packages } = fixture
  assert.deepEqual(validatePolicy(fixture), [])
  const shells = ['wake_cli', 'wake_launcher', 'wake_node']
  assert.deepEqual([...policy.groups.shells].sort(), shells)
  assert.deepEqual([...policy.groups.nonShells].sort(), policy.crates.filter(name => !shells.includes(name)).sort())
  const deny = (source, dependency) => {
    packages.get(source).add(dependency)
    const errors = validatePolicy(fixture)
    assert(errors.some(error => error.includes('] ' + source + ' -> ' + dependency + ':')), source + ' -> ' + dependency)
    packages.get(source).delete(dependency)
  }
  for (const shell of shells) {
    assert(policy.groups.productEdges.includes(shell))
    for (const caller of ['wake_app', 'wake_dev_server', ...shells]) {
      if (caller === shell || (caller === 'wake_node' && shell === 'wake_cli')) continue
      deny(caller, shell)
    }
    deny(shell, 'wake_bundler')
  }
  for (const dependency of ['wake_app', 'wake_common', 'napi', 'clap']) deny('wake_launcher', dependency)
  const launcher = policy.rules.find(rule => rule.id === 'launcher-loads-only-the-local-engine')
  launcher.allowOnlyExternal.push('wake_app')
  assert(validatePolicy(fixture).some(error => error.includes('allowOnlyExternal must list external package names')))
  launcher.allowOnlyExternal.pop()
  packages.get('wake_node').delete('wake_cli')
  assert(validatePolicy(fixture).some(error => error.includes('wake_node must directly depend on wake_cli')))

  const packageTrees = new Map([
    ['wake_launcher', new Set(['wake_launcher', 'libloading'])],
    ['wake_cli', new Set(['wake_cli', 'wake_app'])],
  ])
  assert.deepEqual(validateCargoTreeRules({ policy, packageTrees }), [])
  for (const [source, dependencies] of packageTrees) {
    dependencies.add('napi-sys')
    assert(validateCargoTreeRules({ policy, packageTrees }).some(error =>
      error.includes(source + ' transitive cargo tree contains forbidden package napi-sys')))
  }
  packageTrees.get('wake_launcher').add('deno_core')
  assert(validateCargoTreeRules({ policy, packageTrees }).some(error =>
    error.includes('wake_launcher transitive cargo tree contains forbidden package deno_core')))
})

test('repository policy keeps the public compiler facade above one pure backend', () => {
  const fixture = repositoryPackageFixture()
  const { packages } = fixture
  assert.deepEqual(validatePolicy(fixture), [])

  packages.get('wake_compiler_core').add('wake_bundler')
  packages.get('wake_compiler').add('wake_ecma_parser')
  const errors = validatePolicy(fixture)
  assert(errors.some((error) => error.includes('[compiler-core-owns-pure-module-phases] wake_compiler_core -> wake_bundler')))
  assert(errors.some((error) => error.includes('[compiler-facade-depends-on-core-only] wake_compiler -> wake_ecma_parser')))
})

test('repository policy keeps browser policy above the driver', () => {
  const fixture = repositoryPackageFixture()
  const { packages } = fixture
  packages.get('wake_test').add('wake_test_browser')
  assert.deepEqual(validatePolicy(fixture), [])

  packages.get('wake_test_browser').add('wake_test')
  const errors = validatePolicy(fixture)
  assert(errors.some((error) => error.includes('[browser-driver-does-not-own-tests] wake_test_browser -> wake_test')))
})

test('repository policy separates the test contract, runner, host, and app', () => {
  const fixture = repositoryPackageFixture()
  const { packages } = fixture
  assert.deepEqual(validatePolicy(fixture), [])

  packages.get('wake_app').add('wake_test')
  packages.get('wake_test_contract').add('wake_common')
  packages.get('wake_test_host').delete('wake_test_contract')
  const errors = validatePolicy(fixture)
  assert(errors.some((error) => error.includes('[app-uses-test-contract-not-runner] wake_app -> wake_test')))
  assert(errors.some((error) => error.includes('[test-contract-is-data-only] wake_test_contract -> wake_common')))
  assert(errors.some((error) => error.includes('[test-host-owns-session-isolation-only] wake_test_host must directly depend on wake_test_contract')))
})

test('parses prefix-free Cargo tree output without depending on platform paths', () => {
  const packages = parseCargoTreePackages([
    'wake_cli v0.1.21 (C:\\repo\\crates\\wake_cli)',
    'wake_app v0.1.21 (/repo/crates/wake_app)',
    'deno_core v0.410.0',
    'v8 v150.4.0 (*)',
    '[build-dependencies]',
    '',
  ].join('\n'))
  assert.deepEqual(packages, new Set(['wake_cli', 'wake_app', 'deno_core', 'v8']))
})

test('Cargo tree rules reject engine leakage and require the authoritative host path', () => {
  const treePolicy = {
    groups: { shells: ['wake_cli', 'wake_node'] },
    cargoTreeRules: [
      {
        id: 'shells-no-engine',
        description: 'shell closure is engine-free',
        fromGroups: ['shells'],
        denyPackages: ['wake_test', 'deno_core', 'v8'],
        suggestion: 'spawn the host',
      },
      {
        id: 'host-has-runner',
        description: 'host owns execution',
        from: ['wake_test_host'],
        requirePackages: ['wake_test_contract', 'wake_test', 'deno_core', 'v8'],
        suggestion: 'link the authoritative runner',
      },
    ],
  }
  const packageTrees = new Map([
    ['wake_cli', new Set(['wake_cli', 'wake_app', 'wake_test_contract'])],
    ['wake_node', new Set(['wake_node', 'wake_app', 'wake_test_contract'])],
    ['wake_test_host', new Set(['wake_test_host', 'wake_test_contract', 'wake_test', 'deno_core', 'v8'])],
  ])
  assert.deepEqual(validateCargoTreeRules({ policy: treePolicy, packageTrees }), [])

  packageTrees.get('wake_cli').add('deno_core')
  packageTrees.get('wake_test_host').delete('wake_test_contract')
  const errors = validateCargoTreeRules({ policy: treePolicy, packageTrees })
  assert(errors.some((error) => error.includes('[shells-no-engine] wake_cli transitive cargo tree contains forbidden package deno_core')))
  assert(errors.some((error) => error.includes('[host-has-runner] wake_test_host transitive cargo tree is missing required package wake_test_contract')))
})

test('rejects malformed Cargo tree rules before invoking Cargo', () => {
  const malformed = policy({
    cargoTreeRules: [{
      id: 'bad-tree-rule',
      description: 'invalid tree rule',
      from: ['missing_crate'],
      denyPackages: ['v8', 'v8'],
      requirePackages: ['v8'],
      decision,
      suggestion: 'fix the rule',
    }],
  })
  const packages = new Map([
    ['wake_common', new Set()],
    ['wake_ecma_parser', new Set()],
    ['wake_app', new Set()],
  ])
  const errors = validatePolicy({ policy: malformed, packages, adrRecords: activeAdrRecords })
  assert(errors.some((error) => error.includes('references unknown crate missing_crate')))
  assert(errors.some((error) => error.includes('denyPackages contains duplicates')))
  assert(errors.some((error) => error.includes('package v8 cannot be both denied and required')))
})

const cratesIo = 'registry+https://github.com/rust-lang/crates.io-index'
const npmIntegrity = 'sha512-PWaYA1L/q9u2u7xYQi+Y3L3Yfnie7XyLeaJICV1MGD6LprsBxcAqGjYyr0eY3p+QdsA+x/Irkt4Qif8D63+Sbw=='

function cargoFixture(root) {
  const commonId = 'wake_common 0.1.0'
  const vmId = 'wake_ecma_vm 0.1.0'
  return {
    metadata: {
      workspace_members: [commonId, vmId],
      packages: [
        {
          id: commonId,
          name: 'wake_common',
          version: '0.1.0',
          manifest_path: join(root, 'crates', 'wake_common', 'Cargo.toml'),
          dependencies: [],
        },
        {
          id: vmId,
          name: 'wake_ecma_vm',
          version: '0.1.0',
          manifest_path: join(root, 'crates', 'wake_ecma_vm', 'Cargo.toml'),
          dependencies: [
            { name: 'wake_common', source: null, req: '*', path: join(root, 'crates', 'wake_common') },
            { name: 'deno_core', source: cratesIo, req: '=0.410.0', path: null },
          ],
        },
      ],
    },
    lockText: `# generated\nversion = 4\n\n[[package]]\nname = "wake_common"\nversion = "0.1.0"\n\n[[package]]\nname = "wake_ecma_vm"\nversion = "0.1.0"\n\n[[package]]\nname = "deno_core"\nversion = "0.410.0"\nsource = "${cratesIo}"\nchecksum = "${'a'.repeat(64)}"\n`,
    policy: {
      lockfileVersion: 4,
      allowedRegistrySources: [cratesIo],
      exactPackages: { deno_core: '0.410.0' },
      exclusiveOwners: { deno_core: ['wake_ecma_vm'] },
    },
  }
}

function clone(value) {
  return JSON.parse(JSON.stringify(value))
}

test('Cargo provenance accepts crates.io locks and first-party workspace paths', () => {
  const root = join(tmpdir(), 'wake-provenance-cargo')
  const fixture = cargoFixture(root)
  assert.equal(parseCargoLock(fixture.lockText).packages.length, 3)
  assert.deepEqual(validateCargoProvenance({ ...fixture, repoRoot: root }), [])
  assert.deepEqual(validateCargoManifestSources({
    repoRoot: root,
    workspacePaths: [join(root, 'crates', 'wake_common')],
    manifests: new Map([[
      join(root, 'fuzz', 'Cargo.toml'),
      '[dependencies]\nwake_common = { path = "../crates/wake_common" }\n',
    ]]),
  }), [])
})

test('Cargo provenance rejects external paths, git sources, missing checksums, and wrong owners', () => {
  const root = join(tmpdir(), 'wake-provenance-cargo-invalid')
  const base = cargoFixture(root)

  const externalPath = clone(base.metadata)
  externalPath.packages[0].dependencies.push({
    name: 'third_party',
    source: null,
    req: '*',
    path: join(root, 'vendor', 'third_party'),
  })
  assert(validateCargoProvenance({ ...base, metadata: externalPath, repoRoot: root })
    .some((error) => error.includes('cargo-path')))

  const wrongOwner = clone(base.metadata)
  wrongOwner.packages[0].dependencies.push({ name: 'deno_core', source: cratesIo, req: '=0.410.0', path: null })
  assert(validateCargoProvenance({ ...base, metadata: wrongOwner, repoRoot: root })
    .some((error) => error.includes('cargo-owner')))

  const gitSource = clone(base.metadata)
  gitSource.packages[1].dependencies[1].source = 'git+https://example.invalid/deno_core'
  assert(validateCargoProvenance({ ...base, metadata: gitSource, repoRoot: root })
    .some((error) => error.includes('cargo-source')))

  const missingChecksum = base.lockText.replace(`checksum = "${'a'.repeat(64)}"`, '')
  assert(validateCargoProvenance({ ...base, lockText: missingChecksum, repoRoot: root })
    .some((error) => error.includes('SHA-256 checksum')))

  const sourceFreeThirdParty = base.lockText
    .replace(`source = "${cratesIo}"\n`, '')
    .replace(`checksum = "${'a'.repeat(64)}"\n`, '')
  assert(validateCargoProvenance({ ...base, lockText: sourceFreeThirdParty, repoRoot: root })
    .some((error) => error.includes('is not a workspace member')))

  const manifestErrors = validateCargoManifestSources({
    repoRoot: root,
    workspacePaths: [join(root, 'crates', 'wake_common')],
    manifests: new Map([[
      join(root, 'fuzz', 'Cargo.toml'),
      '[dependencies]\nthird_party = { path = "../vendor/third_party" }\nremote = { git = "https://example.invalid/repo" }\n',
    ]]),
  })
  assert(manifestErrors.some((error) => error.includes('cargo-path')))
  assert(manifestErrors.some((error) => error.includes('cargo-source')))
})

function yarnFixture() {
  const checksum = `10c0/${'a'.repeat(128)}`
  const platformName = '@crab-dev/wake-win32-x64-msvc'
  const platformPath = 'npm/wake-win32-x64-msvc'
  return {
    rootManifest: {
      name: 'wake-workspace',
      version: '0.1.0',
      packageManager: 'yarn@4.19.0',
      workspaces: ['npm/*'],
      dependencies: { widget: '19.2.8', other: '^1.0.0' },
    },
    workspaceManifests: new Map([
      ['npm/wake', {
        name: '@crab-dev/wake',
        version: '0.1.0',
        peerDependencies: { widget: '>=19.2.0 <20' },
        optionalDependencies: { [platformName]: '0.1.0' },
      }],
      [platformPath, {
        name: platformName,
        version: '0.1.0',
        os: ['win32'],
        cpu: ['x64'],
      }],
    ]),
    internalManifests: new Map([[platformPath, {
      name: platformName,
      version: '0.1.0',
      os: ['win32'],
      cpu: ['x64'],
    }]]),
    lock: {
      __metadata: { version: '10', cacheKey: '10c0' },
      '@crab-dev/wake@workspace:npm/wake': {
        version: '0.0.0-use.local',
        resolution: '@crab-dev/wake@workspace:npm/wake',
        linkType: 'soft',
      },
      [`${platformName}@workspace:${platformPath}`]: {
        version: '0.0.0-use.local',
        resolution: `${platformName}@workspace:${platformPath}`,
        linkType: 'soft',
      },
      'widget@npm:19.2.8': {
        version: '19.2.8',
        resolution: 'widget@npm:19.2.8',
        checksum,
      },
      'other@npm:^1.0.0': {
        version: '1.2.3',
        resolution: 'other@npm:1.2.3',
        checksum,
      },
    },
    policy: {
      lockfileVersion: 10,
      packageManager: 'yarn@4.19.0',
      allowedResolutionProtocols: ['npm:', 'workspace:', 'patch:'],
      internalWorkspacePackages: { [platformName]: platformPath },
      exactPackages: { widget: '19.2.8' },
    },
  }
}

test('Yarn provenance allows manifest ranges while the lock owns exact npm artifacts', () => {
  assert.deepEqual(validateYarnProvenance(yarnFixture()), [])
})

test('Yarn conformance matrices require each exact version to be declared and locked', () => {
  const fixture = yarnFixture()
  fixture.policy.exactPackages.widget = ['19.2.8', '19.3.0']
  fixture.workspaceManifests.set('fixtures/widget-19-3', {
    name: 'wake-widget-19-3-conformance', private: true,
    dependencies: { widget: '19.3.0' },
  })
  fixture.lock['widget@npm:19.3.0'] = {
    ...fixture.lock['widget@npm:19.2.8'], version: '19.3.0', resolution: 'widget@npm:19.3.0',
  }
  fixture.lock['wake-widget-19-3-conformance@workspace:fixtures/widget-19-3'] = {
    version: '0.0.0-use.local',
    resolution: 'wake-widget-19-3-conformance@workspace:fixtures/widget-19-3', linkType: 'soft',
  }
  assert.deepEqual(validateYarnProvenance(fixture), [])
  for (const versions of [[], ['^19.3.0'], ['19.3.0', '19.3.0']]) {
    fixture.policy.exactPackages.widget = versions
    assert(validateYarnProvenance(fixture).some(error => error.includes('distinct exact versions')))
  }
  fixture.policy.exactPackages.widget = ['19.2.8', '19.3.0']
  fixture.workspaceManifests.get('fixtures/widget-19-3').dependencies.widget = '^19.3.0'
  assert(validateYarnProvenance(fixture).some(error => error.includes('yarn-pin')))
  fixture.workspaceManifests.get('fixtures/widget-19-3').dependencies.widget = '19.3.0'
  delete fixture.lock['widget@npm:19.3.0']
  assert(validateYarnProvenance(fixture).some(error => error.includes('yarn-pin')))
  fixture.workspaceManifests.delete('fixtures/widget-19-3')
  assert(validateYarnProvenance(fixture).some(error => error.includes('no install-bearing')))
})

test('Yarn provenance owns platform packages through workspace locators', () => {
  const mismatchedPin = yarnFixture()
  mismatchedPin.workspaceManifests.get('npm/wake').optionalDependencies[
    '@crab-dev/wake-win32-x64-msvc'
  ] = '0.1.1'
  assert(validateYarnProvenance(mismatchedPin).some((error) => error.includes('must equal internal')))

  const retiredRootBridge = yarnFixture()
  retiredRootBridge.rootManifest.optionalDependencies = {}
  retiredRootBridge.rootManifest.optionalDependencies[
    '@crab-dev/wake-win32-x64-msvc'
  ] = 'file:npm/wake-win32-x64-msvc'
  assert(validateYarnProvenance(retiredRootBridge)
    .some((error) => error.includes('retired file: bridge')))

  const missingManifest = yarnFixture()
  missingManifest.internalManifests.clear()
  assert(validateYarnProvenance(missingManifest).some((error) => error.includes('must define')))
})

test('Yarn provenance rejects non-registry locators, corrupt locks, and false workspace locators', () => {
  const invalidLocator = yarnFixture()
  invalidLocator.rootManifest.dependencies.other = 'file:../other'
  assert(validateYarnProvenance(invalidLocator).some((error) => error.includes('yarn-source')))

  const badResolved = yarnFixture()
  badResolved.lock['widget@npm:19.2.8'].resolution = 'widget@git:https://example.invalid/widget'
  assert(validateYarnProvenance(badResolved).some((error) => error.includes('yarn-resolution')))

  const badChecksum = yarnFixture()
  badChecksum.lock['widget@npm:19.2.8'].checksum = 'sha1-deadbeef'
  assert(validateYarnProvenance(badChecksum).some((error) => error.includes('yarn-checksum')))

  const rangedLock = yarnFixture()
  rangedLock.lock['widget@npm:19.2.8'].version = '^19.2.8'
  assert(validateYarnProvenance(rangedLock).some((error) => error.includes('exact SemVer')))

  const falseLocator = yarnFixture()
  falseLocator.lock['@crab-dev/wake@workspace:npm/wake'].linkType = 'hard'
  assert(validateYarnProvenance(falseLocator).some((error) => error.includes('yarn-workspace')))

  const missingExactPin = yarnFixture()
  missingExactPin.rootManifest.dependencies.widget = '^19.2.8'
  assert(validateYarnProvenance(missingExactPin).some((error) => error.includes('yarn-pin')))
})

test('repository provenance rejects vendor trees, checked-in binaries, and networked build hooks', () => {
  const policy = {
    forbiddenTrackedPaths: ['vendor/**', 'crates/**/vendor/**'],
    forbiddenTrackedBinaryExtensions: ['.node'],
    networkFreeBuild: {
      forbiddenRustBuildScriptTokens: ['https://', 'reqwest::'],
      forbiddenNpmLifecycleScripts: ['preinstall', 'install', 'postinstall'],
      offlineCargoBuildFiles: ['.github/workflows/release-npm.yml'],
    },
  }
  const validFiles = [
    'crates/wake_node/build.rs',
    'package.json',
    '.github/workflows/release-npm.yml',
  ]
  const validSources = new Map([
    ['crates/wake_node/build.rs', 'fn main() { napi_build::setup(); }'],
    ['package.json', '{"scripts":{"build":"node build.mjs"}}'],
    [
      '.github/workflows/release-npm.yml',
      [
        '- run: cargo build --locked --offline',
        '- run: cargo test --locked --offline',
        '- run: cargo clippy --locked --offline',
        '  env:',
        '    CARGO_NET_OFFLINE: "true"',
      ].join('\n'),
    ],
  ])
  assert.deepEqual(validateRepositorySources({ files: validFiles, sources: validSources, policy }), [])

  const files = [
    ...validFiles,
    'vendor/deno_core-0.410.0/lib.rs',
    'crates/wake_js_runtime/vendor/happy-dom-20.11.6/index.js',
    'npm/wake/native.node',
  ]
  const sources = new Map(validSources)
  sources.set('crates/wake_node/build.rs', 'const URL: &str = "https://example.invalid/archive";')
  sources.set('package.json', '{"scripts":{"install":"node download.mjs"}}')
  sources.set(
    '.github/workflows/release-npm.yml',
    [
      '- run: cargo build --release',
      '- run: cargo test --workspace',
      '- run: cargo clippy --workspace',
    ].join('\n'),
  )
  const errors = validateRepositorySources({ files, sources, policy })
  assert(errors.some((error) => error.includes('vendor/deno_core')))
  assert(errors.some((error) => error.includes('happy-dom')))
  assert(errors.some((error) => error.includes('native.node')))
  assert(errors.some((error) => error.includes('cargo build must include --locked --offline')))
  assert(errors.some((error) => error.includes('cargo test must include --locked --offline')))
  assert(errors.some((error) => error.includes('cargo clippy must include --locked --offline')))
})

test('rejects an unregistered workspace crate', () => {
  const packages = new Map([
    ['wake_common', new Set()],
    ['wake_ecma_parser', new Set(['wake_common'])],
    ['wake_app', new Set()],
    ['wake_new', new Set()],
  ])
  const errors = validatePolicy({ policy: policy(), packages, adrRecords: activeAdrRecords })
  assert(errors.some((error) => error.includes('workspace crate wake_new is not registered')))
})

test('boundary policy requires an accepted decision in the validated index', () => {
  const packages = new Map([
    ['wake_common', new Set()],
    ['wake_ecma_parser', new Set(['wake_common'])],
    ['wake_app', new Set()],
  ])
  const proposed = new Map([['0044-architecture-decision-routing.md', indexed('proposed')]])
  const proposedErrors = validatePolicy({ policy: policy(), packages, adrRecords: proposed })
  assert(proposedErrors.some((error) => error.includes('must be accepted')))

  const unindexed = new Map([['0044-architecture-decision-routing.md', { status: 'accepted', indexed: false }]])
  const unindexedErrors = validatePolicy({ policy: policy(), packages, adrRecords: unindexed })
  assert(unindexedErrors.some((error) => error.includes('validated ADR index')))
})

test('rejects a boundary policy without an ADR', () => {
  const packages = new Map([
    ['wake_common', new Set()],
    ['wake_ecma_parser', new Set(['wake_common'])],
    ['wake_app', new Set()],
  ])
  const withoutDecision = policy({ decision: undefined, rules: [] })
  const errors = validatePolicy({ policy: withoutDecision, packages, adrRecords: activeAdrRecords })
  assert(errors.some((error) => error.includes('decision must reference an ADR')))
})

test('rejects invalid ADR status and a missing supersedes target', () => {
  const root = join(tmpdir(), `wake-architecture-${Date.now()}-${Math.random().toString(16).slice(2)}`)
  const decisionsDir = join(root, 'engineering', 'decisions')
  mkdirSync(decisionsDir, { recursive: true })
  writeFileSync(join(decisionsDir, '0001-first.md'), adrDocument({ number: '0001', title: 'First', status: 'invalid' }))
  writeFileSync(join(decisionsDir, '0002-second.md'), adrDocument({
    number: '0002',
    title: 'Second',
    supersedes: '- [ADR 0099](0099-missing.md)',
  }))
  writeFileSync(join(decisionsDir, 'README.md'), adrIndex([
    { domain: 'governance', number: '0001', title: 'First', filename: '0001-first.md', status: 'proposed' },
    { domain: 'governance', number: '0002', title: 'Second', filename: '0002-second.md', status: 'accepted' },
  ]))
  try {
    const result = validateAdrs({ repoRoot: root, decisionsDir })
    assert(result.errors.some((error) => error.includes('status must be proposed')))
    assert(result.errors.some((error) => error.includes('Supersedes target 0099-missing.md does not exist')))
  } finally {
    rmSync(root, { recursive: true, force: true })
  }
})

test('rejects duplicate ADR numbers', () => {
  const root = join(tmpdir(), `wake-architecture-${Date.now()}-${Math.random().toString(16).slice(2)}`)
  const decisionsDir = join(root, 'engineering', 'decisions')
  mkdirSync(decisionsDir, { recursive: true })
  writeFileSync(join(decisionsDir, '0001-first.md'), adrDocument({ number: '0001', title: 'First' }))
  writeFileSync(join(decisionsDir, '0001-second.md'), adrDocument({ number: '0001', title: 'Second' }))
  writeFileSync(join(decisionsDir, 'README.md'), adrIndex([
    { domain: 'governance', number: '0001', title: 'First', filename: '0001-first.md', status: 'accepted' },
    { domain: 'governance', number: '0001', title: 'Second', filename: '0001-second.md', status: 'accepted' },
  ]))
  try {
    const result = validateAdrs({ repoRoot: root, decisionsDir })
    assert(result.errors.some((error) => error.includes('ADR number 0001 duplicates')))
  } finally {
    rmSync(root, { recursive: true, force: true })
  }
})

test('accepts indexed full replacements and scoped amendments', () => {
  const root = join(tmpdir(), `wake-architecture-${Date.now()}-${Math.random().toString(16).slice(2)}`)
  const decisionsDir = join(root, 'engineering', 'decisions')
  mkdirSync(decisionsDir, { recursive: true })
  writeFileSync(join(decisionsDir, '0001-original.md'), adrDocument({
    number: '0001',
    title: 'Original',
    status: 'superseded',
    supersededBy: ['- Superseded by: [ADR 0003](0003-refinement.md)'],
  }))
  writeFileSync(join(decisionsDir, '0002-foundation.md'), adrDocument({
    number: '0002',
    title: 'Foundation',
    amendedBy: ['- Amended by: [ADR 0003](0003-refinement.md)'],
  }))
  writeFileSync(join(decisionsDir, '0003-refinement.md'), adrDocument({
    number: '0003',
    title: 'Refinement',
    supersedes: '- [ADR 0001](0001-original.md)',
    amends: '- [ADR 0002](0002-foundation.md): narrows the durable ownership rule',
  }))
  writeFileSync(join(decisionsDir, 'README.md'), adrIndex([
    { domain: 'governance', number: '0001', title: 'Original', filename: '0001-original.md', status: 'superseded' },
    { domain: 'governance', number: '0002', title: 'Foundation', filename: '0002-foundation.md', status: 'accepted' },
    { domain: 'governance', number: '0003', title: 'Refinement', filename: '0003-refinement.md', status: 'accepted' },
  ]))
  try {
    assert.deepEqual(validateAdrs({ repoRoot: root, decisionsDir }).errors, [])
  } finally {
    rmSync(root, { recursive: true, force: true })
  }
})

test('rejects ADR index omissions, duplicates, status drift, and invalid domains', () => {
  const root = join(tmpdir(), `wake-architecture-${Date.now()}-${Math.random().toString(16).slice(2)}`)
  const decisionsDir = join(root, 'engineering', 'decisions')
  mkdirSync(decisionsDir, { recursive: true })
  writeFileSync(join(decisionsDir, '0001-first.md'), adrDocument({ number: '0001', title: 'First' }))
  writeFileSync(join(decisionsDir, '0002-second.md'), adrDocument({ number: '0002', title: 'Second' }))
  writeFileSync(join(decisionsDir, 'README.md'), adrIndex([
    { domain: 'governance', number: '0001', title: 'First', filename: '0001-first.md', status: 'proposed' },
    { domain: 'compiler', number: '0001', title: 'First', filename: '0001-first.md', status: 'accepted' },
  ], testAdrDomains.map((domain) => domain === 'build' ? 'runtime' : domain)))
  try {
    const errors = validateAdrs({ repoRoot: root, decisionsDir }).errors
    assert(errors.some((error) => error.includes('appears more than once')))
    assert(errors.some((error) => error.includes('0002-second.md is missing')))
    assert(errors.some((error) => error.includes('status does not match')))
    assert(errors.some((error) => error.includes('domains must appear once')))
  } finally {
    rmSync(root, { recursive: true, force: true })
  }
})

test('rejects bad ADR dates, section order, relation cycles, and missing amendment scope', () => {
  const root = join(tmpdir(), `wake-architecture-${Date.now()}-${Math.random().toString(16).slice(2)}`)
  const decisionsDir = join(root, 'engineering', 'decisions')
  mkdirSync(decisionsDir, { recursive: true })
  writeFileSync(join(decisionsDir, '0001-first.md'), adrDocument({
    number: '0001',
    title: 'First',
    date: '2026-02-30',
    amendedBy: ['- Amended by: [ADR 0002](0002-second.md)'],
    amends: '- [ADR 0002](0002-second.md): creates a cycle',
  }))
  writeFileSync(join(decisionsDir, '0002-second.md'), adrDocument({
    number: '0002',
    title: 'Second',
    amendedBy: ['- Amended by: [ADR 0001](0001-first.md)', '- Amended by: [ADR 0003](0003-third.md)'],
    amends: '- [ADR 0001](0001-first.md): completes the cycle',
    sectionOrder: ['Decision', 'Context', 'Invariants', 'Evidence', 'Consequences', 'Validation', 'Supersedes', 'Amends', 'Removal plan'],
  }))
  writeFileSync(join(decisionsDir, '0003-third.md'), adrDocument({
    number: '0003',
    title: 'Third',
    amends: '- [ADR 0002](0002-second.md)',
  }))
  writeFileSync(join(decisionsDir, 'README.md'), adrIndex([
    { domain: 'governance', number: '0001', title: 'First', filename: '0001-first.md', status: 'accepted' },
    { domain: 'governance', number: '0002', title: 'Second', filename: '0002-second.md', status: 'accepted' },
    { domain: 'governance', number: '0003', title: 'Third', filename: '0003-third.md', status: 'accepted' },
  ]))
  try {
    const errors = validateAdrs({ repoRoot: root, decisionsDir }).errors
    assert(errors.some((error) => error.includes('valid ISO Date')))
    assert(errors.some((error) => error.includes('sections are out of order')))
    assert(errors.some((error) => error.includes('relations contain a cycle')))
    assert(errors.some((error) => error.includes('non-empty scope')))
  } finally {
    rmSync(root, { recursive: true, force: true })
  }
})

test('rejects non-accepted ADR relations, numbering gaps, malformed backlinks, and pseudo-relations', () => {
  const root = join(tmpdir(), `wake-architecture-${Date.now()}-${Math.random().toString(16).slice(2)}`)
  const decisionsDir = join(root, 'engineering', 'decisions')
  mkdirSync(decisionsDir, { recursive: true })
  writeFileSync(join(decisionsDir, '0000-reserved.md'), adrDocument({
    number: '0000',
    title: 'Reserved',
  }))
  writeFileSync(join(decisionsDir, '0001-retired.md'), adrDocument({
    number: '0001',
    title: 'Retired',
    status: 'rejected',
    amendedBy: [
      '- Amended by: [ADR 0003](0003-proposal.md)',
      '- amended by: [ADR 0003](0003-proposal.md)',
    ],
  }))
  writeFileSync(
    join(decisionsDir, '0003-proposal.md'),
    `${adrDocument({
      number: '0003',
      title: 'Proposal',
      status: 'proposed',
      amends: '- [ADR 0001](0001-retired.md): attempts to activate an unaccepted relation',
    })}\n## Related\n\n[ADR 0001](0001-retired.md)\n`,
  )
  writeFileSync(join(decisionsDir, 'README.md'), adrIndex([
    { domain: 'governance', number: '0000', title: 'Reserved', filename: '0000-reserved.md', status: 'accepted' },
    { domain: 'governance', number: '0001', title: 'Retired', filename: '0001-retired.md', status: 'rejected' },
    { domain: 'governance', number: '0003', title: 'Proposal', filename: '0003-proposal.md', status: 'proposed' },
  ]))
  try {
    const errors = validateAdrs({ repoRoot: root, decisionsDir }).errors
    assert(errors.some((error) => error.includes('ADR 0000 is reserved')))
    assert(errors.some((error) => error.includes('sequence is missing 0002')))
    assert(errors.some((error) => error.includes('only an accepted ADR may supersede or amend')))
    assert(errors.some((error) => error.includes('Amends target 0001-retired.md must have status accepted')))
    assert(errors.some((error) => error.includes('relation backlink metadata must use exact')))
    assert(errors.some((error) => error.includes('## Related is not an ADR relation')))
  } finally {
    rmSync(root, { recursive: true, force: true })
  }
})

test('repository policy accepts ADR 0044 only when it is accepted and indexed', () => {
  const packages = new Map([
    ['wake_common', new Set()],
    ['wake_ecma_parser', new Set(['wake_common'])],
    ['wake_app', new Set()],
  ])
  assert.deepEqual(validatePolicy({ policy: policy(), packages, adrRecords: activeAdrRecords }), [])
})

test('Wake exposes independent skills for design, compilation, bundling, DOM and measurement', () => {
  const repoRoot = workspaceRoot
  const skillsDir = join(repoRoot, '.agents', 'skills')
  for (const name of ['architect-wake', 'compiler-wake', 'bundler-wake', 'aot-dom-wake', 'performance-wake']) {
    assert.deepEqual(validateSkill({ repoRoot, skillDir: join(skillsDir, name) }), [], name)
  }
  assert.deepEqual(validateSkills({ repoRoot }), [])
})

test('skill discovery requires the architecture entry even with other valid skills', () => {
  const repoRoot = join(tmpdir(), `wake-discovery-${Date.now()}-${Math.random().toString(16).slice(2)}`)
  const skillsDir = join(repoRoot, '.agents', 'skills')
  try {
    const domain = join(skillsDir, 'example-wake')
    writeSkillFixture(domain, 'example-wake')
    assert.deepEqual(validateSkill({ repoRoot, skillDir: domain }), [])
    assert(validateSkills({ repoRoot }).some(error => error.includes('architect-wake')))
    writeSkillFixture(join(skillsDir, 'architect-wake'))
    assert.deepEqual(validateSkills({ repoRoot }), [])
  } finally {
    rmSync(repoRoot, { recursive: true, force: true })
  }
})

test('skill metadata alone cannot replace instructions', () => {
  const repoRoot = join(tmpdir(), `wake-entry-${Date.now()}-${Math.random().toString(16).slice(2)}`)
  const skillDir = join(repoRoot, '.agents', 'skills', 'example-wake')
  try {
    writeSkillFixture(skillDir, 'example-wake')
    const path = join(skillDir, 'SKILL.md')
    const header = readFileSync(path, 'utf8').split('\n---\n')[0]
    rmSync(join(skillDir, 'references'), { recursive: true, force: true })
    writeFileSync(path, header + '\n---\n  \n')
    assert(validateSkill({ repoRoot, skillDir }).some(error => error.includes('instructions')))
    writeFileSync(path, header + '\n---\nCompare cold and warm outputs.\n')
    assert.deepEqual(validateSkill({ repoRoot, skillDir }), [])
  } finally {
    rmSync(repoRoot, { recursive: true, force: true })
  }
})

test('skill validation rejects frontmatter drift, unsafe links, orphan references, and bad UI policy', () => {
  const root = join(tmpdir(), `wake-skill-${Date.now()}-${Math.random().toString(16).slice(2)}`)
  const skillDir = join(root, '.agents', 'skills', 'architect-wake')
  writeSkillFixture(skillDir)
  try {
    assert.deepEqual(validateSkill({ repoRoot: root, skillDir }), [])
    writeFileSync(join(skillDir, 'agents', 'openai.yaml'), [
      'interface:',
      '    display_name: "Wake architecture review"',
      '    short_description: "Evidence-based Wake architecture review"',
      '    default_prompt: "Use $architect-wake to review this architecture change."',
      'policy:',
      '    allow_implicit_invocation: true',
      '',
    ].join('\n'))
    assert.deepEqual(validateSkill({ repoRoot: root, skillDir }), [])
    writeSkillFixture(skillDir)
    writeFileSync(
      join(skillDir, 'SKILL.md'),
      readFileSync(join(skillDir, 'SKILL.md'), 'utf8')
        .replace('name: architect-wake', 'name: wrong-name')
        .replace(
          'description: Review durable Wake architecture decisions and machine boundaries.',
          'description: 123456789012345678901234567890',
        )
        .concat('\n[unsafe](../../../outside.md)\n'),
    )
    writeFileSync(join(skillDir, 'references', 'orphan.md'), '# Orphan\n')
    writeFileSync(join(skillDir, 'agents', 'openai.yaml'), [
      'interface:',
      '  display_name: "Wake architecture review"',
      '  short_description: 123456789012345678901234567890',
      '  default_prompt: "Review this architecture change."',
      'policy:',
      '  allow_implicit_invocation: "true"',
      '',
    ].join('\n'))

    const errors = validateSkill({ repoRoot: root, skillDir })
    assert(errors.some((error) => error.includes('must match directory')))
    assert(errors.some((error) => error.includes('description must be a YAML string')))
    assert(errors.some((error) => error.includes('escapes the skill directory')))
    assert(errors.some((error) => error.includes('not reachable from SKILL.md')))
    assert(errors.some((error) => error.includes('short_description must be a quoted string')))
    assert(errors.some((error) => error.includes('default_prompt must mention')))
    assert(errors.some((error) => error.includes('allow_implicit_invocation must be a boolean')))

    writeFileSync(join(skillDir, 'agents', 'openai.yaml'), [
      'interface:',
      '  display_name: "Wake architecture review"',
      '  short_description: "Evidence-based Wake architecture review"',
      '  default_prompt: "Use $architect-wake to review this architecture change."',
      'policy:',
      '  allow_implicit_invocation: false',
      '',
    ].join('\n'))
    assert(validateSkill({ repoRoot: root, skillDir })
      .some((error) => error.includes('architect-wake must enable implicit invocation')))

    writeFileSync(join(skillDir, 'agents', 'openai.yaml'), [
      'interface:',
      '  display_name: "Wake architecture review"',
      '  display_name: "Duplicate Wake architecture review"',
      '  short_description: "Evidence-based Wake architecture review"',
      '  default_prompt: "Use $architect-wake to review this architecture change."',
      'policy:',
      '  allow_implicit_invocation: true',
      '  allow_implicit_invocation: false',
      '',
    ].join('\n'))
    const duplicateFieldErrors = validateSkill({ repoRoot: root, skillDir })
    assert(duplicateFieldErrors.some((error) => error.includes('interface.display_name must appear exactly once')))
    assert(duplicateFieldErrors.some((error) => error.includes('policy.allow_implicit_invocation must appear exactly once')))

    writeFileSync(join(skillDir, 'agents', 'openai.yaml'), [
      'interface:',
      '  display_name: "Wake architecture review"',
      '  short_description: "Evidence-based Wake architecture review"',
      '  default_prompt: "Use $architect-wake to review this architecture change."',
      'interface: {display_name: "Duplicate Wake architecture review", short_description: "Evidence-based Wake architecture review", default_prompt: "Use $architect-wake to review this architecture change."}',
      'policy:',
      '  allow_implicit_invocation: true',
      'policy: {allow_implicit_invocation: false}',
      '',
    ].join('\n'))
    const duplicateBlockErrors = validateSkill({ repoRoot: root, skillDir })
    assert(duplicateBlockErrors.some((error) => error.includes('interface must appear exactly once')))
    assert(duplicateBlockErrors.some((error) => error.includes('policy must appear exactly once')))

    writeFileSync(join(skillDir, 'agents', 'openai.yaml'), [
      'interface:',
      '  display_name: "Wake architecture review"',
      '  "display_name": "Quoted duplicate Wake architecture review"',
      '  short_description: "Evidence-based Wake architecture review"',
      '  default_prompt: "Use $architect-wake to review this architecture change."',
      'policy:',
      '  allow_implicit_invocation: true',
      '  "allow_implicit_invocation": false',
      '"policy":',
      '  allow_implicit_invocation: false',
      '',
    ].join('\n'))
    const quotedKeyErrors = validateSkill({ repoRoot: root, skillDir })
    assert(quotedKeyErrors.some((error) => error.includes('mapping keys must use unquoted plain scalars')))

    writeSkillFixture(skillDir)
    writeFileSync(
      join(skillDir, 'SKILL.md'),
      readFileSync(join(skillDir, 'SKILL.md'), 'utf8')
        .replace('name: architect-wake', '"name": wrong-name\nname: architect-wake'),
    )
    assert(validateSkill({ repoRoot: root, skillDir })
      .some((error) => error.includes('mapping keys must use unquoted plain scalars')))

    writeSkillFixture(skillDir)
    rmSync(join(skillDir, 'references', 'orphan.md'), { force: true })
    writeFileSync(
      join(skillDir, 'SKILL.md'),
      readFileSync(join(skillDir, 'SKILL.md'), 'utf8')
        .replace('description: Review durable Wake architecture decisions and machine boundaries.', [
          'description: Review durable Wake architecture decisions and machine boundaries.',
          'metadata: |',
          '  "example": ordinary block-scalar text',
          '  <<: ordinary block-scalar text',
        ].join('\n')),
    )
    assert.deepEqual(validateSkill({ repoRoot: root, skillDir }), [])

    writeSkillFixture(skillDir)
    writeFileSync(
      join(skillDir, 'SKILL.md'),
      readFileSync(join(skillDir, 'SKILL.md'), 'utf8')
        .replace('description: Review durable Wake architecture decisions and machine boundaries.', [
          'description: Review durable Wake architecture decisions and machine boundaries.',
          'metadata:',
          '  examples:',
          '    - |',
          '      "example": ordinary sequence block-scalar text',
          '      <<: ordinary sequence block-scalar text',
        ].join('\n')),
    )
    assert.deepEqual(validateSkill({ repoRoot: root, skillDir }), [])

    for (const scalar of ['.5', '1.', '1:20']) {
      writeSkillFixture(skillDir)
      writeFileSync(
        join(skillDir, 'SKILL.md'),
        readFileSync(join(skillDir, 'SKILL.md'), 'utf8')
          .replace('description: Review durable Wake architecture decisions and machine boundaries.', `description: ${scalar}`),
      )
      assert(validateSkill({ repoRoot: root, skillDir })
        .some((error) => error.includes('description must be a YAML string')))
    }

    writeSkillFixture(skillDir)
    assert.deepEqual(validateSkill({ repoRoot: root, skillDir }), [])
    writeFileSync(join(skillDir, 'agents', 'openai.yaml'), [
      'interface:',
      '  display_name: "Wake architecture review"',
      '  short_description: "Evidence-based Wake architecture review"',
      '  default_prompt: "Use $architect-wake to review this architecture change."',
      'defaults: &defaults',
      '  allow_implicit_invocation: false',
      'policy:',
      '  <<: *defaults',
      '  allow_implicit_invocation: true',
      '',
    ].join('\n'))
    const mergeKeyErrors = validateSkill({ repoRoot: root, skillDir })
    assert(mergeKeyErrors.some((error) => error.includes('mapping keys must use unquoted plain scalars')))

    writeSkillFixture(skillDir)
    writeFileSync(
      join(skillDir, 'SKILL.md'),
      readFileSync(join(skillDir, 'SKILL.md'), 'utf8')
        .replace('description: Review durable Wake architecture decisions and machine boundaries.', [
          '? description',
          ': Review durable Wake architecture decisions and machine boundaries.',
        ].join('\n')),
    )
    assert(validateSkill({ repoRoot: root, skillDir })
      .some((error) => error.includes('mapping keys must use unquoted plain scalars')))
  } finally {
    rmSync(root, { recursive: true, force: true })
  }
})

test('Crab legacy CSS compatibility is a parser-owned resolution target', () => {
  const loader = readWorkspace('crates/wake_bundler/src/loader.rs')
  const incremental = rustModuleSource('crates/wake_bundler/src/incremental')

  assert.doesNotMatch(loader, /\bmigrate_crab_component_css_runtime\b/)
  assert.doesNotMatch(
    loader,
    /\.replace\s*\(/,
    'loader source bytes must not be rewritten for dependency compatibility (ADR 0035)',
  )
  const styles = readWorkspace('crates/wake_transform_auto_import_style/src/lib.rs')
  assert.match(styles, /pub fn crab_component_package_dir[^{}]*\{\s*let \(root, name\) = entry\(fs, path\)\?;\s*matches_package\(CRAB, &name\)\.then_some\(root\)/)
  assert.match(styles, /pub fn resolve_with[\s\S]*?let \(root, name\) = entry\(fs, path\)\?;/)
  assert.match(loader, /associated_style: match[\s\S]*?\.resolve_with\(fs, path,/)
  assert.doesNotMatch(styles, /source\.push_str\(/, 'style discovery must leave JavaScript source intact')
  assert.match(
    incremental,
    /fn crab_component_dependency_resolution_target[\s\S]*?DependencyKind::Import[\s\S]*?DependencyKind::ExportFrom[\s\S]*?DependencyKind::Require/,
  )
  assert.match(
    incremental,
    /let fs = self\.fs\.as_ref\(\);\s*let crab_entry = std::cell::LazyCell::new\(move \|\| \{\s*wake_transform_auto_import_style::crab_component_package_dir\(\s*fs,\s*&module\.path,?\s*\)\s*\.is_some\(\)[\s\S]*?crab_component_dependency_resolution_target\(\|\| \*crab_entry, dep\)/,
    'style discovery and resolution compatibility must share one manifest-backed entry predicate',
  )
  assert.match(
    incremental,
    /resolve_internal_package_with_profile\(\s*&request\.resolution_specifier,/,
    'the host-owned bridge target must bypass source aliases while retaining issuer package policy',
  )
  assert.match(
    incremental,
    /dep_ids\.push\(ResolvedModuleRequest\s*\{\s*request:\s*ModuleRequestKey::new\(\s*dep\.specifier\.clone\(\),\s*dep\.kind\.into\(\),?\s*\),\s*module_id:\s*did,?\s*\}\)/,
    'ModuleRec/codegen identity must retain the source specifier',
  )
})

test('Docs page metadata is rendered from one finalized typed plan', () => {
  const docs = readWorkspace('crates/wake_docs/src/lib.rs')
  const production = beforeCfgTestModule(docs, 'crates/wake_docs/src/lib.rs')

  assert.match(
    production,
    /struct CompiledPage\s*\{[\s\S]{0,420}route:\s*RouteInfo,[\s\S]{0,420}module_plan:\s*PageModulePlan/,
    'a compiled page must retain typed route state and an unrendered module plan',
  )
  assert.match(
    production,
    /apply_navigation\(&source_dir,\s*&mut pages\)\?[\s\S]{0,1800}for \((?:_|path), page\) in &pages \{[\s\S]{0,240}page\.render_module\(\)/,
    'page code and maps must render only after navigation has finalized route metadata',
  )
  assert.doesNotMatch(production, /\bfn\s+sync_page_metadata\b/)
  assert.doesNotMatch(
    production,
    /\.find\(\s*["']export const __wakeMeta/,
    'generated page modules must never be searched for a metadata text marker (ADR 0038)',
  )
})

test('generated Docs generations serialize one complete transaction across processes', () => {
  const docs = readWorkspace('crates/wake_docs/src/lib.rs')
  const tests = readWorkspace('crates/wake_docs/src/tests.rs')
  const lockStart = docs.indexOf('fn acquire_generation_commit_lock(')
  const lockEnd = docs.indexOf('\nfn insert_generation_file(', lockStart)
  assert.ok(lockStart >= 0 && lockEnd > lockStart, 'the generated Docs lock must remain inspectable')
  const lock = docs.slice(lockStart, lockEnd)
  assert.match(docs, /GENERATION_COMMIT_LOCK_FILE:\s*&str\s*=\s*"\.wake-docs-generation\.lock"/)
  assert.match(lock, /\.create\(true\)[\s\S]*?\.truncate\(false\)/)
  assert.match(lock, /file\.try_lock\(\)/, 'the generation transaction must use an OS lock')
  assert.match(lock, /GENERATION_COMMIT_LOCK_TIMEOUT/)
  assert.match(lock, /validate_generation_commit_lock_shape\(&lock_path\)/)
  assert.match(lock, /same_file::Handle::from_file[\s\S]*?same_file::Handle::from_path/)

  const publishStart = docs.indexOf('fn publish_generation_with_ops(')
  const publishEnd = docs.indexOf('\nfn vacant_generation_sibling(', publishStart)
  assert.ok(publishStart >= 0 && publishEnd > publishStart, 'Docs publication must remain inspectable')
  const publish = docs.slice(publishStart, publishEnd)
  const processLockAt = publish.indexOf('GENERATION_TRANSACTION_LOCK')
  const projectLockRootAt = publish.indexOf('let lock_root = project_root.join(".wake")')
  const osLockAt = publish.indexOf('acquire_generation_commit_lock(&lock_root)?')
  const inspectAt = publish.indexOf('let previous = inspect_generation_tree(generated_dir)?')
  const stageAt = publish.indexOf('.prefix(".wake-docs-next-")')
  const backupAt = publish.indexOf('ops.rename(generated_dir, &path)')
  const installAt = publish.indexOf('ops.rename(stage.path(), generated_dir)')
  const cleanupAt = publish.indexOf('ops.remove_tree(backup)')
  assert.ok(
    processLockAt >= 0
      && projectLockRootAt > processLockAt
      && osLockAt > projectLockRootAt
      && inspectAt > osLockAt
      && stageAt > inspectAt
      && backupAt > stageAt
      && installAt > backupAt
      && cleanupAt > installAt,
    'inspect, stage, replace, rollback, and cleanup must remain inside both commit guards',
  )
  assert.match(tests, /fn generated_docs_publication_waits_for_a_separate_process_commit_lock\s*\(/)
  assert.match(tests, /let sibling_target = root\.join\("\.wake\/candidate\/docs\/generated"\)/)
  assert.match(docs, /\.windows\(2\)[\s\S]{0,360}\.count\(\)[\s\S]{0,40}== 1/)
  assert.match(tests, /fn nested_generated_docs_namespace_is_rejected_before_writing\s*\(/)
  assert.match(
    docs,
    /fs::create_dir\(&current\)[\s\S]{0,260}ErrorKind::AlreadyExists[\s\S]{0,320}metadata_is_link_or_reparse_point/,
    'concurrent first publication must join a safely created project lock directory',
  )
  assert.match(tests, /fn concurrent_first_generation_directory_creation_is_idempotent\s*\(/)
})

test('exact-file products use one input-disjoint publication transaction', () => {
  const output = readWorkspace('crates/wake_app/src/output.rs')
  const app = readWorkspace('crates/wake_app/src/lib.rs')
  const library = readWorkspace('crates/wake_app/src/library.rs')
  const tsdoc = readWorkspace('crates/wake_tsdoc/src/lib.rs')

  assert.match(output, /pub\(super\) fn publish_exact_outputs\s*\(/)
  const prepare = /^fn prepare_output_file\([\s\S]*?^\}/m.exec(app)?.[0]
  assert.ok(prepare, 'the shared staging helper must remain inspectable')
  assert.match(prepare, /\.prefix\(prefix\)\s*\.tempfile_in\(parent\)[\s\S]*?\.write_all\(bytes\)[\s\S]*?temporary\.flush\(\)[\s\S]*?temporary\.as_file\(\)\.sync_all\(\)/)
  assert.match(output, /\.prefix\("\.wake-exact-backup-"\)/)
  assert.match(output, /fn rollback_exact_outputs\s*\(/)
  assert.match(output, /same_file::Handle::from_path/)
  assert.match(output, /left\.lexical == right\.lexical[\s\S]*?left\.physical\(\) == right\.physical\(\)/)
  assert.match(output, /self\.distinct_physical\.as_deref\(\)\.unwrap_or\(&self\.lexical\)/)
  assert.doesNotMatch(
    output,
    /fn remove\s*\(/,
    'an exact outfile cannot infer ownership of a stale companion from its filename',
  )

  const finishBundle = /fn finish_bundle\s*\([\s\S]*?\n}\r?\n\r?\nfn rewrite_source_map_file/.exec(app)?.[0]
  assert.ok(finishBundle, 'finish_bundle must remain a bounded application-layer operation')
  assert.match(finishBundle, /let mut candidates = vec!\[ExactOutput::write\(/)
  assert.match(finishBundle, /candidates\.push\(ExactOutput::write\(map_path, map\.as_bytes\(\)\)\)/)
  assert.match(
    finishBundle,
    /cancellation\.commit\(\|\| \{\s*output::publish_bundle_outputs\(&candidates, protected_inputs, \|\| (?:\{\s*)?finish_cache\(&mut output\)(?:\s*\})?\)\s*\}\)/,
    'bundle code and source-map publication must remain inside the cancellation commit fence',
  )
  assert.doesNotMatch(finishBundle, /\batomic_write\s*\(/)
  assert.match(app, /RecordingFileSystem::new\(prepared\.generation\.file_system\(\)\)/)
  assert.match(output, /fn publish_bundle_outputs\([\s\S]*?publish_exact_outputs_inner\(\s*candidates,\s*inputs\.paths,\s*inputs\.pins,\s*None,\s*finish_cache,?\s*\)/)
  assert.match(
    app,
    /filter\(\|path\| !prepared\.generation\.owns_logical_file\(path\)\)/,
    'host identity checks must exclude immutable logical inputs that deliberately do not exist on disk',
  )
  assert.match(
    app,
    /validate_not_reserved\([\s\S]{0,180}"Bundle output"/,
    'exact bundle output must remain disjoint from the logical generated-input namespace',
  )

  const token = /pub fn generate_css_token\s*\([\s\S]*?\n}\r?\n\r?\nfn validate_build/.exec(library)?.[0]
  assert.ok(token, 'token generation must remain inspectable as one exact product')
  assert.match(
    token,
    /cancellation\.commit\(\|\|\s*\{[\s\S]*?publish_exact_outputs\s*\(/,
    'token publication must remain inside the cancellation commit fence',
  )
  assert.doesNotMatch(token, /\batomic_write\s*\(/)
  assert.match(
    library,
    /ResolutionEnvironment::new\(Arc::new\(recording_fs\.clone\(\)\)\)/,
    'token resolution must record resolver, PnP, archive, and token content reads',
  )

  const docgen = /pub fn generate_docgen\s*\([\s\S]*?\n}\r?\n\r?\npub fn build_library/.exec(library)?.[0]
  assert.ok(docgen, 'Docgen must remain inspectable as one exact product')
  assert.match(docgen, /extract_component_api_with_provenance/)
  assert.match(
    docgen,
    /cancellation\.commit\(\|\|\s*\{[\s\S]*?publish_exact_outputs\s*\(/,
    'Docgen publication must remain inside the cancellation commit fence',
  )
  assert.doesNotMatch(docgen, /\batomic_write\s*\(/)
  assert.match(tsdoc, /pub fn extract_component_api_with_provenance\s*\(/)
  assert.match(tsdoc, /inputs:\s*resolver\.inputs\.into_iter\(\)\.collect\(\)/)

  const buildLibrary = /pub fn build_library\s*\([\s\S]*?\n\}\r?\n\r?\nfn write_library_file/.exec(library)?.[0]
  assert.ok(buildLibrary, 'library generation must remain inspectable as one directory product')
  assert.match(
    buildLibrary,
    /cancellation\.commit\(\|\| commit_library_outputs\(&root, staging\.path\(\)\)\)/,
    'library directory publication must remain inside the cancellation commit fence',
  )
})

test('directory and exact products share one reserved cross-process commit lock', () => {
  const output = readWorkspace('crates/wake_app/src/output.rs')
  const app = readWorkspace('crates/wake_app/src/lib.rs')

  const lockStart = output.indexOf('pub(super) fn acquire_output_commit_lock(')
  const lockEnd = output.indexOf('\n#[derive(', lockStart)
  assert.ok(lockStart >= 0 && lockEnd > lockStart, 'the shared output commit lock must remain inspectable')
  const commitLock = output.slice(lockStart, lockEnd)
  assert.match(output, /static OUTPUT_COMMIT:\s*Mutex<\(\)>/)
  assert.match(output, /OUTPUT_COMMIT_LOCK_NAMESPACE:\s*&str\s*=\s*"wake-output-publication-v1"/)
  assert.match(output, /OUTPUT_COMMIT_LOCK_FILE:\s*&str\s*=\s*"\.wake-output\.lock"/)
  assert.match(output, /OUTPUT_COMMIT_LOCK_PATH:\s*&str\s*=\s*"\/tmp\/wake-output-publication-v1\.lock"/)
  assert.match(output, /OUTPUT_COMMIT_MUTEX_NAME:\s*&str\s*=\s*"Global\\\\wake-output-publication-v1"/)
  assert.match(output, /fn open_unix_output_commit_lock[\s\S]{0,2200}create_new\(true\)[\s\S]{0,2200}libc::O_NOFOLLOW/)
  assert.match(commitLock, /OUTPUT_COMMIT\.try_lock\(\)/)
  assert.match(commitLock, /TryLockError::Poisoned\(poisoned\)/)
  assert.match(commitLock, /file\.try_lock\(\)/, 'Unix publication must use a crash-released advisory lock')
  assert.match(commitLock, /CreateMutexW/)
  assert.match(commitLock, /WaitForSingleObject/)
  assert.match(commitLock, /WAIT_OBJECT_0\s*\|\s*WAIT_ABANDONED/)
  assert.match(commitLock, /OUTPUT_COMMIT_LOCK_TIMEOUT/)
  assert.doesNotMatch(
    commitLock,
    /temp_dir|TMPDIR|TEMP|\.ancestors\(\)/,
    'the global lock namespace must not depend on process environment or write every ancestor',
  )
  assert.doesNotMatch(output, /EXACT_OUTPUT_COMMIT|acquire_output_target_lock/)
  assert.doesNotMatch(output, /exact_output_lock_anchors|directory_output_lock_anchors/)

  const exactStart = output.indexOf('fn publish_exact_outputs_inner(')
  const exactEnd = output.indexOf('\nfn rollback_exact_outputs(', exactStart)
  assert.ok(exactStart >= 0 && exactEnd > exactStart, 'exact publication must remain inspectable')
  const exact = output.slice(exactStart, exactEnd)
  assert.match(exact, /let inputs: Vec<_> = protected_inputs\s*\.iter\(\)\s*\.map\(\|path\| ProtectedInput::new\(path\)\)\s*\.collect\(\)/)
  assert.match(exact, /pins\.attach\(&inputs\);\s*let \(_commit, mut staged\) = \{\s*let checks = InputChecks::new\(&inputs\);\s*checks\.validate\(candidates\)\?;/)
  assert.match(output, /fn validate\(&self, candidates: &\[ExactOutput<'_>\]\) -> Result<\(\), WakeError> \{\s*let inputs = self\.identify\(\)\?;\s*compare_exact_outputs\(candidates, &inputs\)\?;/)
  const checks = [...exact.matchAll(/checks\.validate\(candidates\)\?;/g)].map(match => match.index)
  assert.equal(checks.length, 4, 'all four validations must recheck the protected inputs')
  const [beforeLock, beforeParent, beforeStage, beforeMutation] = checks
  const exactLockNamesAt = exact.indexOf('validate_exact_output_lock_names(candidates)?')
  const exactLockAt = exact.indexOf('let commit = acquire_output_commit_lock("exact-file")?')
  const exactParentAt = exact.indexOf('std::fs::create_dir_all(parent)')
  const reservationCheck = 'validate_exact_output_commit_scope(candidates, commit.lock_paths())?'
  const exactPreStageReservationAt = exact.indexOf(reservationCheck)
  const exactStageAt = exact.indexOf('super::prepare_output_file(&path, &bytes, ".wake-exact-stage-")?')
  const exactDrainAt = exact.indexOf('flow::ordered(jobs,')
  const exactHookAt = exact.indexOf('after_staging()')
  const exactFinalReservationAt = exact.indexOf(reservationCheck, exactHookAt)
  const exactGuardAt = exact.indexOf('(commit, staged)', exactFinalReservationAt)
  const exactMutationAt = exact.indexOf('std::fs::rename(&path, &backup)')
  assert.ok(
    exactLockNamesAt > beforeLock
      && exactLockAt > exactLockNamesAt
      && beforeParent > exactLockAt
      && exactParentAt > beforeParent
      && beforeStage > exactParentAt
      && exactPreStageReservationAt > beforeStage
      && exactStageAt > exactPreStageReservationAt
      && exactDrainAt > exactStageAt
      && exactHookAt > exactDrainAt
      && beforeMutation > exactHookAt
      && exactFinalReservationAt > beforeMutation
      && exactGuardAt > exactFinalReservationAt
      && exactMutationAt > exactGuardAt,
    'exact outputs must validate before locking, parent creation, staging and mutation while retaining the lock through publication',
  )
  assert.doesNotMatch(exact, /\bdrop\s*\(\s*_?commit\s*\)/)
  assert.match(output, /locks\.iter\(\)\.any\(\|lock\| identities_alias\(&output, lock\)\)/)

  const publishStart = app.indexOf('fn publish_staged_output<T>(')
  const publishEnd = app.indexOf('\nfn absolute_from(', publishStart)
  assert.ok(publishStart >= 0 && publishEnd > publishStart, 'staged publication must remain inspectable')
  const publish = app.slice(publishStart, publishEnd)
  const directoryStageAt = publish.indexOf('.tempdir_in(project_root)')
  const directoryMaterializeAt = publish.indexOf('materialize(&stage_root, &mut generated)?', directoryStageAt)
  const directoryCommitAt = publish.indexOf('cancellation.commit(', directoryMaterializeAt)
  const lockedPublishAt = publish.indexOf('directory_output::commit_with_generated(', directoryCommitAt)
  assert.ok(
    directoryStageAt >= 0
      && directoryMaterializeAt > directoryStageAt
      && directoryCommitAt > directoryMaterializeAt
      && lockedPublishAt > directoryCommitAt,
    'application and Docs candidates must materialize in the protected project domain before commit',
  )
  assert.doesNotMatch(publish, /tempdir_in\(parent\)/)
  assert.match(
    publish.slice(lockedPublishAt),
    /\|\|\s*\{[\s\S]*?resolve_safe_output_directory\s*\([\s\S]*?locked_target\s*!=\s*target[\s\S]*?Ok\(generated\)/,
    'application and Docs outputs must repeat path and ownership validation after locking',
  )

  const directoryOutput = readWorkspace('crates/wake_app/src/directory_output.rs')
  const wrapperStart = directoryOutput.indexOf('fn commit_staged_output_with(')
  const commitStart = directoryOutput.indexOf('fn commit_with_generated<')
  assert.ok(wrapperStart >= 0 && commitStart > wrapperStart)
  assert.match(directoryOutput.slice(wrapperStart, commitStart), /commit_with_generated\s*\(/,
    'disk-only directory commits must use the same locking path as generated files')
  const commitEnd = directoryOutput.indexOf('\nfn commit_staged_output_locked(', commitStart)
  assert.ok(commitStart >= 0 && commitEnd > commitStart, 'the locking commit wrapper must remain inspectable')
  const commit = directoryOutput.slice(commitStart, commitEnd)
  const acquireAt = commit.indexOf('acquire_output_commit_lock(')
  const identityAt = commit.indexOf('resolve_physical_output_path(target)?', acquireAt)
  const reservationAt = commit.indexOf('validate_directory_output_commit_scope(', identityAt)
  const revalidateAt = commit.indexOf('revalidate()?', reservationAt)
  const mutateAt = commit.indexOf('commit_staged_output_locked(', revalidateAt)
  assert.ok(
    acquireAt >= 0
      && identityAt > acquireAt
      && reservationAt > identityAt
      && revalidateAt > reservationAt
      && mutateAt > revalidateAt,
    'global locking, physical/reservation/ownership validation, and directory mutation must stay ordered',
  )
  assert.doesNotMatch(commit, /drop\s*\(\s*commit_lock\s*\)/)

  const reservationStart = directoryOutput.indexOf('fn validate_directory_output_commit_scope(')
  const reservationEnd = directoryOutput.indexOf('\nfn commit_staged_output_locked(', reservationStart)
  assert.ok(reservationStart >= 0 && reservationEnd > reservationStart)
  const reservation = directoryOutput.slice(reservationStart, reservationEnd)
  assert.match(reservation, /lock_path\.starts_with\(scope\)/)
  assert.match(reservation, /scope\.starts_with\(&lock_path\)/)

  const lockedStart = commitEnd + 1
  const lockedEnd = directoryOutput.indexOf('\nfn rollback_output_tree(', lockedStart)
  assert.ok(lockedEnd > lockedStart, 'the locked commit and rollback boundary must remain inspectable')
  const lockedCommit = directoryOutput.slice(lockedStart, lockedEnd)
  const verifyGeneratedAt = lockedCommit.indexOf('generated.validate(staging, &staged_set)?')
  const backupAt = lockedCommit.indexOf('std::fs::copy(&current, &saved)')
  const installAt = lockedCommit.indexOf('atomic_write(&destination, &bytes)')
  assert.ok(verifyGeneratedAt >= 0 && backupAt > verifyGeneratedAt && installAt > backupAt,
    'Windows reservations must be verified under the lock before backup and installation')
  assert.match(
    lockedCommit,
    /rollback_output_tree\s*\(/,
    'failure rollback must execute before the target lock guard leaves its wrapper scope',
  )
  assert.equal(
    [...directoryOutput.matchAll(/commit_staged_output_locked\s*\(/g)].length,
    2,
    'the locked mutation core must only be defined and called by the target-lock wrapper',
  )
  const tests = readWorkspace('crates/wake_app/src/tests.rs')
  assert.match(tests, /fn nested_directory_outputs_share_one_commit_lock\s*\(/)
  assert.match(tests, /fn directory_output_preserves_existing_reserved_lock_metadata\s*\(/)
  assert.match(tests, /fn exact_staging_inside_a_directory_target_is_locked_before_creation\s*\(/)
  assert.match(tests, /fn child_directory_materialization_stays_outside_the_parent_output_tree\s*\(/)
  assert.match(tests, /fn output_commit_lock_blocks_directory_and_exact_publishers_in_a_separate_process\s*\(/)
  assert.match(tests, /fn output_commit_lock_recovers_after_a_holder_process_exits\s*\(/)
  assert.match(output, /fn exact_output_cannot_replace_the_shared_commit_lock_inode\s*\(/)
  assert.match(output, /fn exact_output_rejects_the_reserved_migration_lock_name\s*\(/)
})

const testAdrDomains = [
  'governance',
  'compiler',
  'build',
  'css-editor',
  'docs',
  'federation',
  'testing',
  'node-release',
  'cli',
]

function adrDocument({
  number,
  title,
  status = 'accepted',
  date = '2026-09-04',
  supersededBy = [],
  amendedBy = [],
  supersedes = 'None.',
  amends = null,
  sectionOrder = null,
}) {
  const bodies = new Map([
    ['Context', 'Context.'],
    ['Decision', 'Decision.'],
    ['Invariants', 'Invariant.'],
    ['Evidence', 'Evidence.'],
    ['Consequences', 'Consequences.'],
    ['Validation', 'Validation.'],
    ['Supersedes', supersedes],
    ['Removal plan', 'None.'],
  ])
  if (amends !== null) bodies.set('Amends', amends)
  const order = sectionOrder ?? [
    'Context',
    'Decision',
    'Invariants',
    'Evidence',
    'Consequences',
    'Validation',
    'Supersedes',
    ...(amends === null ? [] : ['Amends']),
    'Removal plan',
  ]
  const header = [
    `# ADR ${number}: ${title}`,
    '',
    `- Status: ${status}`,
    `- Date: ${date}`,
    ...supersededBy,
    ...amendedBy,
  ].join('\n')
  return `${header}\n\n${order.map((section) => `## ${section}\n\n${bodies.get(section)}`).join('\n\n')}\n`
}

function adrIndex(entries, domains = testAdrDomains) {
  const lines = ['# Decisions', '', '<!-- ADR-INDEX:START -->']
  for (const domain of domains) {
    lines.push('', `### ${domain}`)
    for (const entry of entries.filter((candidate) => candidate.domain === domain)) {
      lines.push(`- [ADR ${entry.number}: ${entry.title}](${entry.filename}) — \`${entry.status}\``)
    }
  }
  lines.push('', '<!-- ADR-INDEX:END -->', '')
  return lines.join('\n')
}

function writeSkillFixture(skillDir, name = 'architect-wake') {
  mkdirSync(join(skillDir, 'agents'), { recursive: true })
  mkdirSync(join(skillDir, 'references'), { recursive: true })
  writeFileSync(join(skillDir, 'SKILL.md'), [
    '---',
    `name: ${name}`,
    'description: Review durable Wake architecture decisions and machine boundaries.',
    '---',
    '',
    '# Wake architecture review',
    '',
    'Read [ADR workflow](references/adr-workflow.md) and [schema](references/schema.json).',
    '',
    '- ````markdown',
    '  ```markdown',
    '  [example only](references/not-present.md)',
    '  ```',
    '  [still example only](references/also-not-present.md)',
    '  [TODO: example placeholder]',
    '  ````',
    '',
  ].join('\n'))
  writeFileSync(join(skillDir, 'references', 'adr-workflow.md'), '# ADR workflow\n')
  writeFileSync(join(skillDir, 'references', 'schema.json'), '{}\n')
  writeFileSync(join(skillDir, 'agents', 'openai.yaml'), [
    'interface:',
    '# UI metadata remains part of this mapping.',
    '  display_name: "Wake architecture review"',
    '  short_description: "Evidence-based Wake architecture review"',
    `  default_prompt: "Use $${name} to review this Wake architecture change."`,
    'policy:',
    '# Invocation policy remains part of this mapping.',
    '  allow_implicit_invocation: true',
    '',
  ].join('\n'))
}

test('AOT DOM owns the DOM entrypoints and belongs to the fixed release group', () => {
  const read = path => JSON.parse(readWorkspace(path))
  const root = read('package.json')
  const wake = read('npm/wake/package.json')
  const name = '@crab-dev/aot-dom'
  for (const pkg of [root, wake]) {
    assert.equal(pkg.dependencies[name], root.version)
  }
  assert.ok(read('.changeset/config.json').fixed[0].includes(name))
  assert.equal(wake.exports['./test/browser'].import, './dist/test-browser.mjs')
  assert.equal(wake.exports['./test/browser'].types, './types/test-browser.d.ts')
  assert.equal(wake.exports['./federation/dom'].import, './dist/federation-dom.mjs')
  assert.equal(wake.exports['./federation/dom'].types, './types/federation-dom.d.ts')
})
