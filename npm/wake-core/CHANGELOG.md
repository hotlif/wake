# @crab-dev/wake-core

## 0.9.0

### Patch Changes

- c3cd6b2: Wake now reuses unchanged modules and source maps across edits, batches file notifications before rebuilding, and releases inactive source text under memory pressure. Deep import graphs no longer exhaust the JavaScript stack during module evaluation, and circular imports preserve live bindings and evaluation failures.
  
  Incremental builds also refresh component style associations when stylesheets are added or removed, package names change, or style rules are updated.

## 0.8.0

No changes in this release.

## 0.7.0

No changes in this release.

## 0.6.1

No changes in this release.

## 0.6.0

No changes in this release.

## 0.5.0

### Minor Changes

- e6a66f1: Offer a build-only Node distribution without the browser compiler or bundled test host. Defer terminal initialization for plain CLI commands and reduce persistent cache writes on small edits.
- cf52c87: The npm CLI and Node API now share one native engine for your platform. Keep optional dependencies enabled and the launcher with its matching native library when copying packages. The Rust CLI built with Cargo still runs as a standalone executable.
  
  Use command-specific help, parse TS and TSX with the correct grammar, and keep watch input out of non-interactive sessions. Invalid options and configuration now exit with code 2.

### Patch Changes

- 0f46500: Preserve live AOT DOM reads in synchronous collection callbacks and through static ESM re-exports. Keep JavaScript call receivers, writable destructuring, setter effects and event factory initialization intact. Update keyed JSX branches when their identity changes.
  
  Library builds now diagnose indirect calls to value hooks through local re-exports. Import these hooks directly from `@crab-dev/aot-dom` in the module that calls them and use a separate re-export for the public API.
- 0f46500: Reuse inert DOM templates for fixed editable rows with named attributes and uncontrolled text inputs. Preserve drafts across same-key updates. Upgrade the compiler and runtime together before consuming libraries that import the new internal `jsxRecord` helper.
- 0f46500: Compile closed scalar expressions and controlled text fields with smaller DOM helpers. Load pre-update measurement logic only when requested. Align the runtime declarations with the published exports and keep private helpers in generated library declarations local. Upgrade Wake and the DOM runtime together, then rebuild precompiled components.
- 97b6fa8: Reuse file validation workers across all four checks when writing bundle outputs. One-shot builds without source maps or a persistent cache also skip collecting unused mapping data.
- 13ac5b0: Reduce repeated path resolution when saving files in projects with large Yarn PnP installations. Reuse the module graph for eligible single-file edits with `createBuildContext` and refresh ambiguous aliases conservatively. On Windows, reuse generated application scripts and source maps in memory during directory publication.
- 2d71f4a: Reuse unchanged module mappings during incremental builds and shorten the development server's wait after isolated source edits. Keep the full quiet period for atomic saves and batches.
- 0bd35a4: Default to lightweight terminal output for development and list the largest build assets. Use `--ui tui` for the full-screen dashboard. Keep the latest activity, server URL and exit hint visible in smaller terminals and clear stale errors after recovery.
- 43f99aa: Reduce rebuild work for unchanged file notifications and edits that preserve link semantics. Start preparing Windows output handles earlier on medium-sized projects while retaining all publication checks.
