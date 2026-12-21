---
"@crab-dev/wake": patch
"@crab-dev/wake-core": patch
---

Preserve live AOT DOM reads in synchronous collection callbacks and through static ESM re-exports. Keep JavaScript call receivers, writable destructuring, setter effects and event factory initialization intact. Update keyed JSX branches when their identity changes.

Library builds now diagnose indirect calls to value hooks through local re-exports. Import these hooks directly from `@crab-dev/aot-dom` in the module that calls them and use a separate re-export for the public API.
