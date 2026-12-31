# Changelog

## 0.9.0

### Minor Changes

- 9c3043f: **Breaking change for component tests.** Wake replaces Happy DOM with Chrome for Testing. Move imports from `@crab-dev/wake/test/dom` to `@crab-dev/wake/test/browser`. Rename component test files to `*.browser.test.tsx` or pass `--environment browser`. The old `dom` environment has been removed.
  
  Use `const { document, window, keyboard, mouse } = await render(<Login />)` and native DOM selectors. Wake downloads and caches the pinned browser on first use. To run one or more exact versions, set `browser` under `[test]` in `wake.config.toml`. Logic tests continue to run once in V8 without starting a browser.
  
  This release also includes eligible files from the project's `public/` directory in the browser cache and tracks component styles per module for ESM and CommonJS builds.

### Patch Changes

- c3cd6b2: Wake now reuses unchanged modules and source maps across edits, batches file notifications before rebuilding, and releases inactive source text under memory pressure. Deep import graphs no longer exhaust the JavaScript stack during module evaluation, and circular imports preserve live bindings and evaluation failures.
  
  Incremental builds also refresh component style associations when stylesheets are added or removed, package names change, or style rules are updated.
- @crab-dev/aot-dom@0.9.0
  - @crab-dev/css@0.9.0

## 0.8.0

### Minor Changes

- 0978e91: Set the per-scope browser cache budget with `browserCache.maxSize` in wake.config.toml. The default is 300 MiB. Wake restores recent access order after worker restarts, evicts cold assets first and keeps integrity checks enabled when the budget is zero.
  
  Wake also groups long-tail metadata versions, preloads direct route assets within the entry budget, and reads recent shard tables from local storage during idle time.

### Patch Changes

- 0978e91: Production builds now automatically group small shared stylesheets within a per-route download budget. The bundler also reuses identical stylesheets when cascade order permits, and the browser reuses compatible links. No configuration is needed.
  
  Wake now removes duplicate flat rules at their earlier positions, prunes unused local CSS templates and animations, and keeps shared CSS URLs stable across JS chunk renumbering. Library metadata preserves CSS variable fallbacks through ESM subpath exports.
- 0978e91: Retry transient failures of generated entry scripts, stylesheets and lazy chunks up to twice. Concurrent imports share attempts and stylesheet retries preserve cascade order. Sites with a strict CSP should authorize the generated inline startup guard with a nonce or script hash.
- @crab-dev/aot-dom@0.8.0
  - @crab-dev/css@0.8.0

## 0.7.0

### Minor Changes

- 481fe2a: Rename `wake-polyfill` to `@crab-dev/wake-polyfill`. Applications using `polyfill = "usage"` must install the scoped package as a runtime dependency. Update explicit imports to `@crab-dev/wake-polyfill/<module>`.

### Patch Changes

- @crab-dev/aot-dom@0.7.0
  - @crab-dev/css@0.7.0

## 0.6.1

### Patch Changes

- 4d8863d: Detect repeated update jobs in development JSX, reuse scheduler queue entries and reduce temporary allocations. Fixed-template keyed rows reserve binding fields to reduce live heap use. Production JSX can fold multiple literal spreads of fixed string attributes on native elements while retaining explicit bindings and click handlers.
  
  Closed scalar mounts can now select a subscription strategy for each text and attribute binding. The compiler emits direct subscriptions for fixed inputs, skipping initial dependency collection even when a neighboring binding switches between signals. Closed mounts now emit flat DOM instructions and native property names. The runtime schedules numeric offsets and shares update functions within each mount. This replaces the previous internal plan format. Rebuild with the matching compiler and runtime.
  
  Larger closed scalar trees now share a static DOM program per local component. Mounts address nodes by index and bind live inputs without building an intermediate JSX tree.
- Updated dependencies [4d8863d]
- Updated dependencies [4d8863d]
  - @crab-dev/aot-dom@0.6.1
  - @crab-dev/css@0.6.1

## 0.6.0

### Minor Changes

- 5b62c4b: Move the experimental sandbox host to `@crab-dev/federation` and the guest lifecycle helpers to `@crab-dev/federation/instance`. Rebuild hosts, guests and approval locks together. Call `bridge.unmount()` for one guest or `runtime.dispose()` to close the whole host session, including pending loads and development replacements.
  
  Add built-in exact-version lazy dependencies and share verified sandbox transfers across applications. Publish dependencies/ before immutable manifest pages and descriptors.
  
  Decouple the browser runtime from the Wake package. Reuse authenticated transfers through an optional host-owned dependency center and evict old manifests while retaining session release pins.
  
  Opt into a local host factory graph by passing the generated `host.mjs` default export as `host` and awaiting `runtime.ready`. Matching host and guest dependencies reuse verified transfers while preserving separate module instances. Lazy dependency chunks keep their own CSS.

### Patch Changes

- @crab-dev/aot-dom@0.6.0
  - @crab-dev/css@0.6.0

## 0.5.0

### Minor Changes

- e6a66f1: Offer a build-only Node distribution without the browser compiler or bundled test host. Defer terminal initialization for plain CLI commands and reduce persistent cache writes on small edits.
- 3cd04ec: 新增 `wake build --analyze` JSON 产物报告。优化大型应用热更新模式的冷构建，并诊断将未经收窄的显式 unknown 赋给具体类型的错误。
- cf52c87: The npm CLI and Node API now share one native engine for your platform. Keep optional dependencies enabled and the launcher with its matching native library when copying packages. The Rust CLI built with Cargo still runs as a standalone executable.
  
  Use command-specific help, parse TS and TSX with the correct grammar, and keep watch input out of non-interactive sessions. Invalid options and configuration now exit with code 2.

### Patch Changes

- 0f46500: Preserve live AOT DOM reads in synchronous collection callbacks and through static ESM re-exports. Keep JavaScript call receivers, writable destructuring, setter effects and event factory initialization intact. Update keyed JSX branches when their identity changes.
  
  Library builds now diagnose indirect calls to value hooks through local re-exports. Import these hooks directly from `@crab-dev/aot-dom` in the module that calls them and use a separate re-export for the public API.
- 0f46500: Reuse inert DOM templates for fixed editable rows with named attributes and uncontrolled text inputs. Preserve drafts across same-key updates. Upgrade the compiler and runtime together before consuming libraries that import the new internal `jsxRecord` helper.
- 0f46500: Compile closed scalar expressions and controlled text fields with smaller DOM helpers. Load pre-update measurement logic only when requested. Align the runtime declarations with the published exports and keep private helpers in generated library declarations local. Upgrade Wake and the DOM runtime together, then rebuild precompiled components.
- 97b6fa8: Reuse file validation workers across all four checks when writing bundle outputs. One-shot builds without source maps or a persistent cache also skip collecting unused mapping data.
- e41d044: Reduce the installed size of the test host by compressing the embedded DOM sources. Reuse their compiled code and source maps across test runs while keeping each suite's JavaScript environment isolated. The Windows x64 host now uses the same static C runtime as its bundled V8 library.
- 13ac5b0: Reduce repeated path resolution when saving files in projects with large Yarn PnP installations. Reuse the module graph for eligible single-file edits with `createBuildContext` and refresh ambiguous aliases conservatively. On Windows, reuse generated application scripts and source maps in memory during directory publication.
- 2d71f4a: Reuse unchanged module mappings during incremental builds and shorten the development server's wait after isolated source edits. Keep the full quiet period for atomic saves and batches.
- 0bd35a4: Default to lightweight terminal output for development and list the largest build assets. Use `--ui tui` for the full-screen dashboard. Keep the latest activity, server URL and exit hint visible in smaller terminals and clear stale errors after recovery.
- 6ce1d10: 将按需加载的 wake-polyfill 纳入统一发布，修复 Chromium 上 toSorted 的兼容性判断。全局测试钩子的超时预算从测试环境初始化完成后开始计算，避免初始化中断导致清理失败。
- 43f99aa: Reduce rebuild work for unchanged file notifications and edits that preserve link semantics. Start preparing Windows output handles earlier on medium-sized projects while retaining all publication checks.
- Updated dependencies [0f46500]
- Updated dependencies [0f46500]
- Updated dependencies [0f46500]
- Updated dependencies [0f46500]
- Updated dependencies [0f46500]
- Updated dependencies [0f46500]
- Updated dependencies [0f46500]
- Updated dependencies [0f46500]
- Updated dependencies [0f46500]
- Updated dependencies [0f46500]
- Updated dependencies [0f46500]
- Updated dependencies [0f46500]
- Updated dependencies [0f46500]
- Updated dependencies [0f46500]
- Updated dependencies [0f46500]
- Updated dependencies [0f46500]
- Updated dependencies [0f46500]
- Updated dependencies [0f46500]
  - @crab-dev/aot-dom@0.5.0
  - @crab-dev/css@0.5.0

## 0.4.3

### Patch Changes

- 5434322: Reuse verified same-origin Federation scripts and styles across native loads when HTTP caching is disabled. Rebuild the remote and update the host to enable parallel downloads with ordered execution and native integrity checks.
  
  Allow up to twelve concurrent small verified downloads on unconstrained connections. Use the new Node.js entry point `@crab-dev/wake/federation/delivery` to serve a trusted lock with the manifest embedded and negotiate precompressed Brotli or Gzip representations. Existing separate manifests remain supported.
- @crab-dev/aot-dom@0.4.3
  - @crab-dev/css@0.4.3

## 0.4.2

### Patch Changes

- 1e77207: 浏览器测试超时后，Wake 回收已失效的隔离上下文，保留用例超时结果，避免清理页面绑定时再次超时。
- d5a8765: Federation 的 verified-get 按需并行校验动态导入的静态依赖，保留原生 SRI 和样式顺序。隔离桥卸载时取消等待中的挂载。
- @crab-dev/aot-dom@0.4.2
  - @crab-dev/css@0.4.2

## 0.4.1

### Patch Changes

- 3479c9e: 修复需要登录的同源预览站点加载 Federation 清单和资源时因缺少 Cookie 返回 401 的问题。跨源请求仍不携带凭据。
- @crab-dev/aot-dom@0.4.1
  - @crab-dev/css@0.4.1

## 0.4.0

### Minor Changes

- ade5977: 不可变 `keyed` 列表切换选中项时通过索引定位受影响的行。选中判断和索引使用相同的键比较规则。
  Lint 识别 `useList` 的读取依赖及稳定的写入和交换函数。
  
  普通应用可设置 `WAKE_DEV_CSS_HOT=1` 试用单个入口样式表的热替换。连续保存时保留原样式直到最新样式就绪。JavaScript 更新仍使用整页 Live Reload。
- f297c2c: 移除 `useEvent`。已有的 `useEvent(fn)` 可直接使用 `fn`。处理器会变更时，在事件回调内读取最新值。
  例如将 `useEvent(bind(readHandler))` 改为 `function forward(...args) { return readHandler().apply(this, args) }`。
  使用旧导出的预编译组件库需要同步迁移并重新构建。Lint 对其他模块导出的同名函数应用自定义 Hook 规则。

### Patch Changes

- d97c0bf: 改进开发服务器的源码调试。支持在 JSX 内联事件正文命中断点，在支持作用域映射的 Chrome 中查看可识别的状态值，单步调试时跳过框架依赖。CPU 采样的函数入口映射回源码声明。
- f520ba5: 普通浏览器应用按需加载分块时，可以在等待共享依赖期间预加载目标样式和脚本。脚本仍在依赖就绪、样式生效后执行。
  
  Wake Docs 生产页面按路由提前下载正文和静态依赖的脚本、样式。演示 iframe 使用单独的 HTML，避免加载首页资源。
  
  Federation 浏览器加载器在生产启动资源通过 HEAD 预检后提前下载，保留完整性校验和执行顺序。
- Updated dependencies [d97c0bf]
- Updated dependencies [ade5977]
- Updated dependencies [f297c2c]
  - @crab-dev/aot-dom@0.4.0
  - @crab-dev/css@0.4.0

## 0.3.0

### Minor Changes

- 4d70aca: Add opt-in URL component builds, trusted host installation, per-mount module graphs and Shadow DOM lifecycles. Generate Realm registry declarations from approved component contracts. Discover local host providers and remote fallback graphs, including atomic AOT DOM and JSX runtime groups. Existing Federation v1 consumers retain their module cache.
  
  Embed verified descriptors in component locks and optionally pack related entries by load group or frequency. Hosts can preload routes with `preloadMany` and opt into verified shared stylesheets with `sharedStyles`.

### Patch Changes

- @crab-dev/aot-dom@0.3.0
  - @crab-dev/css@0.3.0

## 0.2.0

### Minor Changes

- c3813ee: 这是一次不兼容的 0.x 更新。Wake 的 JSX、Docs、测试、Lint 和组件联邦已切换到 @crab-dev/aot-dom。旧的 React 配置、适配器和预设已移除。
  
  应用需安装同版本的 @crab-dev/aot-dom，使用 mount 和返回的清理函数管理组件，将配置段改为 [aot_dom]。组件测试和联邦入口分别改为 @crab-dev/wake/test/dom 和 @crab-dev/wake/federation/dom，Lint 预设改为 aot-dom@1。
  
  Wake Lint 和 Crab CSS 的 VS Code 扩展只启用 JavaScript 和 TypeScript 语言模式。命令行构建与 lint 继续处理 JSX 和 TSX 文件。
  
  组件中的筛选和汇总可以直接声明为普通常量。无依赖参数的 useEffect 和 useLayoutEffect 自动追踪同步读取，无关状态更新不再重复触发已有订阅。编译器和 JSX 运行时请一起升级。
  
  生产入口按需加载宿主模板实现。简单挂载可省去列表行的属性代理。模板只支持当前编译器生成的结构，升级时需要重建应用和预编译组件库。

### Patch Changes

- 5829a75: 开发服务在启动复扫及后续增量构建中复用输入保持一致的原生 Worker 产物，减少重复打包。
  
  可通过 `wake dev --worker-cache` 或 Node API 的 `workerCache: true` 在开发服务重启时复用 Worker 模块编译结果。每个项目最多保留 256 MiB 快照，损坏的快照会在构建时自动修复。
- Updated dependencies [c3813ee]
  - @crab-dev/aot-dom@0.2.0
  - @crab-dev/css@0.2.0

## 0.1.58

### Patch Changes

- 77ecd08: Support matching React and React DOM 19.3.1 in the Wake Test React adapter and npm peer dependencies.
- @crab-dev/css@0.1.58

## 0.1.57

### Patch Changes

- d3051ff: Preflight locked Federation startup assets in parallel and share validation across isolated previews. Production remotes can opt into bounded byte verification with `assetPreflight: "verified-get"` for same-origin HTTPS assets. Native scripts and styles continue to enforce SRI.
  
  Unmounting a Federation React bridge cancels its pending style attachment while keeping other previews' shared preflights active.
- @crab-dev/css@0.1.57

## 0.1.56

### Patch Changes

- 557a590: 加快聚合 Docs 开发站点启动。未访问的懒加载工作台在首次构建前补齐 Yarn PnP 包资源监听，启动复查合并对相同监听范围的核对。多个文件共用监听目录时，每轮只查询一次该目录的物理路径。
- 44a84e2: Wake 的 npm 包改由 Changesets 统一升版。CI 从通过验证的 canary 提交发布已审计的产物，部分发布中断后可以按包校验并继续。
- @crab-dev/css@0.1.56

## 0.1.55

- 接续未发布的 0.1.53、0.1.54 候选，保留其标签；修复 macOS 测试 HTTP 服务的非阻塞连接继承问题，并增加大型响应回归。修复 PnP 声明投影对浏览器部署资源入口的分类，并验证独立项目中的 SDK 与 Service Worker handler 类型。

- 新增实验性 `@crab-dev/wake/browser` SDK：Worker/WASM 使用同一 Wake 编译器处理完整虚拟项目快照，输出 Federation JS、CSS、图片、延迟分块和 source map。
- 本地预览通过宿主 Service Worker 提供不可变资源；支持最新请求提交、取消恢复、失败回滚和资源释放，不刷新编辑器页面。
- 共享依赖绑定宿主真实包身份，覆盖开发与生产 React 宿主、Hooks、TSX、CSS Modules 和 Wake CSS。宿主负责供应依赖、共享 provider 与挂载回调；首版不保证 Fast Refresh 状态保持。
- WASM 随主 npm 包发布；构建、产物完整性、严格浏览器类型和实际 tarball 浏览器消费接入发布门禁。原生 Federation 复用可移植产物装配层。

## 0.1.52

- 接续未发布的 0.1.51 候选，保留其标签；正式审查 Linux Chrome 157 官方镜像并纳入原有实验性门禁，stable readiness 仍为 blocked。
- 包含下述组件扫描按需加载修复和调用契约变更。

## 0.1.51（未发布）

- 组件扫描的 `component` 改为 `() => import(...)` 加载函数；导入扫描模块或读取路由、菜单元数据不再启动所有页面的导入。
- **调用契约变更**：将 `await page.component` 改为 `await page.component()`，将 `.component.then(...)` 改为 `.component().then(...)`，并同步应用类型声明。没有旧 eager Promise 兼容模式。
- 保留 `name`、`path`、TOML `frontmatter` 和 `generate_source`；开发与生产均按调用加载页面及独占 JS/CSS，开发模式继续更新增删页面和 frontmatter。

## 0.1.50

- 原生 HTTP 开发代理默认不再以 5 秒上限截断慢响应；新增独立连接超时与可禁用的请求超时配置。
- 转发失败不自动重试，诊断明确提示上游执行结果可能未知。
- 客户端取消释放等待响应头或 SSE 流的上游连接；开发服务不再接受 HTTP/1 TCP 半关闭。

## 0.1.49

- Allow PnP dependencies in external Yarn caches to publish package-local static URL resources
  and Worker entries, while retaining locator and physical-containment checks.
- Register package archive/directory watches before candidate builds and invalidate archive-backed
  module and resource caches on replacement. Preserve published output across failed rebuilds.
- Add a real Monaco 0.57 regression fixture with published-resource byte and URL checks.

## 0.1.48

- Supersede the 0.1.47 candidate, stopped before npm publication. Admit reviewed Linux Chrome 156
  and macOS arm64 Chrome 157 runner images while retaining browser checks and blocked stable readiness.
- Preserve payload bytes when appending source-map comments, and compare resource and Worker root
  boundaries by filesystem identity so Windows long paths and 8.3 aliases are accepted consistently.

- Unify development and production HTML templates: explicitly select `html.template`, or use only
  the project-root `index.html`. Migrate implicit `public/index.html` templates to an explicit path.
- Publish public assets atomically with application output, including inventory, stale-file cleanup,
  collision checks and rollback. Stream SSE and relay WebSocket frames and close reasons in dev proxies.
- Build static Worker entries in independent sequential sessions, and emit static `new URL()` assets
  with content hashes, URL encoding, cache invalidation and project-root watch coverage.
- Add expression-string `define` overrides to build, bundle, build contexts and dev servers.
- Add conservative synchronous ESM bundles with immutable entry exports, plus banner/footer output
  with source-map offsets. Unsupported external and live-binding semantics fail explicitly.
- Include explicitly authorized native lint extensions, Docs Demo visual tests, Git-based test
  selection, test engineering controls and original-source coverage added since 0.1.46; testing
  capabilities retain their documented experimental status.
- Preserve UTF-16 module sources, CDP write backpressure and the compatible Tree dependency graph.

## 0.1.47 (not published)

- Candidate cancelled before publication after CI rejected newly upgraded hosted browser images.
  Its changes are included in 0.1.48.

## 0.1.46

- Add opt-in native build diagnostics with `--progress` or `WAKE_PROGRESS=1`, using plain stderr
  output while preserving `WAKE_TIMING`.
- Isolate build ownership across concurrent workers and rebuilds; expose optimizer passes and
  iterations, CSS, source maps, and Docs source paths before work finishes.
- Summarize per-build wall time, step counts, inclusive total/average/maximum durations, and the
  ten slowest module operations without changing artifacts, cache identity, or cancellation.
- Explain recovery from legacy output directories that lack the `.wake-output.json` ownership marker.

## 0.1.45

- Preserve lexical and imported bindings in compiled `cx()` calls, fixing runtime `ReferenceError`
  failures and incorrect results after variable mangling, tree shaking or parameter shadowing.
- Fold only safe literal calls to strings; retain the small `cx` runtime for binding-bearing and
  nested expressions, preserving evaluation order, side effects and temporal dead zones.
- Add executed bundle regressions across readable/minified output and tree-shaking modes.

## 0.1.44

- Support local and nested `@starting-style` without rejecting the rule or dropping its selector.
- Preserve native `@scope` nesting semantics and rewrite CSS Modules class names in scope boundaries.
- Preserve CSS Nesting specificity and matching for selector lists, multiple `&` references,
  complex parents and pseudo-elements.
- Recognize declarations in `@position-try`, page-margin rules and font feature-value blocks;
  provide accurate property intelligence and distinguish custom font feature names.
- Distribute the editor fixes separately as Crab CSS VS Code 0.1.5 GitHub Release assets
  (the planned 0.1.4 extension release was stopped during validation).

## 0.1.43

Versions 0.1.40–0.1.42 were stopped during release validation and were not published.
The final candidate also includes SDK repository metadata required for npm provenance.

- Hold early browser requests until the network bridge is installed, within the existing timeout
  budget, fixing an intermittent browser startup failure caught by release smoke tests.
- Add experimental native lint with 77 baseline rules, CLI/Node APIs, declarative configuration,
  safe fixes, caching, suppressions, baselines, watch mode and native TypeScript analysis.
- Add LSP quick fixes, the source VS Code client, Markdown diagnostics and the standalone
  `@crab-dev/wake-lint-sdk`. Automatic third-party rule loading remains future work.
- Preserve source semantic facts and UTF-16 JavaScript strings, templates and import attributes.
  Advanced type semantics and runtime static module specifier migration remain incomplete.
- Honor the native type backend's path case policy, verify with Rust 1.95, and publish the SDK
  alongside the existing audited packages. This release does not claim full ESLint compatibility.

## 0.1.39

- Support matching React / React DOM 19.3.0 in Wake Test, retaining the existing 19.2.8
  baseline and rejecting unverified releases and prereleases. Synchronize npm peer ranges.
- Validate both React versions in DOM and system Chromium, including async act, automatic
  and explicit cleanup, StrictMode, rerender, hooks, Suspense, transitions and hydration.
- Document the verified TypeScript 6 API / TypeScript 7 CLI arrangement for Yarn PnP and
  ESLint 10, and distinguish it from unresolved TS7 module resolution and declaration
  default-parameter TS2371 issues. Those declaration issues are not fixed in this release.

## 0.1.38

Versions 0.1.35–0.1.37 were stopped by release checks and were not published.
This version installs React declarations in the clean consumer fixture, reviews Windows
Chromium 152 against the official runner inventory, and retains browser failure diagnostics.
The registry lock for `tracing-core` remains at its original version, 0.1.36.

- Add the typed `@crab-dev/wake/docs` rendering API and `docs.ui` configuration, allowing sites
  to replace individual components or the complete interface while retaining navigation, search,
  theme, page loading and Demo behavior.
- Scope default presentation styles away from custom components and inline demos; preserve
  Root-to-page React Context and the last valid output when custom UI development builds fail.
- Reorganize the Chinese handbook around practical tasks, improve mobile and dark-theme reading,
  and add complete remote module, React component, isolated lifecycle and deployment guides.

## 0.1.34

- Fix `Cannot read properties of undefined (reading 'PureComponent')` when a Docs demand bundle
  loads a React consumer such as a source-code highlighter. Generated shared adapters now remain
  CommonJS throughout, preserving default, named, namespace and require access to the host React
  object, including dynamically imported chunks with minification or tree shaking enabled.

## 0.1.33

- Compile standalone React Docs Site pages and demos on first access, so the navigation shell can
  become available before heavy page dependencies. Page dependency errors are reported on access;
  production builds, aggregated sites, Components mode and custom Preview/JSX runtimes remain eager.
- Share React and JSX runtime identity across demand bundles after normal dependency resolution,
  including strict Yarn PnP, and support failed page retries and updates to visited pages.
- Reuse pure compilation work in isolated development candidates while preserving authoritative
  startup/recovery checks and the last successful output after a failed rebuild.
- Batch UTF-16 source-map coordinates for large single-line dependencies without dropping mappings.
- Reduce control-flow initialization state and typed IR traversal work in large generated modules.
- Exclude locally bound `require` calls from external dependency resolution; invalidate obsolete
  dependency scan summaries while retaining real CommonJS missing-dependency diagnostics.
- Recognize both positional and metadata Lucide icon factories in the Components PnP release smoke.

## 0.1.32

- Preserve template interpolation text and tagged-template raw values during minification.
- Keep constructor non-null assertions and tagged templates attached to the correct `new`
  expression, including generic tags and constructor argument evaluation order.
- Support generic optional calls, standalone TypeScript instantiations, constructors without
  argument parentheses, and generic object methods; retain comparison and shift semantics.
- Accept function-type predicates and ordinary type properties named `new` during declaration
  generation, including TSX source graphs.
- Preserve shorthand destructuring assignment defaults through typed IR validation and renaming.
- Support private-field brand checks with lexical diagnostics, nested-class private-name
  ownership, RHS evaluation and exceptions, and required `for` initializer grouping.
- Invalidate earlier parser, optimizer, and code-generation cache entries.

## 0.1.31

- Fix library declaration generation rejecting valid comparisons such as
  `value < (scores.get(key) ?? Infinity)`: failed type-argument speculation now rewinds its
  diagnostics and declaration facts before parsing the relational expression.
- Cover TypeScript/TSX comparisons, generic-call comparisons, and library declaration output;
  invalidate older parser cache entries.

## 0.1.30

- Include the compatibility and VM deadline fixes listed below; releases 0.1.27 through 0.1.29
  stopped before publishing.
- Restore the original third-party `sys_traits` lock entry after the release version update.

## 0.1.29

- Include the dependency compatibility and release-check fixes listed for 0.1.27 and 0.1.28,
  which stopped before publishing.
- Report a VM timeout and clear termination when the deadline races with successful engine
  completion, allowing later test cases to continue in the same realm.
- Cover timer/deadline races and retain suite diagnostics when timeout regression results are empty.

## 0.1.28

- Include the dependency compatibility fixes listed for 0.1.27, whose release stopped before publishing.
- Simplify package-scope traversal to pass the release pipeline's pinned Rust 1.95 Clippy checks
  without changing resolution behavior.

## 0.1.27

- Resolve package-local `#imports` with conditions, wildcard mappings, and Yarn PnP dependency
  ownership, and stop conditional exports at explicitly blocked `null` targets.
- Decode adjacent UTF-16 surrogate escapes without losing emoji values, including braced and mixed
  escape forms. Isolated surrogate code units remain unsupported.
- Preserve calls, member access, and operators after async function expressions and ordinary calls
  to functions named `async`.
- Add readable/minified runtime regression coverage for dependency patch compatibility and invalidate
  older parser cache entries.

## 0.1.26

- Replaced the synthetic 2,000-module benchmark with a deterministic Northstar commerce application,
  exact runtime oracles, and equivalent no-cache production builds for Wake, Vite, and webpack.
- Reduced one-shot build time by deduplicating exact relative source loads, planning statement merges
  linearly, and redirecting concatenated module requests in one pass.
- Released terminal task state in parallel and switched the standalone Rust CLI to mimalloc while
  preserving Node-host allocation, session behavior, task metrics, output bytes, and panic propagation.
- Made bundle `durationMs` cover the complete synchronous lifecycle, including output finalization and
  one-shot cleanup, so reported timings no longer omit return-path work.
- Cut the measured Northstar build from 568 ms to 257 ms on the recorded Windows environment; Wake
  took 0.59x Vite's 436 ms (41% less time) in the final run without using a persistent cache.

## 0.1.25

- Replaced the legacy minifier with an owned typed optimizer and structural module/codegen pipeline,
  including explicit fixed-point passes, deterministic mangling, and source-map fences for generated
  code.
- Added one-shot cold-build execution, resolver path compression, and linker-proven request/export
  liveness so the 2,000-module production benchmark builds faster than Vite without using a cache.
- Improved minified bundle size through barrel compaction, discarded static requests, export getter
  compaction, and cross-module dead-code elimination while preserving runtime checksums and module
  semantics.
- Kept minification compatible with source maps, decorators, TypeScript/TSX, CommonJS/ESM interop,
  coverage, and test diagnostics, and made test module-graph preparation promptly cancellable.

## 0.1.24

- Added Activity, Recent Problems, and Changes views to the interactive `wake dev` and `wake docs dev`
  dashboards, with keyboard view switching, independent scrolling, unread counters, explicit empty
  states, failed workspace names, and richer rebuild batches.
- Preserved structured diagnostics in both Rust and npm terminal implementations so errors include
  severity, codes, locations, source snippets, and notes; warnings no longer incorrectly switch the
  dashboard to `ERROR`.
- Added a shared terminal dashboard contract fixture and synchronized Rust/npm coverage for severity,
  workspace failures, Unicode and multiline diagnostics, view navigation, clearing, and small-terminal
  rendering.

## 0.1.23

- Made Yarn 4.16 PnP authoritative for package visibility, alias dependencies, peer/virtual packages,
  ignore patterns, nested roots, compressed zip archives, watch invalidation, and structured resolver
  diagnostics; PnP rejection can no longer be overridden by Wake aliases, `node_modules`, or the
  retired Components fallback.
- Migrated the source repository and VS Code editor to one strict Yarn PnP workspace/lock, with
  PnP-aware embedded dependency and maintenance tooling plus differential `pnpapi` conformance gates.
- Kept npm `node_modules` projects as a first-class resolver contract, including workspace links and
  package-lock watch invalidation, and added blocking Windows/Linux Node 22.14/26 `npm ci` consumer
  gates built exclusively from the current local tarballs.
- Moved private Wake Docs generated imports to a non-package alias namespace so Yarn PnP remains
  authoritative for valid bare package names without intercepting internal runtime modules.
- Kept absolute issuers outside a PnP root on classic npm resolution, and made Wake Test resolve
  React package metadata through the same issuer-owned PnP/npm environment as executable modules.
- Made the pinned Corepack bootstrap overwrite preinstalled Windows shims consistently across CI,
  release, and VS Code workflows.
- Made npm 11/12 consumer locks include every optional platform locator from local artifacts before
  `npm ci --omit=optional`, while still loading only the matching native package at runtime, and
  invoke the installed CLI without the removed `npx --no-install` behavior.

## 0.1.22

- Added the experimental Wake-native, React-first `wake test` system, `runTests()` and `TestContext`
  Node APIs, explicit `@crab-dev/wake/test` ESM/CommonJS imports, isolated V8 suite realms, Wake
  snapshots, function/network mocks, an async clock, projects, sharding, and a token-authenticated
  crash-isolated test host. ADR 0020 defines the private fast-DOM and system-Chromium boundary;
  external runner/config/plugin/result compatibility is intentionally outside the contract.
- Added typed Chromium input and browser screenshot snapshots. `toMatchScreenshot()` stores
  rendering-profiled PNG baselines and emits received PNG plus self-contained visual-diff artifacts
  without exposing raw CDP or adding a second browser event consumer.

## 0.1.21

- Added aggregate Wake Docs workspaces with isolated production bundles, deterministic manifests,
  transactional output commits, one-port lazy/eager development mounts, scoped Live Reload events, and
  embedded or standalone workbench presentation.
- Fixed MDX JSX structure generation by lifting block JSX and splitting mixed paragraphs at AST
  boundaries, preventing invalid paragraph/block nesting without changing inline JSX or component
  Markdown children.
- Fixed constrained, defaulted, and comma-disambiguated generic arrow functions in TSX so Wake
  parses them as TypeScript instead of emitting cascading JSX diagnostics.
- Added a TypeScript 7 compatibility gate covering strict type checking, TS/TSX erasure, module
  extensions, value transforms, and production/development JSX runtime execution.
- Fixed top-level TypeScript overload signatures so only their implementation is emitted, and
  removed false runtime dependencies from imports and exports containing only inline `type`
  specifiers.

## 0.1.20

- Added a modern interactive terminal console with editable commands, history, Unicode-aware selection, clipboard copy and paste, and safe development-server opening across Rust and npm CLIs.
- Added source-located compiler diagnostics with numbered code frames across Rust and npm build, bundle, watch, and development terminals.
- Added binding-aware Crab CSS semantic values, scoped automatic property and value completions, and deterministic suggestion ranking in the VS Code language service.
- Made Wake Docs accent colors optional and confined accent-derived component tokens to Demo previews without rewriting global workbench semantics.
- Preserved side effects inside `void` expressions during minification so editor and application commands cannot be deleted.

## 0.1.19

- Fixed preserve-module CommonJS output so every generated file defines the default and namespace interop helpers it uses.
- Made repeated library builds reliable on Windows by keeping output directories stable, skipping unchanged files, and rolling back failed per-file commits with actionable diagnostics.

## 0.1.18

- Added native component-library ESM, CommonJS, declaration, and extracted CSS builds through `wake library build` and `buildLibrary()` without changing application builds.
- Added strict Rust-native token and docgen generators through `wake library token`, `wake library docgen`, `generateCssToken()`, and `generateDocgen()`.
- Added `defineTokens()` to `@crab-dev/css` for deeply immutable design tokens that can be safely evaluated across module boundaries.
- Added stable package-prefixed CSS class names, PnP-aware static analysis, transactional library outputs, and fail-closed public type diagnostics.

## 0.1.17

- Added AST-driven CSS parsing shared by compilation, CSS-in-JS nesting, editor diagnostics, and semantic highlighting, removing the legacy TextMate injection grammar.
- Added Node library bundle APIs and CLI support with incremental rebuild coverage and updated documentation.
- Added complete CI release coverage for all seven public npm packages and GitHub-only multi-platform VSIX releases.

## 0.1.16

- Added Node 20 CommonJS single-file bundles with atomic exact-outfile writes, host externals, declaration-ordered Node conditional exports, usable source-map results, and matching Rust/npm CLI support.
- Automatically loaded Crab UI component CSS from package identity across `node_modules`, workspaces, and Yarn PnP virtual, unplugged, and zip layouts without runtime CSS imports.
- Added issuer-scoped Yarn PnP dependency fallbacks for Components workbenches while preserving aliases, package-owned dependency versions, exports errors, and ambiguous virtual-locator rejection.
- Preserved configured Demo accent colors independently from the neutral workbench theme.
- Added a Yarn 4.16 Plug'n'Play release gate that packs all six local npm packages and verifies the Components runtime, hashed CSS link, and direct and transitive component styles.
- Preserved ESM default and re-exported bindings in minified code-split builds while retaining correct CommonJS default and namespace interop.
- Made dev-server startup wait for file-watcher registration and canonicalized project paths, eliminating missed immediate edits across Windows short/long path aliases while surfacing watcher initialization failures to API callers.

## 0.1.15

- Preserved explicitly unset component Props, non-default Args, selected demos, and viewport state across copied URLs, refreshes, and browser navigation.
- Recovered component previews after control changes or resets and reported React render errors and unhandled promise rejections in the workbench.
- Prevented the Windows CLI and Node-API library from racing to write the same debug PDB during workspace builds.
- Added complete stable and experimental Node.js API references, restored versioned engineering documentation, and enforced documentation routes and links in CI.

## 0.1.14

- Rebuilt the Components workbench with published Crab UI controls, responsive drawers, compact toolbars, source dialogs, and mobile-first layouts.
- Changed the default documentation locale to Simplified Chinese while preserving explicit English configuration.
- Updated the React documentation fixture to consume the published Crab Button package and use Chinese-first content.

## 0.1.13

- Preserved complete function parameter lists during production minification, preventing undefined bindings in Motion and Framer Motion bundles.

## 0.1.12

- Flattened installed dependencies by npm name, version, and package subpath while preserving distinct versions, peer contexts, Yarn PnP virtual instances, and local workspaces.
- Preserved CommonJS and cyclic-module factory lifecycles and resolved the React jsxDEV runtime lazily to prevent cycle-captured exports.

## 0.1.11

- Added production compatibility for dependencies published with React jsxDEV, including Yarn Plug'n'Play package layouts.
- Documented and verified relative public_path = "./" assets for Electron and file:// builds.

## 0.1.10

- Preserved mangled names for exports declared through object and array destructuring.
- Fixed `cancelFrame is not defined` in bundled Motion dependencies.

## 0.1.9

- Added webpack-style runtime module and cache namespaces.
- Prevented module-factory parameter collisions with imported bindings.
- Stabilized large generated modules against linker, tree-shaking, and mangle divergence.

## 0.1.8

- Prevented empty hoisted registry bodies from emitting invalid comma-only JavaScript expressions.
- Restored reproducible release builds by locking available compatible transitive dependencies.

## 0.1.7

- Prevented empty hoisted registry bodies from emitting invalid comma-only JavaScript expressions.

## 0.1.6

- Lowered import.meta.hot and import.meta.url for classic-script chunks.
- Preserved explicit keys in nested object destructuring patterns.
- Preserved required parentheses when nullish coalescing is mixed with logical operators.
- Prevented mangled declarations from colliding with preserved import aliases.
- Parenthesized retained object and anonymous-class initializers after tree shaking.

## 0.1.5

- Stabilized Windows incremental rebuild events by coalescing delayed file notifications.

## 0.1.4

- Added the opt-in Storybook-like documentation component workbench.
- Fixed Yarn PnP packages that expose entries and subpaths through `package.json#exports`.
- Expanded TypeScript and TSX parsing for optional arrow parameters, generic JSX, generic async arrows, and indexed type queries.
- Added source module paths to build diagnostics and corrected `wake parse` source-type selection.

## 0.1.3

- Improved the npm development-server terminal panel with Rust CLI-aligned styling, startup timing, rebuild progress, diagnostics, and color controls.

## 0.1.2

- Updated the npm release pipeline for private GitHub repositories while preserving immutable tarball audits.

## 0.1.1

- Fixed cross-platform output paths and source-map source names.
- Fixed concurrent documentation generation atomic-write races on Windows.
- Stabilized Windows native builds by pinning the NAPI-RS CLI.
- Aligned CI coverage with the supported Node.js 24 and 26 releases.

## 0.1.0

- First Wake npm release.
- Added native build, bundle, build-context, dev-server, and documentation APIs.
- Added experimental tokenize, parse, transform, and semantic-analysis APIs.

The experimental subpath may change during the 0.x release series.
