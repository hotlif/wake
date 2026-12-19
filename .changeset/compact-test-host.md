---
"@crab-dev/wake": patch
---

Reduce the installed size of the test host by compressing the embedded DOM sources. Reuse their compiled code and source maps across test runs while keeping each suite's JavaScript environment isolated. The Windows x64 host now uses the same static C runtime as its bundled V8 library.
