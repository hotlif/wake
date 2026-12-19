# @crab-dev/wake-core

Install with `npm install -D @crab-dev/wake-core` for the Wake build CLI and Node API.
Use `npx wake bundle src/main.ts --outfile dist/main.js --minify` or import
`bundle` from `@crab-dev/wake-core`. Install one Wake distribution per project to avoid competing CLI shims.

This distribution includes a Rust launcher and one native library shared by the CLI
and Node API. Keep optional dependencies enabled and both files together.
For tests, browser compilation,
Federation runtime subpaths or the full documentation toolchain, install `@crab-dev/wake` instead.
It never downloads a host at runtime. An explicitly provisioned matching test host can be selected
with `WAKE_TEST_HOST_PATH`.
