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
`cjs/index.cjs`, `declarations/index.d.ts`, and one CSS file per styled module.
Wake browser builds automatically associate `esm/{path}.mjs` and `cjs/{path}.cjs`
in `@crab-dev/rc-*` packages with `css/{path}.css`. Publish the full CSS directory.
The optional `cssEntry` identifies only the entry module's own styles.
Outputs are staged and committed together. Unsafe
public type inference or static-style failures preserve the previous build.

Component API metadata can be generated by running
`wake library docgen` or calling `generateDocgen()`. Entry resolution follows
the CLI override, package configuration, then the default export from
`src/index.ts`; failures leave the previous `public/docgen.json` untouched.

## Lazy dependencies

```ts
import { get } from '@crab-dev/dependencies'

export function loadButton() {
  return get('@crab-dev/rc-button@1.0.0')
}
```

Wake application builds resolve the literal against the calling file's installed
packages and check any explicit version at build time. Install `@crab-dev/dependencies` for editor support. A standalone build uses
a local dynamic import. Sandboxed federation components use their host for
approved asset transfers and evaluate modules inside their own frames.
