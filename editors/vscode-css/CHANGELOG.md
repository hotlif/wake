# Changelog

## 0.1.7

- Suggest values, units, selectors and media features based on the cursor position.
- Preserve existing punctuation and offer CSS function snippets and parameter hints.
- Complete static CSS variables, keyframes, theme members and helpers across local imports.

## 0.1.6

- Follow CSS theme scopes for selectors, pseudo-classes, declarations, variables and literal colors.
- Preview literal createVar colors and skip ID selectors.
- Enable JSX and TSX documents and compiler diagnostics for @crab-dev/css 0.4.x.

## 0.1.5

Version 0.1.4 was stopped by release validation and was not published.

- Verify the manifest version against the current changelog instead of an obsolete release number.

- Accept `@starting-style` in local Crab CSS templates during compiler validation.
- Restore declaration highlighting, hover, value completion and unknown-property diagnostics in
  `@position-try` and page-margin rules.
- Recognize font feature-value declarations and treat their names as custom descriptors,
  including names that overlap ordinary CSS properties.

## 0.1.3

- Made Yarn PnP VSIX packaging expose VSCE's dynamic Secretlint rules to their actual resolver
  and exclude bundled runtime dependencies from dependency collection.
- Made automatic property-value suggestions reliable across VS Code hosts by synchronizing the
  completion edit's document update with its following cursor movement while rejecting stale or
  user-moved selections.
- Added phase-located Extension Host failures and wait for language-server readiness before the
  real typing and suggestion-acceptance release gate.

## 0.1.2

- Keep CSS identifier values visually independent from TypeScript keywords through the
  theme-aware `crabCssValue` semantic token.
- Automatically show property completions while typing inside recognized Crab CSS templates
  without enabling suggestions for ordinary TypeScript strings.
- Automatically open property-specific value suggestions after accepting a CSS property, filter
  them by the typed value prefix, and keep common standards ahead of legacy vendor values.

## 0.1.1

- Replaced regex/TextMate highlighting with AST and semantic-token-based CSS intelligence.
- Added compiler-accurate diagnostics and formatting backed by the shared CSS syntax tree.
- Added five-platform VSIX packaging and automatic GitHub Release publication without Marketplace publishing.

## 0.1.0

- Add AST, semantic-binding and CSS-syntax-tree-aware highlighting and native language intelligence.
- Add on-type and compiler-accurate on-save diagnostics.
- Add explicit document and range formatting with interpolation-safe edits.
