declare const brand: unique symbol
interface StaticElement { readonly [brand]: true }
type StaticChild = StaticElement | string | number | readonly StaticChild[]
type StaticTag = keyof HTMLElementTagNameMap | keyof SVGElementTagNameMap
/** @internal Compiler-only ABI for closed static trees. */
export function jsxStatic(tag: StaticTag, props: { children?: StaticChild } | null): StaticElement
/** @internal Compiler-only attribute names with literal string values. */
export type FixedAttributes = Partial<Record<
  'id' | 'title' | 'className' | 'htmlFor' | 'role' | `aria-${string}` | `data-${string}`, string
>>
/** @internal */
export function jsxStaticAttrs(tag: StaticTag, props: FixedAttributes & { children?: StaticChild }): StaticElement
/** @internal */
export function mountStatic(container: Element | DocumentFragment, child: StaticElement): () => void

type Scalar = string | number | boolean | null
type TextChild = TextElement | string | number | (() => Scalar) | readonly TextChild[]
declare const textBrand: unique symbol
interface TextElement { readonly [textBrand]: true }
type TextState<T> = readonly [() => T, (next: T | ((value: T) => T)) => void]
type Widen<T> = T extends number ? number : T extends string ? string : T extends boolean ? boolean : T
/** @internal Closed local state with directly bound text nodes. */
export function textState<T extends Scalar>(value: T): TextState<Widen<T>>
/** @internal Closed scalar expressions with read tracking. */
export function scalarState<T extends Scalar>(value: T): TextState<Widen<T>>
/** @internal */
export function jsxText(type: string | (() => TextElement), props: Partial<Record<keyof FixedAttributes, Scalar>> & {
  disabled?: Scalar
  children?: TextChild
  [event: `on${string}`]: () => void
}): TextElement
/** @internal */
export function mountText(container: Element | DocumentFragment, child: TextElement): () => void
/** @internal */
export function mountScalar(container: Element | DocumentFragment, child: TextElement): () => void

// Keep the element brands local to this declaration file.
export {}
