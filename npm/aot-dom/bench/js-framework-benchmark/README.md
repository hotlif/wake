# AOT DOM and framework keyed CPU benchmarks

Both entries render in Chrome from an empty HTML mount point. They use the upstream
table markup and stylesheet, row IDs as keys, and the nine CPU cases registered by
the upstream runner. The AOT DOM app uses Wake's production bundler, public JSX,
and `keyed` with immutable row identities. One selected ID drives the active row.
The `useList` swap copies the array and passes both changed positions to the
runtime. Each mount checks its own version before skipping the full comparison.
Each record holds a string in a `createTextCell` binding. A partial update writes
every tenth label without replacing the array or rerunning the row views. The six
buttons capture their constant IDs, labels and actions at mount. Updating rows
does not reevaluate those controls. Event handling and DOM updates stay in the runtime.
The reference is the upstream
React Hooks production build from the same checkout and its locked dependencies.

Use the upstream [Chrome 158 release](https://github.com/krausest/js-framework-benchmark/releases/tag/chrome158)
at `e18468299ade0fee7724ca2bc807faf7a191084e`. Check out the runner, server, stylesheet,
and React Hooks entry in the workspace's ignored benchmark scratch area.

```sh
git clone --branch chrome158 --depth 1 --filter=blob:none --sparse https://github.com/krausest/js-framework-benchmark.git .tmp/aot-dom-js-framework-benchmark/upstream
git -C .tmp/aot-dom-js-framework-benchmark/upstream sparse-checkout set webdriver-ts server css frameworks/keyed/react-hooks
npm ci --ignore-scripts --prefix .tmp/aot-dom-js-framework-benchmark/upstream/server
npm ci --ignore-scripts --prefix .tmp/aot-dom-js-framework-benchmark/upstream/webdriver-ts
npm ci --ignore-scripts --prefix .tmp/aot-dom-js-framework-benchmark/upstream/frameworks/keyed/react-hooks
```

Run with Node and pass the paths to a current Wake CLI and a Chrome executable.
The sample count defaults to 20 per framework and operation. Pass `smoke` in place
of the count to check both production builds and execute each official case once.

```sh
node npm/aot-dom/bench/js-framework-benchmark/run.mjs .tmp/aot-dom-js-framework-benchmark/upstream <wake> <chrome> 20
```

The script stages the AOT entry under `frameworks/keyed/aot-dom` in the upstream
checkout. It runs the upstream keyed check and CPU runner with the selected frameworks
under the same Chromium and per-case throttling. Each completed measurement writes
the original per-framework JSON files and a summary with environment metadata to
a new `.tmp/aot-dom-js-framework-benchmark/run-*` directory.

## Documentation comparison

Use Node 24.15 or newer in the 24.x line for the Angular CLI. Start with the
checkout and installs above. Add the five other keyed entries and build their
production bundles with the upstream scripts. Set `WAKE` and `CHROME` to their
executable paths and run these commands in Bash:

```sh
upstream=.tmp/aot-dom-js-framework-benchmark/upstream
git -C "$upstream" sparse-checkout add frameworks/keyed/vue frameworks/keyed/vue-vapor frameworks/keyed/angular-cf-signals-nozone frameworks/keyed/svelte frameworks/keyed/solid
# Keep esbuild in this npm checkout independent of the parent Yarn PnP workspace.
printf '%s\n' '{"ignorePatternData":".*","packageRegistryData":[]}' > "$upstream/.pnp.data.json"
for name in vue vue-vapor angular-cf-signals-nozone svelte solid; do
  npm ci --ignore-scripts --prefix "$upstream/frameworks/keyed/$name"
  npm run build-prod --prefix "$upstream/frameworks/keyed/$name"
done
node npm/aot-dom/bench/js-framework-benchmark/run.mjs "$upstream" "$WAKE" "$CHROME" \
  14 --frameworks --interleave 1 --case 01_run1k --case 02_replace1k \
  --case 03_update10th1k_x16 --case 05_swap1k --case 09_clear1k_x8
```

`--frameworks` adds these prebuilt entries to the default AOT DOM and React
comparison. Each entry must have exactly one production JS file and pass the
upstream keyed check. The `vue` and `vue-vapor` entries use separate upstream
lockfiles. Keep the prerelease suffix in the Vapor version. The comparison
includes differences in Vue versions and application code as well as rendering mode.
Each operation runs in fourteen rounds. Rotate the starting
framework after each consecutive pair of forward and reverse rounds. This puts
each framework in every position twice. The homepage reports the median of
all fourteen total times per entry and operation in this single run. The details
page also reports script medians from the same samples. The generator checks
both metrics against the raw results and the interleaved measurement order.
For an optimization experiment, combine `--frameworks` with `--before <previous-main.js>`
to include the previous AOT DOM bundle alongside the same seven entries.
Keep this eight-entry measurement separate from the homepage snapshot.
Regenerate `docs/site/dom-results.ts` from the completed run, then update the
environment and observations in `docs/start/dom-benchmark.mdx`:

```sh
node npm/aot-dom/bench/js-framework-benchmark/docs.mjs <run-directory>/summary.json
```

## Scaling the table

After the seven-entry run, keep the same checkout, built scripts and Chrome.
Run the separate size comparison with the path to its summary.

```sh
node npm/aot-dom/bench/js-framework-benchmark/scale.mjs "$upstream" <run-directory>/summary.json
```

Each fresh page uses the application's own buttons to create, replace, update
every tenth label, swap rows 2 and 999, then clear. It completes one untimed
cycle before a timed cycle of the same size. Check all row IDs, labels and
keyed identities in the warmup. Use the upstream trace parser on a separate
trace per click. Retain the original slowdown factors. Alternate 1,000 and
10,000 rows within each pair and rotate framework order across 14 rounds.
This tests a sequence of interactions. Its warmup and table state differ from
the isolated upstream cases, so compare sizes within this series only.
The output directory contains one trace per click, the full schedule and
raw metrics in `scaling.json`, and the two tables in `tables.md`. Update
the size comparison in `docs/start/dom-benchmark.mdx` from these tables.

## Comparing builds

For a focused before/after comparison, pass the previous production bundle
with `--before` and select upstream CPU cases with repeated `--case` arguments.
The builds run in the same session. The summary records each build's hash.
Pass `--react` to include the locked upstream React Hooks build in that session.

```sh
node npm/aot-dom/bench/js-framework-benchmark/run.mjs .tmp/aot-dom-js-framework-benchmark/upstream <wake> <chrome> 20 --before <previous-main.js> --case 05_swap1k --case 06_remove-one-1k --case 09_clear1k_x8
```

To compare keyed creation and append across all three builds:

```sh
node npm/aot-dom/bench/js-framework-benchmark/run.mjs .tmp/aot-dom-js-framework-benchmark/upstream <wake> <chrome> 20 --before <previous-main.js> --react --case 01_run1k --case 07_create10k --case 08_create1k-after1k_x2
```

For a noise-sensitive comparison, add `--interleave 3` and use 18 samples per
build and case. The script feeds three samples at a time to the upstream CPU
worker, reverses and rotates build order between blocks, and keeps each block's
raw samples and traces. The same upstream worker and result writer determine
the timings and metrics.

## Work counters

The JSX probes follow the generated code. Immutable rows can use `bindSnapshot`,
`refreshSnapshot` and `releaseRow` without one scope per item. Fixed-shape builds use `jsxRows`,
`fixedRow` and `jsxTemplate`. Generic builds use `createFactory`, `attributes`,
`propsFor` and `rowSources`. Only compare function counts for probes present
in both builds. DOM counters are independent of helper names.

Run the counter tests in Chromium. They instrument native prototype methods,
and a simulated DOM may implement one operation through several other methods.

```sh
wake test --root npm/aot-dom/bench/js-framework-benchmark counter.test.mjs --environment browser --serial
node --test npm/aot-dom/bench/js-framework-benchmark/interleave.test.mjs
```

Run the counters separately against a completed measurement. The counter verifies
the production bundle hashes, reuses the upstream CPU actions and warmups, and
records only the measured action. It saves the results beside the measurement.
For a `--frameworks` run the counter follows each entry's production path and
checks row identity in the page body, including entries without a `#main` mount.
For the current immutable AOT DOM entry, the five homepage cases also check
the work per action. Creation and replacement insert all rows in one call.
Replacement and clear release one group. A partial update retains every row
and changes 100 text nodes. Swapping retains every row and moves two of them.
The counter writes `counts.json` before checking these limits so a failure
can be traced back to the measured production bundle.

```sh
node npm/aot-dom/bench/js-framework-benchmark/count.mjs .tmp/aot-dom-js-framework-benchmark/upstream <wake> <run-directory>/summary.json
```

- Native call counts distinguish creating detached nodes from inserting, moving,
  and removing connected nodes. Attribute calls include attempted removal of a
  missing attribute. Mutation records and row identity are recorded separately.
  Connected insertion calls count a fragment once, while connected inserted
  nodes count each child that entered the document through that fragment.
  Inserting several fragments before a marker counts as one call and as many
  connected insertions as there are child nodes. Template clones are counted
  separately from element creation calls.
- AOT DOM function counts come from entry probes in a diagnostic copy of the
  measured JavaScript. The source map resolves the generated declarations and
  the counter checks the original bytes against the production bundle hash
  before inserting probes. Function entries count attempted work, including
  subscriber checks and reconciliation calls that can skip work.
  In the keyed sample, `bindSnapshot` counts mounted rows and
  `refreshSnapshot` counts refreshed rows. A partial update calls
  `writeCellText` 100 times without refreshing any row or component scope.
  A single swap evaluates the list once, without rereading button props. It calls
  `moveRecords` once and skips the `swapRecords` comparison loop. An untouched group
  can release all its rows in one `releaseSnapshots` call, which also unlinks
  each text subscription. Check the removed row count against both the
  connected DOM calls and the mutation records.
- Before/after reports count native DOM calls for every selected build. To
  count AOT DOM function entries for the baseline as well, pass its archived
  sourcemapped JavaScript as the fourth argument. The counter checks those
  bytes against the recorded baseline hash before probing it.
