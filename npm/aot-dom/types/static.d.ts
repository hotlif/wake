declare const brand: unique symbol
interface StaticElement { readonly [brand]: true }
type StaticChild = StaticElement | string | number | readonly StaticChild[]
/** @internal Compiler-only ABI for closed static trees. */
export function jsxStatic(tag: keyof HTMLElementTagNameMap, props: { children?: StaticChild } | null): StaticElement
/** @internal Compiler-only attribute names with literal string values. */
export type FixedAttributes = Partial<Record<
  'id' | 'title' | 'className' | 'htmlFor' | 'role' | `aria-${string}` | `data-${string}`, string
>>
/** @internal */
export function jsxStaticAttrs(tag: keyof HTMLElementTagNameMap, props: FixedAttributes & { children?: StaticChild }): StaticElement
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
/** @internal */
export function jsxText(type: string | (() => TextElement), props: FixedAttributes & {
  children?: TextChild
  [event: `on${string}`]: () => void
}): TextElement
/** @internal */
export function mountText(container: Element | DocumentFragment, child: TextElement): () => void
