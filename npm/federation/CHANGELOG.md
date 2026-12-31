# @crab-dev/federation

## 0.9.0

### Patch Changes

- @crab-dev/dependencies@0.9.0

## 0.8.0

### Patch Changes

- @crab-dev/dependencies@0.8.0

## 0.7.0

### Patch Changes

- @crab-dev/dependencies@0.7.0

## 0.6.1

### Patch Changes

- @crab-dev/dependencies@0.6.1

## 0.6.0

### Minor Changes

- 5b62c4b: Move the experimental sandbox host to `@crab-dev/federation` and the guest lifecycle helpers to `@crab-dev/federation/instance`. Rebuild hosts, guests and approval locks together. Call `bridge.unmount()` for one guest or `runtime.dispose()` to close the whole host session, including pending loads and development replacements.
  
  Add built-in exact-version lazy dependencies and share verified sandbox transfers across applications. Publish dependencies/ before immutable manifest pages and descriptors.
  
  Decouple the browser runtime from the Wake package. Reuse authenticated transfers through an optional host-owned dependency center and evict old manifests while retaining session release pins.
  
  Opt into a local host factory graph by passing the generated `host.mjs` default export as `host` and awaiting `runtime.ready`. Matching host and guest dependencies reuse verified transfers while preserving separate module instances. Lazy dependency chunks keep their own CSS.

### Patch Changes

- Updated dependencies [5b62c4b]
  - @crab-dev/dependencies@0.6.0
