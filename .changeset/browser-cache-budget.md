---
"@crab-dev/wake": minor
---

Set the per-scope browser cache budget with `browserCache.maxSize` in wake.config.toml. The default is 300 MiB. Wake restores recent access order after worker restarts, evicts cold assets first and keeps integrity checks enabled when the budget is zero.

Wake also groups long-tail metadata versions, preloads direct route assets within the entry budget, and reads recent shard tables from local storage during idle time.
