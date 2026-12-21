---
"@crab-dev/aot-dom": patch
---

Account for all progressive batches that share a render interval. Yield an extra timer turn when the previous interval used most of the frame budget. Overlap timer waits for fast same-length updates within a request and expire that optimization after a rendering delay.
