---
"@crab-dev/aot-dom": patch
---

Fix an update loop when a component uses `useBeforeUpdate` and spreads getter properties onto a DOM element. Updates now finish without requiring a `bind` workaround.
