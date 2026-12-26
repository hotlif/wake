import {
  createVar,
  css,
  cx,
  globalStyle,
  keyframes,
  type CSSVar,
  type ClassName,
  type KeyframesName,
} from '@crab-dev/css'

const accent = createVar('red')
const spacing = createVar(0)
const defaultVariable = createVar()

const fadeIn: KeyframesName = keyframes`
  from { opacity: 0; }
  to { opacity: 1; }
`

const button: ClassName = css`
  color: ${accent};
  padding: ${spacing};
  animation: ${fadeIn} 150ms ease-out;
`

globalStyle`
  :root {
    color-scheme: light dark;
  }
`

const combined: ClassName = cx(
  button,
  false,
  ['local', [null, { active: true, disabled: false }]],
)

const styles: Record<string, string | number> = {
  [accent]: 'red',
  [spacing]: 8,
  [defaultVariable]: '1rem',
}

const variable: CSSVar = spacing

const tokens = {
  color: 'red',
  nested: { gap: 8 },
  steps: ['sm', 'lg'],
} as const
const tokenColor: 'red' = tokens.color
const tokenGap: 8 = tokens.nested.gap

const nested: CSSVar = createVar(accent)
void nested

// @ts-expect-error CSS variables are branded custom-property names.
const invalidVariable: CSSVar = 'var(--ordinary-variable)'

// @ts-expect-error A raw string is not a compiler-generated class name.
const invalidClassName: ClassName = 'button'

// @ts-expect-error A fallback must be a string or number.
createVar(true)

void combined
void styles
void variable
void tokenColor
void tokenGap
void invalidVariable
void invalidClassName
