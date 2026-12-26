# Crab CSS for VS Code

Crab CSS adds CSS highlighting, completion, hover, diagnostics, colors, symbols, folding, selection
ranges and explicit formatting to `css`, `keyframes` and `globalStyle` templates imported from
`@crab-dev/css`.

The extension uses a native Rust language server. Highlighting is driven exclusively by AST and
semantic binding analysis, so import aliases work while shadowed bindings and same-named tags from
other packages are ignored. The client does not inspect source text or dependency manifests to
guess whether a document contains Crab CSS. Discovered templates are parsed once into the CSS
concrete syntax tree owned by `wake_css`, shared with compiler and bundler syntax consumers and
reused by highlighting, diagnostics, hover, colors, folding and formatting.

## Compatibility

- VS Code 1.96 or newer
- `@crab-dev/css 0.1.x or 0.4.x`
- JavaScript, JSX, TypeScript and TSX language modes

The extension never executes project JavaScript. TypeScript definition, reference and rename
features remain owned by VS Code's built-in TypeScript service.

Property suggestions open automatically from the first typed property letter inside a recognized
Crab CSS template. `:`, `@`, `-`, `(` and `,` also trigger suggestions. Try `bgc` for
`background-color`, `width: 10p` for `10px` or `&:ho` for `:hover`. Supported functions
such as `clamp()` include parameter hints. Property ranking uses open documents.
Browser versions in property documentation are MDN reference data and do not use project targets.

Inside values, completion can insert interpolations for statically resolved `createVar` bindings,
theme members, keyframes and helper functions from local imports. CSS custom properties are
suggested inside `var()`. Manual completion (`Ctrl+Space` / `Cmd+Space`) remains available. The extension does
not enable string suggestions globally, so ordinary JavaScript and TypeScript strings are
unaffected.

## Theming

Crab CSS follows the active theme's CSS scopes. Selectors, pseudo-classes, properties,
values, variables, functions, numbers, strings, at-rules and hex colors can be styled
independently. Comments use the standard comment token. JavaScript expressions inside
`${…}`, including `cx` and imported helpers, keep their host language highlighting.

The color picker covers literal hex, RGB and HSL values in declarations and in
`createVar('#1677ff')` defaults. Editing a default preserves the surrounding quotes.
An ID selector such as `#abc` does not produce a color swatch.

To override selected colors, use VS Code settings.

```json
{
  "editor.semanticTokenColorCustomizations": {
    "rules": {
      "crabCssProperty": "#9CDCFE",
      "crabCssValue": "#CE9178",
      "crabCssVariable": "#C586C0"
    }
  }
}
```
