---
"@crab-dev/wake": patch
---

Production builds now automatically group small shared stylesheets within a per-route download budget. The bundler also reuses identical stylesheets when cascade order permits, and the browser reuses compatible links. No configuration is needed.

Wake now removes duplicate flat rules at their earlier positions, prunes unused local CSS templates and animations, and keeps shared CSS URLs stable across JS chunk renumbering. Library metadata preserves CSS variable fallbacks through ESM subpath exports.
