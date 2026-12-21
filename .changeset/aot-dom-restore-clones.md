---
"@crab-dev/aot-dom": patch
---

Reuse detached template clones across short gaps when restoring homogeneous keyed lists. Retained rows keep their DOM nodes and editors. Unused clones stay local to the current update.
