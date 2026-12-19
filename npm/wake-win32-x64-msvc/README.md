# @crab-dev/wake-win32-x64-msvc

Install [@crab-dev/wake](https://www.npmjs.com/package/@crab-dev/wake) to
select this build on win32 x64. The native CLI launcher and the Node API
share `wake.win32-x64-msvc.node`. Keep the engine in the package root and the launcher in `bin/`.

It also contains Wake's internal `wake-test-host`. Browser-mode tests use an
explicitly selected or system-discovered Chromium-family browser; this package
does not install or download a browser at runtime.
