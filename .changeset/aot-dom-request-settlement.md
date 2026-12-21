---
"@crab-dev/aot-dom": patch
---

Settle progressive list requests after the outermost commit. Nested finishes now report unhandled failures from the list's mount root, preserve cancellation during commit, and keep unrelated root failures from rejecting successful updates.
