import {
  bind, useRef, type AnchorHTMLAttributes, type ButtonHTMLAttributes, type Child,
  type ComponentProps, type DialogHTMLAttributes, type DOMAttributes, type DOMEvent,
  type DOMEventHandler, type DOMProps, type FormHTMLAttributes, type HTMLAttributes,
  type ImgHTMLAttributes, type InputHTMLAttributes, type SelectHTMLAttributes,
  type SVGAttributes, type SVGProps, type TextareaHTMLAttributes,
} from '@crab-dev/aot-dom'

// Public component unions rely on precise attribute keys to keep button and link variants distinct.
type Button = ComponentProps<'button'>
// API extractors enumerate declared fields, not template-literal index signatures.
type DeclaredAria<T> = {
  [K in keyof T as K extends `aria-${infer Name}` ? string extends Name ? never : K : never]: T[K]
}
type PublicAria = Pick<DeclaredAria<Button>, 'aria-label' | 'aria-labelledby' | 'aria-describedby' | 'aria-invalid'>
const errorText: PublicAria = { 'aria-describedby': 'reason', 'aria-invalid': true }
type Link = ComponentProps<'a'>
type Only<Own, Other> = Own & { [K in Exclude<keyof Other, keyof Own>]?: never }
type ActionProps = Only<Button, Link> | (Only<Link, Button> & { href: string })
declare function Action(props: ActionProps): Child
const button = useRef<HTMLButtonElement>(null)
const anchor = useRef<HTMLAnchorElement>(null)
const link = <Action href="/manual" download ref={anchor} onClick={e => { e.currentTarget.href = '/' }} />
const save = <Action type="submit" form="editor" ref={button} onClickCapture={e => { e.currentTarget.disabled = true }} />
// @ts-expect-error a link ref cannot point to a button
const wrongRef = <Action href="/" ref={button} />
// @ts-expect-error the native button variant cannot take link-only attributes
const wrongDownload = <Action download />
// @ts-expect-error button types are constrained
const wrongButton: Button = { type: 'link' }
// @ts-expect-error unknown native props cannot silently evade Omit
const wrongLink: Omit<Link, 'href'> = { href: '/ignored' }

const Label = ({ label }: { label: string }) => <b>{label}</b>
const label: ComponentProps<typeof Label> = { label: 'Ready' }
// @ts-expect-error components only receive refs they declare
const extra: ComponentProps<typeof Label> = { ...label, ref: button }
// @ts-expect-error the component's required props remain required
const incomplete: ComponentProps<typeof Label> = {}

interface EditorProps extends Omit<InputHTMLAttributes<HTMLInputElement>, 'size' | 'value'> {
  size?: 'small' | 'large'
  value?: string
}
const editor: EditorProps = {
  size: 'small', required: true, readOnly: false, autoComplete: 'off', 'data-field': 'q',
  'aria-label': 'Search', onInput: e => e.currentTarget.select(),
}
const keys: DOMEventHandler<HTMLInputElement, KeyboardEvent> = e => {
  const input: HTMLInputElement = e.currentTarget
  if (e.key === 'Escape') input.blur()
  // @ts-expect-error native event targets are not necessarily the current element
  e.target.value
  // @ts-expect-error the callback receives a native event
  e.nativeEvent
}
const pointer: DOMAttributes<HTMLDivElement> = {
  onGotPointerCapture: e => e.currentTarget.releasePointerCapture(e.pointerId),
  onPointerDownCapture: e => e.currentTarget.setPointerCapture(e.pointerId),
  onDragEnter: e => { e.dataTransfer?.getData('text/plain') },
  onCompositionUpdate: e => e.data,
  onTransitionStart: e => e.propertyName,
}
const wrapped: HTMLAttributes<HTMLDivElement> = { ...pointer, tabIndex: 0, inert: false }
const box = <div {...wrapped} onDoubleClick={e => e.currentTarget.focus()} />
const field = <input onKeyDown={keys} value={bind(() => 'query')} checked={() => false} />
const toggle: DOMProps<HTMLButtonElement> = { disabled: () => false, onClick: e => e.currentTarget.focus() }
// @ts-expect-error input handlers cannot be assigned to unrelated DOM nodes
const wrongHandler = <div onKeyDown={keys} />
// @ts-expect-error a string is not a boolean property
const wrongChecked = <input checked="false" />
// @ts-expect-error a download belongs to a link
const badNativeTag = <button download />

const submit = (e: DOMEvent<HTMLFormElement, SubmitEvent>) => e.submitter
const form: FormHTMLAttributes = { method: 'post', onSubmit: submit, noValidate: true }
const dialog: DialogHTMLAttributes = { open: true, onCancel: e => e.currentTarget.close() }
const image: ImgHTMLAttributes = { src: '/avatar.png', alt: 'Ada', loading: 'lazy', referrerPolicy: 'origin' }
const area: TextareaHTMLAttributes = { rows: 4, onInput: e => e.currentTarget.select() }
const select: SelectHTMLAttributes = { multiple: true, onChange: e => e.currentTarget.selectedOptions }
const native: ButtonHTMLAttributes = { formAction: '/send', type: 'submit' }
const navigation: AnchorHTMLAttributes = { target: '_blank', href: '/new', rel: 'noopener' }
const icon: SVGProps<SVGSVGElement> = {
  ref: useRef<SVGSVGElement>(null), width: '1em', height: 24, fill: 'none', strokeWidth: 1.5,
  strokeLinecap: 'round', strokeLinejoin: 'round', viewBox: '0 0 24 24', 'aria-hidden': true,
  onPointerMove: event => event.currentTarget.createSVGPoint(),
}
const geometry: SVGAttributes<SVGPathElement> = { d: 'M0 0', 'stroke-width': 2, fillRule: 'evenodd' }
const marker: SVGProps<SVGUseElement> = { xlinkHref: '#symbol', xlinkTitle: 'Marker', xmlSpace: 'preserve' }
const gradient: SVGAttributes<SVGLinearGradientElement> = {
  gradientUnits: 'userSpaceOnUse', colorRendering: 'auto', 'color-interpolation': 'sRGB',
}
const svg = <svg {...icon}><path {...geometry} onClick={e => e.currentTarget.getTotalLength()} /></svg>
// @ts-expect-error an SVG ref cannot receive an HTML input
const wrongSvg = <svg ref={useRef<HTMLInputElement>(null)} />
const custom = <wake-probe customField={{ mode: 'compact' }} onClick={e => e.currentTarget.focus()} />
