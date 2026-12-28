# Independent Yarn PnP type consumer

`scripts/conformance/check-pnp-conformance.mjs` copies this fixture to a temporary project,
packs the current CSS and AOT DOM npm sources and `shared-config`, and installs them under
Yarn 4 strict PnP. It also packs a Wake type projection: the current package's
exact export map is retained, and each exported declaration is copied and
checked byte for byte. The projection retains the AOT DOM dependency for the DOM test and Federation
declarations. Platform binaries and runtime-only dependencies are omitted. The consumer checks that TypeScript reads the shared
tsconfig from a zip archive and resolves Wake, CSS and AOT DOM declarations
from the packed ZIP files.

The temporary project is separate from the source workspace so workspace
links and its root type declarations cannot satisfy these imports. Runtime
dependency installation is covered by the Components PnP gate.

The full type consumer starts with the repository Yarn lockfile to pin the
TypeScript 6 and pnpify dependency graph. This fixture exercises pnpify's
Node filesystem hooks, which the native TypeScript 7 compiler bypasses.
The separate TypeScript 7 check uses explicit declaration paths.
Yarn replaces its workspace entry with
this independent project's four packed local dependencies during install.

For offline diagnosis, `node scripts/conformance/check-pnp-conformance.mjs --local-entries-only`
installs just the four local tarballs and checks their ZIP paths and declaration
entries. The default gate also installs TypeScript and typechecks `consumer.ts`.
