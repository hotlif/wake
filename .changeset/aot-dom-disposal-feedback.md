---
"@crab-dev/aot-dom": patch
---

Reduce the number of nodes indexed when disposing multiple DOM subtrees. Start large, frame-budgeted in-place refreshes with a smaller batch and allow a rendering turn without depending on page-wide input counters. Overlap timer latency with frame-budgeted permutations from the first exchange. Fixed-size transitions keep their existing scheduling thresholds.
