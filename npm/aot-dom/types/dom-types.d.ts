import type { Child, Component, CSSProperties, Key, RefTarget } from './index.js'

/** The browser event during dispatch, with the specific listener target. */
export type DOMEvent<T extends EventTarget, E extends Event = Event> = E & { readonly currentTarget: T }
export type DOMEventHandler<T extends EventTarget, E extends Event = Event> = (event: DOMEvent<T, E>) => void

// The native lower-case spelling is always supported. Keep compound JSX names explicit.
type EventAliases = {
  DoubleClick: 'dblclick'; AuxClick: 'auxclick'; ContextMenu: 'contextmenu'
  KeyDown: 'keydown'; KeyUp: 'keyup'; KeyPress: 'keypress'
  MouseDown: 'mousedown'; MouseUp: 'mouseup'; MouseMove: 'mousemove'; MouseOver: 'mouseover'
  MouseOut: 'mouseout'; MouseEnter: 'mouseenter'; MouseLeave: 'mouseleave'
  PointerDown: 'pointerdown'; PointerUp: 'pointerup'; PointerMove: 'pointermove'
  PointerOver: 'pointerover'; PointerOut: 'pointerout'; PointerCancel: 'pointercancel'
  PointerEnter: 'pointerenter'; PointerLeave: 'pointerleave'
  GotPointerCapture: 'gotpointercapture'; LostPointerCapture: 'lostpointercapture'
  TouchStart: 'touchstart'; TouchEnd: 'touchend'; TouchMove: 'touchmove'; TouchCancel: 'touchcancel'
  DragStart: 'dragstart'; DragOver: 'dragover'; DragEnter: 'dragenter'; DragLeave: 'dragleave'
  DragEnd: 'dragend'; FocusIn: 'focusin'; FocusOut: 'focusout'
  CompositionStart: 'compositionstart'; CompositionUpdate: 'compositionupdate'
  CompositionEnd: 'compositionend'; BeforeInput: 'beforeinput'; SelectionChange: 'selectionchange'
  SelectStart: 'selectstart'; ScrollEnd: 'scrollend'; BeforeToggle: 'beforetoggle'
  TransitionStart: 'transitionstart'; TransitionRun: 'transitionrun'; TransitionCancel: 'transitioncancel'
  TransitionEnd: 'transitionend'; AnimationStart: 'animationstart'; AnimationEnd: 'animationend'
  AnimationCancel: 'animationcancel'; AnimationIteration: 'animationiteration'
  CanPlay: 'canplay'; CanPlayThrough: 'canplaythrough'; DurationChange: 'durationchange'
  LoadedData: 'loadeddata'; LoadedMetadata: 'loadedmetadata'; LoadStart: 'loadstart'
  RateChange: 'ratechange'; TimeUpdate: 'timeupdate'; VolumeChange: 'volumechange'
}
type NativeEvents = GlobalEventHandlersEventMap
type Listeners<T extends EventTarget> = {
  [K in keyof NativeEvents as `on${Capitalize<K>}${'' | 'Capture'}`]?: DOMEventHandler<T, NativeEvents[K]>
} & {
  [K in keyof EventAliases as `on${K}${'' | 'Capture'}`]?: DOMEventHandler<T, NativeEvents[EventAliases[K]]>
}
export type DOMAttributes<T extends Element = Element> = Listeners<T> & { children?: Child }

type BooleanString = boolean | 'true' | 'false'
type Length = number | string
type Value = string | number | readonly string[]
type DataValue = string | number | boolean | null | undefined
interface SharedAttributes {
  class?: string
  className?: string
  id?: string
  lang?: string
  role?: string
  style?: string | CSSProperties
  tabIndex?: number
  title?: string
  'aria-label'?: DataValue
  'aria-labelledby'?: DataValue
  'aria-describedby'?: DataValue
  'aria-invalid'?: DataValue
  [attribute: `data-${string}`]: DataValue
  [attribute: `aria-${string}`]: DataValue
}
interface ElementReference<T extends Element> { key?: Key; ref?: RefTarget<T> | null }

/** Values consumed by an HTML wrapper. A wrapper opts into accepting a ref explicitly. */
export type HTMLAttributes<T extends Element = HTMLElement> = DOMAttributes<T> & SharedAttributes & {
  accessKey?: string
  autoCapitalize?: string
  autoFocus?: boolean
  color?: string
  contentEditable?: BooleanString | 'inherit' | 'plaintext-only'
  dir?: 'ltr' | 'rtl' | 'auto'
  draggable?: BooleanString
  enterKeyHint?: string
  hidden?: boolean
  inert?: boolean
  inputMode?: 'none' | 'text' | 'tel' | 'url' | 'email' | 'numeric' | 'decimal' | 'search'
  is?: string
  itemProp?: string
  itemScope?: boolean
  itemType?: string
  nonce?: string
  part?: string
  popover?: 'auto' | 'manual' | 'hint' | ''
  slot?: string
  spellCheck?: BooleanString
  translate?: 'yes' | 'no'
}

interface FormControl {
  disabled?: boolean
  form?: string
  name?: string
}
interface SubmitAttributes {
  formAction?: string
  formEncType?: string
  formMethod?: string
  formNoValidate?: boolean
  formTarget?: string
}
interface TextControl extends FormControl {
  autoComplete?: string
  defaultValue?: Value
  maxLength?: number
  minLength?: number
  placeholder?: string
  readOnly?: boolean
  required?: boolean
  value?: Value
}
interface Dimensions { width?: Length; height?: Length }
interface LinkTarget {
  download?: boolean | string
  href?: string
  hrefLang?: string
  ping?: string
  referrerPolicy?: ReferrerPolicy
  rel?: string
  target?: string
  type?: string
}
interface ImageAttributes extends Dimensions {
  alt?: string
  crossOrigin?: 'anonymous' | 'use-credentials' | ''
  decoding?: 'async' | 'auto' | 'sync'
  fetchPriority?: 'high' | 'low' | 'auto'
  loading?: 'eager' | 'lazy'
  referrerPolicy?: ReferrerPolicy
  sizes?: string
  src?: string
  srcSet?: string
  useMap?: string
}
export type AnchorHTMLAttributes<T extends Element = HTMLAnchorElement> = HTMLAttributes<T> & LinkTarget
export type ButtonHTMLAttributes<T extends Element = HTMLButtonElement> =
  HTMLAttributes<T> & FormControl & SubmitAttributes & {
    type?: 'button' | 'submit' | 'reset'
    value?: string | number
    popoverTarget?: string
    popoverTargetAction?: 'hide' | 'show' | 'toggle'
  }
export type InputHTMLAttributes<T extends Element = HTMLInputElement> =
  HTMLAttributes<T> & TextControl & SubmitAttributes & Dimensions & {
    accept?: string
    alt?: string
    capture?: boolean | 'user' | 'environment'
    checked?: boolean
    defaultChecked?: boolean
    indeterminate?: boolean
    list?: string
    max?: Length
    min?: Length
    multiple?: boolean
    pattern?: string
    size?: number
    src?: string
    step?: Length
    type?: string
  }
export type TextareaHTMLAttributes<T extends Element = HTMLTextAreaElement> =
  HTMLAttributes<T> & TextControl & { cols?: number; rows?: number; wrap?: 'hard' | 'soft' | 'off' }
export type SelectHTMLAttributes<T extends Element = HTMLSelectElement> =
  HTMLAttributes<T> & FormControl & {
    autoComplete?: string; defaultValue?: Value; multiple?: boolean; required?: boolean; size?: number; value?: Value
  }
export type ImgHTMLAttributes<T extends Element = HTMLImageElement> = HTMLAttributes<T> & ImageAttributes
export type FormHTMLAttributes<T extends Element = HTMLFormElement> = HTMLAttributes<T> & {
  acceptCharset?: string; action?: string; autoComplete?: string; encType?: string; method?: string
  name?: string; noValidate?: boolean; rel?: string; target?: string
}
export type DialogHTMLAttributes<T extends Element = HTMLDialogElement> =
  HTMLAttributes<T> & { open?: boolean; closedby?: 'any' | 'closerequest' | 'none' }

// SVG attribute names remain case sensitive. Both the native kebab spelling and the
// renderer’s presentation-attribute aliases are accepted.
type FontMetrics = 'accentHeight' | 'capHeight' | 'horizAdvX' | 'horizOriginX' | 'overlinePosition'
  | 'overlineThickness' | 'strikethroughPosition' | 'strikethroughThickness' | 'underlinePosition'
  | 'underlineThickness' | 'unitsPerEm' | 'vAlphabetic' | 'vHanging' | 'vIdeographic' | 'vMathematical'
  | 'vertAdvY' | 'vertOriginX' | 'vertOriginY' | 'xHeight'
type SVGPresentation = Partial<Record<FontMetrics, Length>> & {
  arabicForm?: string; colorProfile?: string; colorRendering?: string; enableBackground?: string
  fontSizeAdjust?: Length; fontStretch?: string; fontVariant?: string; glyphName?: string
  glyphOrientationHorizontal?: Length; glyphOrientationVertical?: Length; lightingColor?: string
  panose1?: string; renderingIntent?: string; unicodeBidi?: string; unicodeRange?: string
  alignmentBaseline?: string; baselineShift?: Length; clipPath?: string; clipRule?: string
  colorInterpolation?: string; colorInterpolationFilters?: string; dominantBaseline?: string
  fillOpacity?: Length; fillRule?: 'nonzero' | 'evenodd' | 'inherit'
  floodColor?: string; floodOpacity?: Length; fontFamily?: string; fontSize?: Length
  fontStyle?: string; fontWeight?: Length; imageRendering?: string; letterSpacing?: Length
  markerEnd?: string; markerMid?: string; markerStart?: string; paintOrder?: string
  pointerEvents?: string; shapeRendering?: string; stopColor?: string; stopOpacity?: Length
  strokeDasharray?: Length; strokeDashoffset?: Length
  strokeLinecap?: 'butt' | 'round' | 'square' | 'inherit'
  strokeLinejoin?: 'arcs' | 'bevel' | 'miter' | 'miter-clip' | 'round' | 'inherit'
  strokeMiterlimit?: Length; strokeOpacity?: Length; strokeWidth?: Length
  textAnchor?: 'start' | 'middle' | 'end' | 'inherit'; textDecoration?: string; textRendering?: string
  transformOrigin?: string; vectorEffect?: string; wordSpacing?: Length; writingMode?: string
}
type Kebab<S extends string> = S extends `${infer First}${infer Rest}`
  ? `${First extends Lowercase<First> ? First : `-${Lowercase<First>}`}${Kebab<Rest>}`
  : ''
type NativePresentation = { [K in keyof SVGPresentation as K extends 'panose1' ? 'panose-1' : Kebab<K>]: SVGPresentation[K] }
export type SVGAttributes<T extends SVGElement = SVGElement> =
  DOMAttributes<T> & SharedAttributes & Dimensions & SVGPresentation & NativePresentation & {
    xmlns?: string; viewBox?: string; preserveAspectRatio?: string; focusable?: BooleanString | 'auto'
    x?: Length; y?: Length; x1?: Length; y1?: Length; x2?: Length; y2?: Length
    cx?: Length; cy?: Length; fx?: Length; fy?: Length; r?: Length; rx?: Length; ry?: Length
    d?: string; points?: string; pathLength?: Length; fill?: string; stroke?: string; color?: string
    cursor?: string; opacity?: Length; display?: string; visibility?: string; overflow?: string
    dx?: Length; dy?: Length; rotate?: Length; transform?: string; href?: string
    gradientTransform?: string; gradientUnits?: string; offset?: Length; spreadMethod?: string
    clipPathUnits?: string; mask?: string; maskUnits?: string; filter?: string
    markerWidth?: Length; markerHeight?: Length; refX?: Length; refY?: Length; orient?: Length
    xlinkHref?: string; xlinkActuate?: string; xlinkArcrole?: string; xlinkRole?: string
    xlinkShow?: string; xlinkTitle?: string; xlinkType?: string
    xmlSpace?: string; xmlLang?: string; xmlBase?: string
  }
export type SVGProps<T extends SVGElement = SVGSVGElement> = SVGAttributes<T> & ElementReference<T>

type OtherHTMLAttributes<T extends Element> =
  T extends HTMLLabelElement ? { htmlFor?: string; for?: string; form?: string } :
  T extends HTMLOptionElement ? { disabled?: boolean; selected?: boolean; label?: string; value?: string | number } :
  T extends HTMLOptGroupElement ? { disabled?: boolean; label?: string } :
  T extends HTMLFieldSetElement ? FormControl :
  T extends HTMLIFrameElement ? Dimensions & {
    src?: string; srcDoc?: string; sandbox?: string; allow?: string; allowFullScreen?: boolean
    loading?: 'eager' | 'lazy'; name?: string; referrerPolicy?: ReferrerPolicy
  } :
  T extends HTMLCanvasElement ? Dimensions :
  T extends HTMLMediaElement ? Dimensions & {
    autoPlay?: boolean; controls?: boolean; loop?: boolean; muted?: boolean; playsInline?: boolean
    poster?: string; preload?: string; src?: string; crossOrigin?: string
  } :
  T extends HTMLSourceElement ? Dimensions & { src?: string; type?: string; srcSet?: string; sizes?: string; media?: string } :
  T extends HTMLTableCellElement ? { colSpan?: number; rowSpan?: number; scope?: string; headers?: string; abbr?: string } :
  T extends HTMLTableColElement ? { span?: number } :
  T extends HTMLDetailsElement ? { open?: boolean; name?: string } :
  T extends HTMLTimeElement ? { dateTime?: string } :
  T extends HTMLOListElement ? { start?: number; reversed?: boolean; type?: string } :
  T extends HTMLLIElement ? { value?: number } :
  T extends HTMLProgressElement ? { max?: Length; value?: Length } :
  T extends HTMLMeterElement ? { min?: Length; max?: Length; value?: Length; low?: Length; high?: Length; optimum?: Length } :
  T extends HTMLOutputElement ? { name?: string; htmlFor?: string; form?: string; value?: string } :
  T extends HTMLScriptElement ? { async?: boolean; defer?: boolean; src?: string; type?: string; integrity?: string; crossOrigin?: string } :
  T extends HTMLLinkElement ? { href?: string; rel?: string; media?: string; type?: string; as?: string; crossOrigin?: string } :
  T extends HTMLMetaElement ? { name?: string; content?: string; charSet?: string; httpEquiv?: string } :
  T extends HTMLStyleElement ? { media?: string; type?: string } :
  T extends HTMLQuoteElement ? { cite?: string } : {}

type AttributesFor<T extends Element> =
  T extends SVGElement ? SVGAttributes<T> :
  T extends HTMLButtonElement ? ButtonHTMLAttributes<T> :
  T extends HTMLAnchorElement ? AnchorHTMLAttributes<T> :
  T extends HTMLInputElement ? InputHTMLAttributes<T> :
  T extends HTMLTextAreaElement ? TextareaHTMLAttributes<T> :
  T extends HTMLSelectElement ? SelectHTMLAttributes<T> :
  T extends HTMLImageElement ? ImgHTMLAttributes<T> :
  T extends HTMLFormElement ? FormHTMLAttributes<T> :
  T extends HTMLDialogElement ? DialogHTMLAttributes<T> :
  HTMLAttributes<T> & OtherHTMLAttributes<T>

type NativeProps<T extends Element> = AttributesFor<T> & ElementReference<T>
type BoundAttributes<P> = {
  [K in keyof P]: K extends 'children' | 'key' | 'ref' | `on${string}`
    ? P[K] : P[K] | null | (() => P[K] | null | undefined)
}
/** Input accepted by native JSX nodes, including dynamic attribute readers. */
export type DOMProps<T extends Element = HTMLElement> = BoundAttributes<NativeProps<T>>

type ElementMap = HTMLElementTagNameMap & Omit<SVGElementTagNameMap, keyof HTMLElementTagNameMap>
type NativeTagProps = { [K in keyof ElementMap]: NativeProps<ElementMap[K]> }
type CustomTag = `${string}-${string}`
type CustomAttributes = { [name: string]: unknown }
export type IntrinsicElements = {
  [K in keyof ElementMap]: DOMProps<ElementMap[K]>
} & { [K in CustomTag]: DOMProps<HTMLElement> & CustomAttributes }

/** The values a wrapper reads, before JSX adds attribute bindings at its call site. */
export type ComponentProps<C extends keyof IntrinsicElements | Component<never>> =
  C extends keyof ElementMap ? NativeTagProps[C] :
  C extends CustomTag ? NativeProps<HTMLElement> & CustomAttributes :
  C extends (props: infer P) => Child ? P : never
