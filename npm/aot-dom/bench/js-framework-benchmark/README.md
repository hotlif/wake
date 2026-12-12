# AOT DOM and React keyed CPU benchmark

Both entries render in Chrome from an empty HTML mount point. They use the upstream
table markup and stylesheet, row IDs as keys, and the nine CPU cases registered by
the upstream runner. The AOT DOM app uses Wake's production bundler, public JSX,
and row-local state for label and selection updates. The reference is the upstream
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

The JSX factory probe targets the shared factory used by the production JSX
helpers. Compare builds with the same probe locations before interpreting
runtime counts. DOM counters are independent of helper names.

Run the counter tests in Chromium. They instrument native prototype methods,
and a simulated DOM may implement one operation through several other methods.

```sh
wake test --root npm/aot-dom/bench/js-framework-benchmark counter.test.mjs --environment browser --serial
node --test npm/aot-dom/bench/js-framework-benchmark/interleave.test.mjs
```

Run the counters separately against a completed measurement. The counter verifies
the production bundle hashes, reuses the upstream CPU actions and warmups, and
records only the measured action. It saves the results beside the measurement.

```sh
node npm/aot-dom/bench/js-framework-benchmark/count.mjs .tmp/aot-dom-js-framework-benchmark/upstream <wake> <run-directory>/summary.json
```

- Native call counts distinguish creating detached nodes from inserting, moving,
  and removing connected nodes. Attribute calls include attempted removal of a
  missing attribute. Mutation records and row identity are recorded separately.
  Connected insertion calls count a fragment once, while connected inserted
  nodes count each child that entered the document through that fragment.
  Template clones are counted separately from element creation calls.
- AOT DOM function counts come from entry probes in a diagnostic copy of the
  measured JavaScript. The source map resolves the generated declarations and
  the counter checks the original bytes against the production bundle hash
  before inserting probes. Function entries count attempted work, including
  subscriber checks and reconciliation calls that can skip work.
- Before/after reports count native DOM calls for every selected build. To
  count AOT DOM function entries for the baseline as well, pass its archived
  sourcemapped JavaScript as the fourth argument. The counter checks those
  bytes against the recorded baseline hash before probing it.
