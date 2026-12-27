# @crab-dev/federation

Experimental sandboxed micro-apps. The runtime depends only on `@crab-dev/dependencies`.
Build guest factories with Wake. Only the host imports the package root. Guests
can import `signal` and `onDispose` from `@crab-dev/federation/instance`.


Use `@crab-dev/federation` for micro-apps. The only accepted
execution mode here is `sandbox` under `wake.federation.manifest.v1` and
`wake.federation.v1`. Rebuild the host, components and locks together. Old
same-page factory releases are rejected. Ordinary `container` modules,
`loadRemote`, `createTrustedDomBridge` and `createTrustedContainerBridge`
run with full host privileges. Only use those APIs for trusted libraries.

Each mount gets a new srcdoc iframe with sandbox="allow-scripts", no src URL
and an opaque origin. A static, hash-authorized bootstrap creates a MessageChannel.
The host authenticates the initial window, ticket and opaque origin. It fetches
approved resources without credentials or redirects, checks their MIME type,
size and SHA-384, and passes bytes through a dedicated port. Each frame creates
its own temporary blob module URLs. Frames share a bounded host byte cache.

The bootstrap hash is reused across mounts. Every frame gets a fresh handshake
ticket. Each installation allows four to eight concurrent handshakes according
to the browser's reported CPU count. Queued launches can be cancelled. The
slot is released before guest lifecycle code runs. Live frames are independent.

During navigation the host reads the approved entry and up to five static
resources within a 2 MiB batch budget. An oversized entry travels alone.
After authentication the mount message carries completed reads. Pending reads
remain available through the same port. Lazy imports stay demand-driven.
Scripts of at least 64 KiB use immutable Blobs from the dependency center.
Each realm revokes its own object URLs after registration.
Each evaluates its own dependencies, including AOT DOM and JSX. Host objects
and provider tables cannot be passed in. Leave bundled fallbacks enabled.

### Publish a lifecycle

In `wake.config.toml`, declare the entry and a non-default scope.

```toml
[federation]
enabled = true
name = "orders"

[federation.exposes."./Card"]
entry = "src/card.ts"
mode = "isolated"
scope = "cards"
```

The remote default export implements `ComponentLifecycle`. The `crab-realm` adapter
also expects a lifecycle supplied by the remote. Wake has no dependency on Crab UI.

```ts
import type { ComponentLifecycle } from '@crab-dev/federation'

const drafts = new Map<string, string>()
export default {
  mount({ mountRoot, props, emit, signal }) {
    const button = document.createElement('button')
    button.textContent = props.id
    button.addEventListener('click', () => emit('open', { id: button.textContent }), { signal })
    mountRoot.append(button)
    return button
  },
  update(button, { props }) { button.textContent = drafts.get(props.id) ?? props.id },
  unmount(button) { button.remove() },
} satisfies ComponentLifecycle<{ id: string }, HTMLButtonElement>
```

Supply an explicit data contract in `components.json`. Optional field names end in
`?`. Values may be `string`, `number`, `boolean`, `null`, `structured`, a non-empty
array of string literals, or a nested field object. Slots are names of host-owned DOM nodes.

```json
{
  "publisher": "acme",
  "components": {
    "./Card": {
      "path": "orders/v1/Card",
      "apiMajor": 1,
      "adapter": "lifecycle",
      "props": { "id": "string", "view?": ["summary", "detail"] },
      "events": { "open": { "id": "string" } },
      "slots": ["title"]
    }
  }
}
```

Run `wake federation build --components components.json` or
`await buildFederation({ components: 'components.json' })`. The standalone output
defaults to `dist-federation`. Publish content-addressed `dependencies/` assets first, then immutable
`releases/<buildId>/` manifest pages and the component descriptors. Retain older
releases and their referenced assets for existing pages. Approved assets with
identical integrity, size, kind and MIME share a transfer across origins. Each
iframe still evaluates its own modules. Serve the descriptor at the configured
origin-root path with `application/json`. Serve JS and CSS with accurate MIME types,
CORS and exact decoded asset bytes. The descriptor, manifest and assets must share
an origin. Use `--sourcemap` to publish maps.

### Approve and install in the host

Load `wake-components.lock.json` from the trusted host deployment. Never take a
lock from the component at runtime. Use HTTPS or loopback in development.

```ts
import { installFederationComponents } from '@crab-dev/federation'

const src = 'https://components.example.com/orders/v1/Card'
const runtime = installFederationComponents({
  locks: { [src]: approvedLocks['orders/v1/Card'] },
  ui: { [src]: ['dialog', 'notification'] },
})
const controller = new AbortController()
const bridge = runtime.createBridge(src, {
  signal: controller.signal,
  emit(type, detail) { console.log(type, detail); return true },
  onRemount() { /* unmount and mount a new bridge from the host */ },
})
await bridge.mount(document.querySelector('#orders')!, { id: '42' }, { slots: {}, config: {} })
await bridge.update({ id: '43' }, { config: {} })
await bridge.unmount()
```

Use a connected, empty host with an explicit height. Mount and update return
acknowledgements. Instances and DOM handles stay private. Slots copy textContent
only. Config nonce is redacted. Do not send secrets in props, slots or config.
Events are checked against the declared schema. The host accepts at most 256
events and UI requests per second per instance. Event details allow 4096 nodes,
24 nesting levels and 65536 UTF-16 units across keys and string values.

A guest can call `await context.ui('dialog', 'Continue?')`. Explicit per-URL
grants cover dialog, drawer, notification, tooltip, popover and loading.
The host renders plain text and owns dismissal. At most one surface per
instance may be active. Requests for ungranted surfaces reject. Messages
are untrusted data. Authorize sensitive operations separately on the host.
Never interpret guest content as HTML or executable code.

### Build a host with the same factory format

Create a local `host.json` containing `{"host":{"entry":"src/app.ts","scope":"main"}}`.
Run `wake federation build . --components host.json --cache` and serve the
generated directory at `/local/` on the host origin. In a separate bootstrap,
load the generated plan directly in the browser so its relative URLs remain valid.

```js
import { installFederationComponents } from '@crab-dev/federation'
const host = (await import('/local/host.mjs')).default
const runtime = installFederationComponents({ host, locks })
await runtime.ready
```

Never accept a host plan from a guest. The entry runs with full page privileges.
Do not also bundle the application entry in the bootstrap. Ordinary `wake build`
keeps its own chunk format. Only eligible providers with identical verified
bytes share transfers while in flight or resident. Each realm evaluates its own
modules. Disposal releases runtime registrations and styles. Host code must
clean up its own effects. The page CSP must allow the blob module scripts and
generated styles. Test the inherited frame policy before deployment.

With `--cache`, optionally set `WAKE_DEPENDENCY_CACHE` to an absolute directory
writable only by trusted builds. This shares compiler cache entries across
projects. Each deployment still produces and authorizes its own descriptors.

### Sharing verified resources with the host

By default each installation owns its cache. To reuse the same verified resource
in the host and its frames, install one copy of `@crab-dev/dependencies` and pass
a center created by that module instance. Each resource must be independently
authorized before use. Only a trusted local host plan can start host factories.

```ts
import { createDependencyCenter } from '@crab-dev/dependencies/runtime'
import { installFederationComponents } from '@crab-dev/federation'

const dependencies = createDependencyCenter()
const runtime = installFederationComponents({ locks, dependencies })
// At shutdown, stop consumers before releasing the host-owned cache.
runtime.dispose()
dependencies.dispose()
```

Manifest eviction preserves container release and page integrity pins for the
lifetime of the session. Only active requests count against the concurrency
limit. Use a fresh session to approve a different release.

### Lifetime and deployment

Use `await bridge.unmount()` for one instance. Call `runtime.dispose()` to
tear down all instances and cancel pending preloads and development changes.
Disposal releases the runtime-owned cache and registration. Install a new runtime to
start again. Both operations are idempotent.

Unmount aborts pending host work, closes the port, removes host UI and discards
the frame immediately. Guest unmount and `onDispose` run best effort on pagehide.
Never wait for them to save data. The instance subpath exports only `signal`
and `onDispose`. Use browser timers and listeners in the private document.
A mount or update has a default 15000 ms deadline (`lifecycleTimeoutMs`).
Optional `onPhase` reports wall time. `preload` fetches startup bytes only.
`preflight` verifies all assets, including lazy chunks. Neither runs guest code.

Dynamic approvals require a canonical prefix ending in /, publisher, apiMajor
and a trusted authorize(url, signal) returning a URL-bound lock with expiresAt
in epoch milliseconds. Production pins each container for the page lifetime.
Development with static approvals supports `runtime.replaceDevelopment(nextLocks)`
for all URLs of one container, returning a rollback callback. The host owns
remounts after notification. Use `generateRealmRegistry(locks)` for Realm types.

The guest CSP denies direct fetch, nested frames, workers, forms and external
scripts. The embedding page must permit the srcdoc bootstrap and blob modules.
Incompatible inherited CSP or Trusted Types settings can prevent startup.
Sandboxing does not provide process quotas, prevent every navigation or undo
server-side effects. A hostile frame can consume CPU, attempt self-navigation
or send ambient postMessage traffic. Reject unsolicited messages in the host.
Only the dedicated port carries Wake commands. Use approved publishers.

### High-latency connections

A single-component release embeds the exact manifest in the trusted approval
when its escaped JSON string fits in 16 KiB. The descriptor still authenticates
the manifest. Larger or multi-component releases use the normal manifest URL.
Omit the optional `manifest` field when assembling a host lock with a tighter
total budget. A malformed or unauthenticated inline manifest fails closed.

Use `runtime.prefetch([src], signal)` for an anticipated route or
`const stop = runtime.prefetchOnIntent(link, [src])` for a navigation link.
Call `stop()` when removing the link. After sustained hover or focus the host
fetches only static dependencies. Leaving and blurring cancels unused requests.
Hints skip hidden pages, Save-Data and 2G. Each hint processes one component at
a time with up to four asset reads, reduced to two for 3G or below 2 Mbps.
The default delay is 80 ms. It falls to 45 ms when the browser reports at
least 200 ms RTT with adequate bandwidth. On 3G or below 2 Mbps it rises
to 150 ms. Explicit preload and user-initiated mounts remain available.

### Sandbox interaction hints

Set `intentPrefetch: true` in the host's `installFederationComponents` policy
to enable speculative downloads inside sandboxed components. The default is
off. Wake recognizes direct literal relative imports on native JSX buttons
and links, for example:

```tsx
<button onClick={() => import('./dialog')}>Open</button>
```

The compiler marks eligible elements with a reserved `data-wake-intent`
attribute. Spread props, conditional handlers, custom components and ambiguous
targets are skipped. The frame sends an opaque key. The host resolves it only
within that component's verified graph. The same delay and network rules as
route hints apply. Leaving, blurring or unmounting cancels unused work.
Each hint covers just the target script and its styles, at most six resources
and 1 MiB total (256 KiB on constrained connections). The real import still
controls factory registration, evaluation and style application. If the user
never clicks, a sustained hover can consume bandwidth without opening the UI.

Run `WAKE_NETWORK_BENCH=3 corepack yarn node --test npm/federation/test/federation-auto.browser.mjs`
with WAKE_CLI and WAKE_SYSTEM_BROWSER_PATH set. The fixture delays individual
asset responses, including a serialization cost for bandwidth profiles. It
measures mount, the first nested lazy update and remount after host startup.

### Nested dynamic imports

For a single-module entry or async chunk whose first expression directly
imports a literal module, Wake can emit a graph-local `parallel` index. This
also covers a first variable initializer, a default export and an immediate
`await import(...)`. When the parent is requested, its reader can start the
child script and styles concurrently. It keeps up to six pending resource
handles and 2 MiB per reader. The actual import controls evaluation and style application. Functions, conditional branches, preceding
statements and ambiguous chunk layouts keep their normal demand-driven timing.

For host and sandbox builds, a small async parent and its unconditional
leaf may share one script and one registration pass. Each must be at most
8 KiB before compression and have no extracted styles or static chunk
imports. The child must have a single incoming edge. The two graph indices
remain separate, with the same script URL and an indexed source map. Entry
chunks, independently reachable leaves and provider graphs keep their own
delivery boundaries. Deploy the matching host runtime with new factory builds.

The network benchmark reports `immediate: true` for the top-level import
fixture and `false` for the separate function-call fixture. Compare matching
fixtures across builds.

### Measuring the lazy pair threshold

Use a local Ant Design Pro 2.3.1 checkout and set `WAKE_CLI` and
`WAKE_SYSTEM_BROWSER_PATH` to absolute executable paths. Build the federation
and dependency runtime packages first. From the repository root run

```sh
node npm/federation/test/locale-threshold.mjs "$PRO"
WAKE_BENCH_KBPS=512 node npm/federation/test/locale-threshold.mjs "$PRO"
WAKE_BENCH_KBPS=512 WAKE_BENCH_SINGLE=1 node npm/federation/test/locale-threshold.mjs "$PRO"
```

The benchmark copies the project's locale sources and adds eight async
adapters. It measures their delivery through Wake's host runtime. It does
not run the Umi dashboard or change independent React.lazy boundaries.
The fixture replays 0, 4, 8, 16 and 32 KiB pairing limits on the same
factory bytes and verifies the 8 KiB descriptor against the compiler output.
Zero disables pairing. One untouched locale remains unreachable in each run.

Each limit runs five times in rotated order. The local HTTP/1.1 server adds
250 ms per resource and optionally queues gzip responses against a shared
bandwidth budget. This models latency and serialization without congestion
control. Read startup and lazy times in milliseconds and bytes as gzip body
sizes. Startup includes host.mjs and the entry factory. Browser launch,
the common runtime, HTML and HTTP headers are excluded. Each sample gets
a fresh host, uncached paths and a repeated import in the same realm.
