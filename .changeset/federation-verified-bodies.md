---
"@crab-dev/wake": patch
---

Reuse verified same-origin Federation scripts and styles across native loads when HTTP caching is disabled. Rebuild the remote and update the host to enable parallel downloads with ordered execution and native integrity checks.

Allow up to twelve concurrent small verified downloads on unconstrained connections. Use the new Node.js entry point `@crab-dev/wake/federation/delivery` to serve a trusted lock with the manifest embedded and negotiate precompressed Brotli or Gzip representations. Existing separate manifests remain supported.
