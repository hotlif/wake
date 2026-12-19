---
"@crab-dev/wake": patch
"@crab-dev/wake-core": patch
---

Reduce repeated path resolution when saving files in projects with large Yarn PnP installations. Reuse the module graph for eligible single-file edits with `createBuildContext` and refresh ambiguous aliases conservatively. On Windows, reuse generated application scripts and source maps in memory during directory publication.
