---
"@crab-dev/wake": patch
"@crab-dev/wake-core": patch
---

Reuse file validation workers across all four checks when writing bundle outputs. One-shot builds without source maps or a persistent cache also skip collecting unused mapping data.
