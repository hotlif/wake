# @crab-dev/wake

Wake is a Rust-native web builder exposed as both a Node.js library and the
`wake` command.

For Node builds without the bundled test host or browser compiler, install
`@crab-dev/wake-core` and import `bundle` from that package. Both packages
provide the `wake` command. Choose one per project.

The npm launcher forwards arguments and terminal streams to a small Rust executable.
It loads the Rust command entry from the matching platform package's native library.
The Node API uses a separate Node-API entry in that same file. Keep optional dependencies
enabled and the executable and library together. A missing or incompatible library
produces `WAKE_CLI_ENGINE` and exit code 2. The standalone Cargo CLI remains a single file.
On Windows, the launcher also supports long installation paths such as Yarn PnP's unplugged packages.

Run `wake --help` for command groups and `wake <command> --help` for the selected
command. `wake --version` prints the version number. Interactive `dev`, `docs dev`
and `build --watch` use lightweight output by default. Use `--ui tui` for the
full-screen dashboard or `--ui plain` for logs without keyboard capture.
`parse` infers JS, JSX, TS or TSX from the file extension. Both `parse` and
`tokenize` send human diagnostics to stderr and keep JSON on stdout.
Invalid arguments and configuration errors exit with 2. Source diagnostics and
failed tests exit with 1. A successful command exits with 0.
Compiler failures include `path:line:column`, a numbered source line, and a caret when the diagnostic
has a valid source span. The same structured location is available from Node build errors and server
`diagnostic` events.

```sh
npm install --save-dev @crab-dev/wake
npx wake build
```

```js
import { build, buildLibrary, bundle, generateCssToken, generateDocgen, startDevServer } from '@crab-dev/wake'

await build({ cwd: process.cwd() })
await buildLibrary({ cwd: process.cwd(), entry: 'src/index.ts' })

await generateCssToken({ cwd: process.cwd(), configPath: 'token.toml' })
await generateDocgen({ cwd: process.cwd(), entry: 'src/button.tsx' })

const server = await startDevServer({ port: 5173 })
console.log(server.url)
await server.waitUntilClosed()
```

Compiler primitives are intentionally isolated under
`@crab-dev/wake/experimental`. A `ParsedModule` is an opaque, disposable
native handle and cannot be cloned, persisted, or transferred to a Worker.

The experimental `@crab-dev/wake/browser` entry runs the same compiler in a
Worker/WASM instance against complete virtual file snapshots. It returns
Federation assets and supports local preview updates through a host-controlled
Service Worker. Dependencies and shared AOT DOM provider identities are supplied by
the host; no Node binding or backend build request is used during compilation.
See the [browser preview guide](https://github.com/hotlif/wake/blob/canary/docs/integration/browser-preview.mdx)
for deployment, lifecycle callbacks and current limits.

The stable API also includes in-memory `bundle()`, incremental
`createBuildContext()`, documentation builds and development servers. Build
and server operations accept `AbortSignal`; long-lived contexts and servers
support explicit close methods and JavaScript disposal protocols.

Node-hosted tools can request an exact CommonJS artifact without Web output:

```js
await bundle({
  entry: 'src/extension.ts',
  outfile: 'dist/extension.js',
  platform: 'node',
  format: 'cjs',
  target: 'node20',
  external: ['vscode'],
  minify: true,
  sourceMap: true,
})
```

`platform: 'node'` defaults to CommonJS and `node20`, so `format` and `target`
can be omitted. `minify: true` and `sourceMap: true` can be combined; a source
map is emitted for optimized output without switching to an unminified pipeline.
Minification uses Wake's centralized Closure-style ordered-pass/fixed-point
pipeline; this does not expose Closure `ADVANCED`, externs, or whole-world
configuration.
`bundle()` returns a dedicated result whose `code` is always a string. With
`sourceMap: true`, `sourceMap` is returned in memory; when
`outfile` is present Wake also writes `<outfile>.map`, exposes
`sourceMapFile`, and appends the matching `sourceMappingURL`. JavaScript and
its emitted map commit as one rollback-capable set. Wake rejects an outfile
or map that aliases any file read by the build. Disabling source maps does not
delete an adjacent map whose Wake ownership cannot be proven.

Component packages can generate design-token TypeScript without a Node-based
generator by running `wake library token` or calling `generateCssToken()`. The
generator supports recursive package imports in Yarn PnP and `node_modules`,
rejects missing references and cycles, and atomically writes only the output
declared by `build.output`. It also rejects outputs that alias the root token
configuration, a recursive import, or resolver/PnP input.

`wake library build` and `buildLibrary()` emit `esm/index.mjs`,
`cjs/index.cjs`, `declarations/index.d.ts`, and optional `css/index.css` from
the native library graph. Outputs are staged and committed together; unsafe
public type inference or static-style failures preserve the previous build.

Component API metadata can be generated by running
`wake library docgen` or calling `generateDocgen()`. Entry resolution follows
the CLI override, package configuration, then the default export from
`src/index.ts`; failures leave the previous `public/docgen.json` untouched.

## URL components for Realm (experimental)

Use this opt-in path for trusted components running in the same document. It leaves
`loadRemote` and v1 manifests unchanged. An open ShadowRoot isolates selectors,
while module factories give each mount its own business state. Scripts still have page privileges.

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
import type { ComponentLifecycle } from '@crab-dev/wake/federation/components'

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
defaults to `dist-federation`. Publish immutable `releases/<buildId>/` files first
and retain older releases for existing pages. Serve the descriptor at the configured
origin-root path with `application/json`. Serve JS and CSS with accurate MIME types,
HEAD lengths, CORS and SRI support. The descriptor, manifest and assets must share
an origin. Use `--sourcemap` to publish maps.

### Approve and install in the host

Generate the local provider table from the host's application entry. Use an
entry that can be scanned before the bootstrap imports the generated file.
For example, put the following in `host.json` and keep the bootstrap in `main.ts`.

```json
{ "host": { "entry": "src/App.tsx", "scope": "cards" } }
```

```sh
wake federation build --components host.json --outdir dist-providers
wake build main.ts --outdir dist-app
```

The first step also works with `buildFederation({ components: 'host.json', outdir: 'dist-providers' })`.
Compile the generated module with the host, using the same dependency installation,
aliases and production options. Regenerate it whenever the graph changes. The
host entry does not require a remote container or a list of shared packages.

Review the publisher's `wake-components.lock.json` through your trusted deployment
process. Copy approved records into host-controlled data, binding each path to its
absolute HTTPS URL. A remote cannot approve its own lock. The descriptor SHA-384
pins the manifest digest and the complete graph, including optional dependencies.

```ts
import { installFederationComponents } from '@crab-dev/wake/federation/components'
import { providers } from './dist-providers/providers.mjs'
import approved from './approved-components.json' with { type: 'json' }

const src = 'https://ui.example.com/orders/v1/Card'
const locks = { [src]: approved['orders/v1/Card'] }
const runtime = installFederationComponents({ locks, providers })
await runtime.preload(src) // optional, no business module evaluation
```

Install once before Realm mounts. Realm reads
`globalThis[Symbol.for('wake.federation.components.v2')]` and calls
`createBridge(src, { signal, emit, onRemount })` for every attempt. The controller
accepts `mount(host, props, { slots, config })`, `update(props, { config })` and
`unmount()`. Use a fresh empty host. The remote receives separate `props` and
`config`, `host`, `shadowRoot`, `mountRoot`, `portalRoot`, `slots`, `emit`, `signal`
and `onDispose`. Private modules can import `signal` and `onDispose` from
`wake:federation/instance`. The components type entry includes the virtual module
declaration. Register external cleanup explicitly. Only an authorized
`crab-realm` lifecycle receives a non-null configuration nonce when the host sets
`allowNonce: true`. The loader's CSP `nonce` is independent.

For dynamic URLs, a host can additionally provide `dynamic` with a canonical URL
`prefix` ending in `/`, `publisher`, `apiMajor` and trusted `authorize(url, signal)`.
The callback returns an approval bound to that URL and an `expiresAt` timestamp in
milliseconds. The host service owns signing, revocation and release sequencing.
One container stays pinned to one build per page. Reload to adopt a different build.
`development: true` permits loopback HTTP and forwards matching development events
to Realm once per generation. It does not start a v2 development server.

Generate host types by calling `await generateRealmRegistry(locks)` from the same
ESM entry in a host build step. Write its result to a `.d.ts` included by the host's
TypeScript project. It augments `@crab-dev/rc-realm` with a URL-keyed `RealmRegistry`
from approved data contracts, without executing remote code.

### Automatic sharing and current limits

Both builds scan resolved import, re-export, require, JSX and lazy edges. The
default preset covers AOT DOM, Crab `@crab-dev/rc-*` libraries except Realm and
`rc-token-*` compile-time inputs, dayjs, date-fns, lodash and lodash-es.
Token expressions stay with their consumers for static CSS evaluation.
Other packages stay inside their importing graphs by default.

Use the optional top-level `sharing` object in either JSON input to change discovery.

```json
{ "sharing": { "automatic": true, "include": ["pure-utils"], "private": ["session-store"] } }
```

A dependency may declare `"wakeFederation": { "share": true, "group": "renderer" }`
in its package.json. The group is optional. Use `"share": false` for stateful
packages. Automatic consumers of a marked private store stay private too.
An explicit request to share such a consumer fails the build. Review stateful
libraries before enabling sharing. The scanner cannot infer every global effect.

AOT DOM and its JSX runtime form one group even when only one entry was imported.
The generated host supplies both from the same module graph. On a complete miss,
one fallback graph provides both namespaces. A partial, unrelated or incompatible
group fails before business evaluation with `FED_COHERENCE_CONFLICT`. A local
source object binds the group and its consumers. Never build host providers by
copying package identities or source claims from remote metadata.

Provider CSS is extracted during the host build, carried by the generated table
and adopted into each consuming ShadowRoot. A host hit makes no requests for
that remote provider's JS or CSS. Literal dynamic imports remain on demand.
The generated loader declares its import namespace explicitly so optimized
default imports and live bindings survive host bundling.

### Explicit providers

Each explicitly shared package in `[federation.shared.<key>]` needs the matching
scope. Supply trusted host `providers` with `key`, `scope`, the actual package
identity (`name`, `version`, `packageContext`, `buildVariant`), `load()` returning
the complete namespace, and optional constructed `CSSStyleSheet` objects in
`styles`. For native ESM, use `import * as token from 'your-package'` and
`load: () => token` directly. Wake preserves the default export object and
live named bindings. For unmarked CommonJS, the default is the entire
`module.exports` value, even if it has a property named `default`.
Incompatible providers and failed host loads are errors. Missing keys
use separate fallback graphs unless `fallback = false`. Fallback graphs may
depend on other shares and must fit one synchronous JS chunk per package or group.
Use one compatible installation and scope per shared key in a publication.
Fixed v1 owners are unsupported. To opt out of automatic selection set
`sharing.automatic` to false and use the explicit sharing policy.

This path requires literal dynamic imports and a lifecycle export. It does not
infer contracts from TSX, synthesize an AOT DOM adapter, or convert a v1 namespace.
To roll back, restore the prior host approvals and corresponding descriptors together.

Full documentation:

- [Node.js API](https://github.com/hotlif/wake/blob/canary/docs/reference/node-api.mdx)
- [Experimental API](https://github.com/hotlif/wake/blob/canary/docs/reference/experimental-api.mdx)
- [CLI reference](https://github.com/hotlif/wake/blob/canary/docs/reference/cli.mdx)

Wake supports Node.js 22.14 through 26 on Windows x64, Linux glibc x64/arm64,
and macOS x64/arm64. Installing the package never compiles Rust code and does
not run a postinstall script.
