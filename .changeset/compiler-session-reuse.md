---
"@crab-dev/wake": patch
"@crab-dev/wake-core": patch
---

Wake now reuses unchanged modules and source maps across edits, batches file notifications before rebuilding, and releases inactive source text under memory pressure. Deep import graphs no longer exhaust the JavaScript stack during module evaluation, and circular imports preserve live bindings and evaluation failures.

Incremental builds also refresh component style associations when stylesheets are added or removed, package names change, or style rules are updated.
