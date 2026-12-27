# @crab-dev/dependencies

Install in a Wake application with `yarn add @crab-dev/dependencies`.

```ts
import { get } from '@crab-dev/dependencies'

const button = await get('@crab-dev/rc-button')
const pinned = await get('@crab-dev/rc-button@1.0.0')
```

Wake compiles a direct named call with a string literal to a dynamic import
relative to the calling file. Explicit versions must match the installed
package. Aliasing the named import is supported. This API requires the Wake
application compiler. It does not install packages or fetch a registry.
Standard static and dynamic imports continue to work.

For editor completion, run `yarn wake-dependency-types` in each consuming
workspace after installing or updating packages. Include the generated
`wake-dependencies.d.ts` in the TypeScript project. It maps installed direct
dependencies, optional dependencies and peers to their module types.
Without generation, get returns a module with unknown exports.

Sandbox hosts use the runtime entry to reuse verified asset transfers.
Each frame evaluates its own modules. Only matching content can share a transfer.

The editor command uses the local Wake CLI or `WAKE_CLI` to resolve browser
imports from the workspace root. Without a compiler it reads package metadata
only. Regenerate for each workspace when its installed versions change.

### Verified assets

`createDependencyCenter()` from `@crab-dev/dependencies/runtime` creates a
cache with a default 32 MiB budget and 512 entries. Supply trusted descriptors
with URL, kind, MIME, byte size and SHA-384 integrity. The caller authorizes
sources. The center verifies each transfer and coalesces identical content.
`preload(asset, signal)` warms the cache. `load(asset, signal)` returns
a private copy safe to transfer. `loadBlob(asset, signal)` reuses immutable
content until eviction. The Blob replaces the cached byte array within the same
budget. Callers create and revoke their own object URLs. `dispose()` cancels outstanding work and
clears retained bytes. Module instances never enter this cache.

For public, immutable assets, opt into browser HTTP cache reuse across page
loads with `createDependencyCenter({ persistent: true })`. This uses Fetch
`force-cache` and the browser's own storage and eviction policy. It does not
override `no-store` or guarantee offline availability. MIME, size and SHA-384
checks still run. A verification mismatch triggers one `reload` request.
Descriptors, permissions and module instances are never persisted by the center.
