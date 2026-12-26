# @crab-dev/css

`@crab-dev/css` is Wake's type-safe, zero-runtime CSS authoring API. Wake
extracts `css`, `keyframes`, and `globalStyle` templates at build time; the
browser receives static CSS plus only the small runtime helpers you actually
use.

```sh
npm install @crab-dev/css
```

## Scoped styles and keyframes

```ts
import { css, cx, keyframes } from '@crab-dev/css'

const enter = keyframes`
  from { opacity: 0; transform: translateY(4px); }
  to { opacity: 1; transform: translateY(0); }
`

const card = css`
  display: grid;
  gap: 1rem;
  animation: ${enter} 160ms ease-out;

  &:hover {
    translate: 0 -2px;
  }
`

const className = cx(card, ['surface', { interactive: true, disabled: false }])
```

`cx` has no dependencies. It accepts strings, falsy values, conditional
objects, and arrays nested to any depth while preserving source order.

## Global rules

`globalStyle` is a template tag whose template contains complete CSS rules:

```ts
import { globalStyle } from '@crab-dev/css'

globalStyle`
  :root {
    color-scheme: light dark;
  }

  *, *::before, *::after {
    box-sizing: border-box;
  }
`
```

## Variables and plain ESM helpers

`createVar(fallback?)` returns a branded custom-property key. Use it as a
computed style key. Wake turns direct CSS interpolations into `var(--…, fallback)`
without adding global declarations. The fallback can be a static string, a
finite number or another variable. A string argument used to be a debug
label. Replace old labels with CSS values or omit them.

```ts
// theme.ts
import { createVar } from '@crab-dev/css'

const unit = 4
export const space = (n = 2) => `${unit * n}px`
export const theme = { accent: createVar('tomato') } as const
```

```ts
// button.ts
import { css } from '@crab-dev/css'
import { space, theme } from './theme.js'

export const button = css`
  color: ${theme.accent};
  padding: ${space(3)};
`
export const style = { [theme.accent]: 'purple' }
```

Keep variables in top-level constants. Outside Wake, `createVar` allocates
a realm-local key only. Replace `assignVars(map)` with the map itself and
`defineTokens(data)` with plain immutable data. `as const` provides TypeScript
readonly types without freezing JavaScript objects at runtime. Wake rejects
unproven shared reads and interprets only single-expression helpers. It never
executes imported modules to compute styles.

## Compile-time contract

`css`, `keyframes`, and `globalStyle` must be used as direct tagged templates
in code compiled by Wake. If an untransformed call reaches runtime, it throws
an `ERR_WAKE_CSS_NOT_COMPILED` error explaining how to fix the build. This is
intentional: silently generating placeholder class names would ship missing
styles.

The package provides native ESM and CommonJS entry points, bundled TypeScript
declarations, no runtime dependencies, and is marked side-effect free.

## License

Licensed under the [MIT License](LICENSE).
