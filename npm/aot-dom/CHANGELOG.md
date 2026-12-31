# @crab-dev/aot-dom

## 0.9.0

No changes in this release.

## 0.8.0

No changes in this release.

## 0.7.0

No changes in this release.

## 0.6.1

### Patch Changes

- 4d8863d: Detect repeated update jobs in development JSX, reuse scheduler queue entries and reduce temporary allocations. Fixed-template keyed rows reserve binding fields to reduce live heap use. Production JSX can fold multiple literal spreads of fixed string attributes on native elements while retaining explicit bindings and click handlers.
  
  Closed scalar mounts can now select a subscription strategy for each text and attribute binding. The compiler emits direct subscriptions for fixed inputs, skipping initial dependency collection even when a neighboring binding switches between signals. Closed mounts now emit flat DOM instructions and native property names. The runtime schedules numeric offsets and shares update functions within each mount. This replaces the previous internal plan format. Rebuild with the matching compiler and runtime.
  
  Larger closed scalar trees now share a static DOM program per local component. Mounts address nodes by index and bind live inputs without building an intermediate JSX tree.
- 4d8863d: Fix an update loop when a component uses `useBeforeUpdate` and spreads getter properties onto a DOM element. Updates now finish without requiring a `bind` workaround.

## 0.6.0

No changes in this release.

## 0.5.0

### Minor Changes

- 0f46500: Limit mixed keyed inserts to the row templates needed in each gap. Add optional `frameBudgetMs` to progressive lists and individual transitions so later batches can respond to browser frame timing within the existing edit cap. Fixed batches remain the default.
- 0f46500: Add an optional scheduler entry with useProgressiveList for cancellable list updates, synchronous completion and automatic cancellation on unmount.

### Patch Changes

- 0f46500: Keep other roots updating when a measurement or effect fails and let outer error boundaries handle failures in fallback content. Preserve derived updates across failed commits, cancel pending work on disposal, and release refs and subscriptions exactly once. Keyed lists can retry a previous input after an interrupted update without remounting surviving rows.
- 0f46500: Avoid scheduling unchanged host attributes during reorders and skip redundant queue and cleanup work when disposing retained DOM subtrees.
- 0f46500: Reduce the number of nodes indexed when disposing multiple DOM subtrees. Start large, frame-budgeted in-place refreshes with a smaller batch and allow a rendering turn without depending on page-wide input counters. Overlap timer latency with frame-budgeted permutations from the first exchange. Fixed-size transitions keep their existing scheduling thresholds.
- 0f46500: Reuse inert DOM templates for fixed editable rows with named attributes and uncontrolled text inputs. Preserve drafts across same-key updates. Upgrade the compiler and runtime together before consuming libraries that import the new internal `jsxRecord` helper.
- 0f46500: Limit the second batch of an adaptive refresh or permutation when a timer runs before the next frame despite a yield. Use the reduced allowance to estimate throughput without adding more timer turns.
- 0f46500: Preserve keyed rows, focused inputs and selections across empty children and template updates. Clean up transferred DocumentFragment contents on unmount. Publish context before measurements, recheck mixed binding dependencies and settle select values after option updates.
  
  Resolve DOM attribute and event aliases in source order, preserve CSS shorthand precedence and write enumerated HTML booleans as strings. Type conditional prop overrides and select values more accurately.
- 0f46500: Share subscriptions for plain attributes on retained DOM elements. When a ref is added during an update, refresh earlier retained attributes before calling it.
- 0f46500: Keep the keyed index when removing one immutable template row. Reduce allocations for host attributes, component cleanups, text subscriptions and nested updates.
- 0f46500: Avoid redundant progressive list commits for shared prefixes and publish both final records when an exchange settles both positions.
- 0f46500: Align the static SVG and template helper declarations with generated calls. Preserve two-argument templates. Prevent unsafe widening of writable progressive lists under strict function types. Both keyed and progressive lists now reject keys outside the documented string, number and bigint types.
- 0f46500: Account for all progressive batches that share a render interval. Yield an extra timer turn when the previous interval used most of the frame budget. Overlap timer waits for fast same-length updates within a request and expire that optimization after a rendering delay.
- 0f46500: Settle progressive list requests after the outermost commit. Nested finishes now report unhandled failures from the list's mount root, preserve cancellation during commit, and keep unrelated root failures from rejecting successful updates.
- 0f46500: Reuse detached template clones across short gaps when restoring homogeneous keyed lists. Retained rows keep their DOM nodes and editors. Unused clones stay local to the current update.
- 0f46500: Compile closed scalar expressions and controlled text fields with smaller DOM helpers. Load pre-update measurement logic only when requested. Align the runtime declarations with the published exports and keep private helpers in generated library declarations local. Upgrade Wake and the DOM runtime together, then rebuild precompiled components.
- 0f46500: Insert contiguous gaps in keyed template lists without allocating temporary markers for each gap. Scale timer overlap with the requested frame budget when adaptive scheduling is enabled.
- 0f46500: Share HTML templates across staged and keyed mounts, reduce per-row storage, and avoid redundant descendant checks when clearing a table after a verified deletion.

## 0.4.3

No changes in this release.

## 0.4.2

No changes in this release.

## 0.4.1

No changes in this release.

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

## 0.3.0

No changes in this release.

## 0.2.0

### Minor Changes

- c3813ee: 这是一次不兼容的 0.x 更新。Wake 的 JSX、Docs、测试、Lint 和组件联邦已切换到 @crab-dev/aot-dom。旧的 React 配置、适配器和预设已移除。
  
  应用需安装同版本的 @crab-dev/aot-dom，使用 mount 和返回的清理函数管理组件，将配置段改为 [aot_dom]。组件测试和联邦入口分别改为 @crab-dev/wake/test/dom 和 @crab-dev/wake/federation/dom，Lint 预设改为 aot-dom@1。
  
  Wake Lint 和 Crab CSS 的 VS Code 扩展只启用 JavaScript 和 TypeScript 语言模式。命令行构建与 lint 继续处理 JSX 和 TSX 文件。
  
  组件中的筛选和汇总可以直接声明为普通常量。无依赖参数的 useEffect 和 useLayoutEffect 自动追踪同步读取，无关状态更新不再重复触发已有订阅。编译器和 JSX 运行时请一起升级。
  
  生产入口按需加载宿主模板实现。简单挂载可省去列表行的属性代理。模板只支持当前编译器生成的结构，升级时需要重建应用和预编译组件库。
