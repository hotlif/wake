---
"@crab-dev/aot-dom": patch
"@crab-dev/wake": patch
---

Detect repeated update jobs in development JSX, reuse scheduler queue entries and reduce temporary allocations. Fixed-template keyed rows reserve binding fields to reduce live heap use. Production JSX can fold multiple literal spreads of fixed string attributes on native elements while retaining explicit bindings and click handlers.

Closed scalar mounts can now select a subscription strategy for each text and attribute binding. The compiler emits direct subscriptions for fixed inputs, skipping initial dependency collection even when a neighboring binding switches between signals. Closed mounts now emit flat DOM instructions and native property names. The runtime schedules numeric offsets and shares update functions within each mount. This replaces the previous internal plan format. Rebuild with the matching compiler and runtime.

Larger closed scalar trees now share a static DOM program per local component. Mounts address nodes by index and bind live inputs without building an intermediate JSX tree.
