# @crab-dev/wake-core

## 0.5.0

### Minor Changes

- e6a66f1: Offer a build-only Node distribution without the browser compiler or bundled test host. Defer terminal initialization for plain CLI commands and reduce persistent cache writes on small edits.

### Patch Changes

- 2d71f4a: Reuse unchanged module mappings during incremental builds and shorten the development server's wait after isolated source edits. Keep the full quiet period for atomic saves and batches.
- 43f99aa: Reduce rebuild work for unchanged file notifications and edits that preserve link semantics. Start preparing Windows output handles earlier on medium-sized projects while retaining all publication checks.
