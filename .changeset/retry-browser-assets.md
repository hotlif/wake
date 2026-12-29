---
"@crab-dev/wake": patch
---

Retry transient failures of generated entry scripts, stylesheets and lazy chunks up to twice. Concurrent imports share attempts and stylesheet retries preserve cascade order. Sites with a strict CSP should authorize the generated inline startup guard with a nonce or script hash.
