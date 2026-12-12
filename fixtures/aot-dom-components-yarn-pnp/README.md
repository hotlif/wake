# Components PnP smoke contract

The fixture installs Wake and `@crab-dev/aot-dom` from this build in a fresh Yarn PnP project.
The app and each isolated workspace declare both packages. The gate resolves the CSS package and
the five native packages from matching archives. It must not rely on the repository PnP graph or
any global UI library.

The browser entry must export the AOT DOM controls used by the workbench and preserve both the
workbench and embedded presentation styles. Both the single workbench and the aggregate workspace
must load their own generated entry. Broken controls, missing assets and undeclared dependencies fail
the gate.

Run `wake test --root scripts/conformance components-runtime-smoke.test.mjs --serial` before running
`corepack yarn pnp:components:check` with a matching native build.
