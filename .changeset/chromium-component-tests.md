---
"@crab-dev/wake": minor
---

**Breaking change for component tests.** Wake replaces Happy DOM with Chrome for Testing. Move imports from `@crab-dev/wake/test/dom` to `@crab-dev/wake/test/browser`. Rename component test files to `*.browser.test.tsx` or pass `--environment browser`. The old `dom` environment has been removed.

Use `const { document, window, keyboard, mouse } = await render(<Login />)` and native DOM selectors. Wake downloads and caches the pinned browser on first use. To run one or more exact versions, set `browser` under `[test]` in `wake.config.toml`. Logic tests continue to run once in V8 without starting a browser.

This release also includes eligible files from the project's `public/` directory in the browser cache and tracks component styles per module for ESM and CommonJS builds.
