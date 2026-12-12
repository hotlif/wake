import type { Key, Child, Cleanup } from '../types/index.js'
import type { Root, Source, Observer } from './reactivity.js'
type RowSlot = Source & { name: string; before: unknown }
interface LiveRow {
  props: Record<string, unknown>
  write?: (node: Element, name: string, value: unknown) => void
  track(name: string): void
  keys(): void
}
import { hasSubscribers, isTracking, prepareRead, publish, track } from './reactivity.js'
import { binding, commit, inside, invalidate, observe, release as releaseScope, scope, stopObserving } from './scope.js'

const factory = Symbol('mount')
const templateSpec = Symbol()
const templateProps = Symbol()
const refreshProps = Symbol()
const propSource = Symbol()
const absentProp = Symbol()
const accessorProp = Symbol()
const spreads = new WeakMap()
const compareProps = new WeakMap()
const batches = new WeakMap()
const hostTemplates = new WeakMap()
const templateGroupSeeds = new WeakMap()
const templateGroupSize = 32
const html = 'http://www.w3.org/1999/xhtml'
const svg = 'http://www.w3.org/2000/svg'
const eventName = /^on[A-Za-z]/
let openBatches = 0

function insertionParent(parent, end) {
  if (!openBatches || !end) return parent
  const actual = end.parentNode
  return actual !== parent && batches.get(actual)?.parent === parent ? actual : parent
}

function append(owner, parent, end, node) {
  const host = insertionParent(parent, end)
  if (host !== parent) flushTemplateRoots(batches.get(host))
  host.insertBefore(node, end)
  ;(owner.domNodes ??= []).push(node)
  return node
}

function anchor(owner, parent, end) {
  return append(owner, parent, end, parent.ownerDocument.createTextNode(''))
}

function release(owner) {
  if (!owner.active) return
  let owned: ChildNode[] | undefined
  let failure
  try {
    releaseScope(owner, instance => {
      if (instance.domNodes) {
        if (!owned) owned = instance.domNodes
        else for (const node of instance.domNodes) owned.push(node)
        instance.domNodes = undefined
      }
      if (instance.textRows) {
        owned ??= []
        for (const row of instance.textRows) owned.push(row.start, row.text)
        instance.textRows = undefined
      }
    })
  } catch (error) {
    failure = { error }
  }
  if (owned) {
    // Most keyed rows own one tree. Check after cleanup, since a ref or
    // portal can move a descendant outside that tree before removal.
    const root = owned[0]
    let index = 1
    while (index < owned.length && root.contains(owned[index])) index++
    if (index === owned.length) {
      try { if (root.parentNode) root.remove() } catch (error) { failure ??= { error } }
    } else {
      const nodes = new Set<Node>(owned)
      for (const node of nodes) {
        let parent = node.parentNode
        if (!parent) continue
        while (parent && !nodes.has(parent)) parent = parent.parentNode
        if (parent) continue
        try { (node as ChildNode).remove() } catch (error) { failure ??= { error } }
      }
    }
  }
  if (failure) throw failure.error
}

// Hold the winning source for each name, so copying a spread never invokes
// shadowed getters or changes their receiver. Refresh keys before child bindings.
export function mergeProps(...sources) {
  const view = Object.create(null)
  let byName
  function resolve() {
    const next = Object.create(null)
    for (const input of sources) {
      const source = typeof input === 'function' ? input() : input
      if (source == null || source === false) continue
      if (byName && source === input) source[refreshProps]?.()
      for (const key of Object.keys(source)) next[key] = source
    }
    return next
  }
  function publish(next) {
    if (next === byName) return false
    for (const key of Object.keys(next)) {
      if (!Object.hasOwn(view, key)) Object.defineProperty(view, key, {
        configurable: true, enumerable: true, get: () => byName[key]?.[key],
      })
    }
    for (const key of Object.keys(view)) if (!Object.hasOwn(next, key)) delete view[key]
    byName = next
    return true
  }
  let prepared = prepareRead(resolve)
  publish(prepared.value)
  function read() {
    if (!prepared) return resolve()
    const first = prepared
    prepared = undefined
    return first.connect()
  }
  spreads.set(view, { read, publish })
  Object.defineProperties(view, {
    [refreshProps]: { value: () => publish(read()) },
    [propSource]: { value: name => byName[name]?.[propSource]?.(name) ?? byName[name] },
  })
  return view
}

export function mergeRefs(...refs) {
  return node => {
    const cleanups = []
    function clear() {
      let failure
      while (cleanups.length) {
        try { cleanups.pop()() } catch (error) { failure ??= error }
      }
      if (failure) throw failure
    }
    try {
      for (const ref of refs) if (ref) cleanups.push(attach(node, 'ref', ref))
    } catch (error) {
      clear()
      throw error
    }
    return clear
  }
}

function applyStyle(node, style, previous) {
  const css = node.style
  if (typeof style === 'string') { css.cssText = style; return }
  if (typeof previous === 'string') { css.cssText = ''; previous = null }
  function set(name, value) {
    if (!name.includes('-')) css[name] = value ?? ''
    else if (value == null) css.removeProperty(name)
    else css.setProperty(name, String(value))
  }
  if (previous) {
    for (const name of Object.keys(previous)) if (!style || !Object.hasOwn(style, name)) set(name, null)
  }
  if (style) for (const [name, value] of Object.entries(style)) {
    if (!previous || !Object.is(previous[name], value)) set(name, value)
  }
}

function svgAttribute(node, name, value) {
  const qualified = /^(xlink|xml)(?::(.+)|([A-Z].*))$/.exec(name)
  if (qualified) {
    const ns = qualified[1] === 'xml' ? 'http://www.w3.org/XML/1998/namespace' : 'http://www.w3.org/1999/xlink'
    const local = qualified[2] ?? qualified[3].toLowerCase()
    if (value == null) node.removeAttributeNS(ns, local)
    else node.setAttributeNS(ns, qualified[1] + ':' + local, String(value))
    return
  }
  // Only presentation attributes use these aliases. SVG also has many native
  // mixed-case names (viewBox, gradientUnits) which must stay case-sensitive.
  if (/^(accentHeight|alignmentBaseline|arabicForm|baselineShift|capHeight|clipPath|clipRule|colorInterpolation(Filters)?|colorProfile|colorRendering|dominantBaseline|enableBackground|fillOpacity|fillRule|floodColor|floodOpacity|font(Family|Size(Adjust)?|Stretch|Style|Variant|Weight)|glyph(Name|OrientationHorizontal|OrientationVertical)|horiz(AdvX|OriginX)|imageRendering|letterSpacing|lightingColor|marker(End|Mid|Start)|overline(Position|Thickness)|paintOrder|panose1|pointerEvents|renderingIntent|shapeRendering|stop(Color|Opacity)|strikethrough(Position|Thickness)|stroke(Dasharray|Dashoffset|Linecap|Linejoin|Miterlimit|Opacity|Width)|text(Anchor|Decoration|Rendering)|transformOrigin|underline(Position|Thickness)|unicode(Bidi|Range)|unitsPerEm|v(Alphabetic|Hanging|Ideographic|Mathematical)|vectorEffect|vert(AdvY|OriginX|OriginY)|wordSpacing|writingMode|xHeight)$/.test(name)) {
    name = name.replace(/[A-Z1]/g, letter => '-' + letter.toLowerCase())
  }
  if (value == null) node.removeAttribute(name)
  else node.setAttribute(name, String(value))
}

function attribute(node, name, value, previous?: unknown) {
  if (name === 'className') {
    if (typeof value === 'string') { node.setAttribute('class', value); return }
    name = 'class'
  }
  if (name === 'htmlFor') name = 'for'
  if (name === 'style') return applyStyle(node, value, previous)
  if (node.namespaceURI === svg) return svgAttribute(node, name, value)
  if (name === 'value' && node.localName === 'select' && Array.isArray(value)) {
    const selected = new Set(value.map(String))
    for (const option of node.options) {
      const next = selected.has(option.value)
      if (option.selected !== next) option.selected = next
    }
    return
  }
  if (/^(checked|defaultChecked|defaultValue|disabled|hidden|indeterminate|multiple|muted|open|readOnly|required|selected|value)$/.test(name) && name in node) {
    const current = node[name]
    const next = typeof current === 'string' ? String(value ?? '') : value ?? (typeof current === 'boolean' ? false : '')
    if (Object.is(current, next)) return
    if (name === 'value' && node.selectionStart != null && node.getRootNode().activeElement === node) {
      const { selectionStart, selectionEnd, selectionDirection } = node
      node.value = next
      node.setSelectionRange(selectionStart, selectionEnd, selectionDirection)
    } else node[name] = next
  } else writeHtml(node, name, value)
}

// The compiler excludes property setters, style and namespaced or aliased
// SVG names. A simple host can still be mounted under an SVG container.
function simpleAttribute(node, name, value) {
  if (eventName.test(name)) return listen(node, name, value)
  if (name === 'className') name = 'class'
  if (name === 'htmlFor') name = 'for'
  if (node.namespaceURI !== svg) return writeHtml(node, name, value)
  if (value == null) node.removeAttribute(name)
  else node.setAttribute(name, String(value))
}

function writeHtml(node, name, value) {
  if (value == null || (value === false && !/^(aria-|data-)/.test(name))) {
    node.removeAttribute(name)
  } else {
    node.setAttribute(name, value === true && !/^(aria-|data-)/.test(name) ? '' : String(value))
  }
}

function listen(node, name, value) {
  if (value == null) return
  if (typeof value !== 'function') throw new TypeError(name + ' requires a function')
  if (name === 'onClick') {
    node.addEventListener('click', value, false)
    return () => node.removeEventListener('click', value, false)
  }
  const capture = name.endsWith('Capture') && !name.endsWith('PointerCapture')
  const type = name.slice(2, capture ? -7 : undefined).toLowerCase()
  const event = type === 'doubleclick' ? 'dblclick' : type
  node.addEventListener(event, value, capture)
  return () => node.removeEventListener(event, value, capture)
}

function attachRef(node, value) {
  if (typeof value === 'function') {
    const cleanup = value(node)
    return typeof cleanup === 'function' ? cleanup : () => value(null)
  }
  value.current = node
  return () => { if (value.current === node) value.current = null }
}

function attach(node, name, value, previous?: unknown, input?: { composing?: boolean }) {
  if (name === 'ref') {
    if (!value) return
    const batch = openBatches && batches.get(node.getRootNode())
    if (!batch) return attachRef(node, value)
    let cancelled = false
    let detach
    ;(batch.refs ??= []).push(() => {
      if (cancelled) return
      detach = attachRef(node, value)
      if (cancelled) detach()
    })
    return () => { cancelled = true; detach?.() }
  }
  if (eventName.test(name)) return listen(node, name, value)
  if (input) {
    if (input.composing === undefined) watchComposition(node, input)
    if (input.composing) return
  }
  attribute(node, name, value, previous)
}

function isReader(name, value) {
  return typeof value === 'function' && !value[factory] &&
    (value[binding] || (name !== 'ref' && !eventName.test(name)))
}

function readAttribute(props, name) {
  const value = props[name]
  return isReader(name, value) ? value() : value
}

function attributeKeys(node, source) {
  const names = Object.keys(source)
  // Option selection depends on the final multiple flag.
  if (names.length > 1 && node.localName === 'select') names.sort((a, b) => +(a === 'value') - +(b === 'value'))
  return names
}

function watchComposition(node, input) {
  const { owner, active, row, props } = input
  input.composing = false
  const track = event => {
    input.composing = event.type === 'compositionstart'
    if (input.composing) return
    // Let the native compositionend and input handlers see the draft first.
    queueMicrotask(() => {
      if (owner.active && !input.composing && active.has('value')) {
        attribute(node, 'value', readAttribute(row?.props ?? props, 'value'))
      }
    })
  }
  for (const name of ['compositionstart', 'compositionend']) {
    node.addEventListener(name, track, true)
    owner.cleanups.push(() => node.removeEventListener(name, track, true))
  }
}

function liveAttributes(owner, node, props, row, write) {
  const active = new Map()
  let input
  function update(name, next) {
    const before = active.get(name)
    // Controlled fields can drift even with an unchanged application value.
    if (before && Object.is(before.value, next) && name !== 'value' && name !== 'checked') return
    if (before?.detach) {
      const detach = before.detach
      before.detach = undefined
      detach()
    }
    const apply = row?.write ?? write
    const control = name === 'value' && (node.localName === 'input' || node.localName === 'textarea')
      ? input ??= { owner, active, row, props } : undefined
    const detach = apply(node, name, next, before?.value, control)
    if (!before || !Object.is(before.value, next)) active.set(name, { value: next, detach })
  }
  function detachActive() {
    let failure
    for (const item of active.values()) {
      try { item.detach?.() } catch (error) { failure ??= error }
    }
    if (failure) throw failure
  }
  function watch(name) {
    return observe(owner, () => {
      row?.track(name)
      const source = row?.props ?? props
      return !row || Object.hasOwn(source, name) ? readAttribute(source, name) : undefined
    }, value => update(name, value), name === 'value' || name === 'checked')
  }
  owner.cleanups.push(detachActive)
  return {
    watch,
    remove(name) { update(name, undefined); active.delete(name) },
  }
}

function attributes(owner, node, props, write, row?: LiveRow, connectStyle?: () => void) {
  if (row) row.write = write
  let live = row || connectStyle ? liveAttributes(owner, node, props, row, write) : undefined
  if (connectStyle) {
    // CSP checks the sheet as soon as the style enters its document.
    // Consume the nonce once, then mount the contents before attaching refs.
    live.watch('nonce')
    connectStyle()
  }
  if (row) {
    const watches = new Map()
    observe(owner, () => {
      row.keys()
      return attributeKeys(node, row.props).filter(name =>
        name !== 'children' && name !== 'key' && !(connectStyle && name === 'nonce'))
    }, names => {
      const next = new Set(names)
      for (const [name, observer] of watches) {
        if (next.has(name)) continue
        stopObserving(observer)
        live.remove(name)
        watches.delete(name)
      }
      for (const name of names) if (!watches.has(name)) watches.set(name, live.watch(name))
    })
    return
  }
  for (const name of attributeKeys(node, props)) {
    if (name === 'children' || name === 'key' || (connectStyle && name === 'nonce')) continue
    if (!Object.getOwnPropertyDescriptor(props, name)?.get) {
      const value = props[name]
      if (!isReader(name, value)) {
        const detach = write(node, name, value)
        if (detach) owner.cleanups.push(detach)
        continue
      }
    }
    if (name === 'style' || name === 'ref' || name === 'value' || name === 'checked' || eventName.test(name)) {
      live ??= liveAttributes(owner, node, props, row, write)
      live.watch(name)
    } else {
      let before: unknown = absentProp
      observe(owner, () => readAttribute(props, name), value => {
        if (Object.is(before, value)) return
        write(node, name, value)
        before = value
      })
    }
  }
}

function defineProp(view, name, row?: LiveRow, source?) {
  Object.defineProperty(view, name, {
    configurable: true,
    enumerable: true,
    get() {
      row?.track(name)
      const value = (row ? row.props : source)[name]
      return name !== 'children' && value?.[binding] ? value() : value
    },
  })
}

const noRefresh = () => {}

function propsFor(props, row) {
  if (row) {
    // Keep the target's fast properties until enumeration materializes the
    // accessors. Object.create(null) starts in dictionary mode on V8.
    const target = Object.setPrototypeOf({}, null)
    Object.defineProperty(target, refreshProps, { value: noRefresh })
    return new Proxy(target, row)
  }
  return fixedView(props)
}

function fixedView(props, row?) {
  const view = Object.create(null)
  // A retained getter must not capture the first item once a key is reused.
  for (const name of Object.keys(props)) defineProp(view, name, row, row ? undefined : props)
  return view
}

// Construct the handler class on first use. A top-level class expression
// would keep its computed dependencies alive even in an unkeyed bundle.
let RowProps
function rowProps(props, type, scope) {
  RowProps ??= class {
    declare props: Record<PropertyKey, unknown>
    declare type: unknown
    declare scope: Root & { skipInheritedRefresh?: boolean }
    declare write?: LiveRow['write']
    declare names: string[]
    declare view?: Record<string, unknown>
    declare keySource?: Source
    declare single?: RowSlot
    declare slots?: Map<string, RowSlot>
    declare spread?: Observer
    declare start: Element
    declare end: Element
    declare text?: Text
    declare equal?: (before, after) => boolean

    constructor(props, type, scope) {
      this.props = props
      this.type = type
      this.scope = scope
      this.equal = compareProps.get(type)
    }

    readText(parent) {
      if (typeof this.type === 'string' && parent.namespaceURI === html &&
          /^(li|span|div|p|b|em|i|strong|small|td|th|label|article)$/.test(this.type)) return rowText(this)
    }

    mountText(owner, host, target, batch, text) {
      const doc = host.ownerDocument
      const node = this.start = this.end = doc.createElement(this.type)
      this.text = node.appendChild(doc.createTextNode(text))
      ;(owner.textRows ??= new Set()).add(this)
      if (!batch) host.insertBefore(node, target)
      else {
        flushTemplateRoots(batch)
        batch.fragment.insertBefore(node, batch.tail)
      }
    }

    materialize(target) {
      if (this.view) return
      for (const name of this.names) defineProp(target, name, this)
      this.view = target
    }

    ownKeys(target) { this.materialize(target); this.keys(); return Reflect.ownKeys(target) }
    has(target, name) { this.materialize(target); this.keys(); return Reflect.has(target, name) }
    get(target, name, receiver) {
      if (typeof name === 'string') {
        if (!this.view) {
          this.track(name)
          if (!this.names.includes(name)) return undefined
          const value = this.props[name] as (() => unknown) | undefined
          return name !== 'children' && value?.[binding] ? value() : value
        }
        if (!Object.hasOwn(target, name)) this.track(name)
      }
      return Reflect.get(target, name, receiver)
    }
    getOwnPropertyDescriptor(target, name) {
      this.materialize(target)
      this.keys()
      return Reflect.getOwnPropertyDescriptor(target, name)
    }
    set(target, name, value, receiver) { this.materialize(target); return Reflect.set(target, name, value, receiver) }
    defineProperty(target, name, desc) { this.materialize(target); return Reflect.defineProperty(target, name, desc) }
    deleteProperty(target, name) { this.materialize(target); return Reflect.deleteProperty(target, name) }
    setPrototypeOf(target, prototype) { this.materialize(target); return Reflect.setPrototypeOf(target, prototype) }
    preventExtensions(target) { this.materialize(target); return Reflect.preventExtensions(target) }

    keys() { if (isTracking()) track(this.keySource ??= { version: 0 }) }

    // Keep only the data value. A missing field differs from an explicit
    // undefined, and accessors must be re-read by subscribers, never here.
    snapshot(name) {
      const props = this.props
      const source = (props[propSource] as ((name: string) => object) | undefined)?.(name) ?? props
      const desc = Object.getOwnPropertyDescriptor(source, name)
      if (!desc) return absentProp
      return 'value' in desc ? desc.value : accessorProp
    }

    track(name) {
      if (!isTracking()) return
      const single = this.single
      let slot = single?.name === name ? single : this.slots?.get(name)
      if (slot) { track(slot); return }
      slot = { name, version: 0, before: this.snapshot(name), subscriber: undefined, subscribers: undefined }
      if (this.slots) this.slots.set(name, slot)
      else if (single) {
        this.slots = new Map([[single.name, single], [name, slot]])
        this.single = undefined
      } else {
        this.single = slot
      }
      track(slot)
    }

    syncSlot(slot) {
      const before = slot.before
      const next = slot.before = this.snapshot(slot.name)
      if (next !== accessorProp && Object.is(before, next)) return
      slot.version++
      publish(slot, true)
    }

    publish() {
      const names = Object.keys(this.props)
      const keys = this.names
      let different = names.length !== keys.length
      for (let index = 0; !different && index < names.length; index++) different = names[index] !== keys[index]
      if (different) {
        const view = this.view
        if (view) {
          for (const name of Object.keys(view)) if (!Object.hasOwn(this.props, name)) delete view[name]
          for (const name of names) {
            if (!Object.hasOwn(view, name)) defineProp(view, name, this)
          }
        }
        this.names = names
        if (this.keySource) {
          this.keySource.version++
          publish(this.keySource, true)
        }
      }
      if (this.single) {
        if (hasSubscribers(this.single)) this.syncSlot(this.single)
        else this.single = undefined
      } else if (this.slots) {
        for (const [name, slot] of this.slots) {
          if (hasSubscribers(slot)) this.syncSlot(slot)
          else this.slots.delete(name)
        }
      }
    }

    connectSpread() {
      if (this.spread) stopObserving(this.spread)
      const spread = spreads.get(this.props)
      this.spread = spread && observe(this.scope, spread.read, next => {
        if (spread.publish(next)) this.publish()
      })
    }

    refresh(owner, item) {
      if (this.text) return refreshTextRow(owner, this, item)
      // A retained host may receive factories from different modules. Keep
      // the full writer once enabled so it can also clear omitted properties.
      if (this.write === simpleAttribute) this.write = item.write
      const next = item.props
      this.scope.skipInheritedRefresh = this.equal?.(this.props, next) === true
      if (this.scope.skipInheritedRefresh) return
      if (this.props === next) {
        if (!this.spread) this.publish()
      } else {
        this.props = next
        this.publish()
        this.connectSpread()
      }
      refreshFallback(this.scope)
    }
  }
  return new RowProps(props, type, scope)
}

function rowSources(row) {
  row.names = Object.keys(row.props)
  row.connectSpread()
}

function createElement(parent, type) {
  if (typeof type !== 'string') throw new TypeError('Expected a DOM tag or function component')
  const doc = parent.ownerDocument
  return type === 'svg' || (parent.namespaceURI === svg && parent.localName !== 'foreignObject')
    ? doc.createElementNS(svg, type) : doc.createElement(type)
}

function element(owner, parent, end, type, props, row?: LiveRow, node = createElement(parent, type)) {
  append(owner, parent, end, node)
  // HTML void elements must not receive even an empty dynamic marker.
  if (/^(area|base|br|col|embed|hr|img|input|link|meta|source|track|wbr)$/i.test(type) && node.namespaceURI !== svg) return node
  if (row) dynamic(owner, node, null, () => { row.track('children'); return row.props.children })
  else if (Object.getOwnPropertyDescriptor(props, 'children')?.get) dynamic(owner, node, null, () => props.children)
  else render(owner, node, null, props.children)
  return node
}

type HostBranch = [string, (string | number)[], (HostBranch | HostBranch[] | number)?]
function singleHostBranch(children: HostBranch | HostBranch[]): children is HostBranch {
  return Array.isArray(children) && typeof children[0] === 'string'
}

function unpackHostProps([, attrs, children]: HostBranch, slots) {
  const props: Record<string, unknown> = {}
  for (let index = 0; index < attrs.length; index += 2) {
    const name = attrs[index]
    const value = attrs[index + 1]
    if (typeof value === 'number') Object.defineProperty(props, name, Object.getOwnPropertyDescriptor(slots, 's' + value))
    else props[name === 'class' ? 'className' : name] = value
  }
  if (Array.isArray(children)) {
    if (singleHostBranch(children)) props.children = jsxHtml(children[0], unpackHostProps(children, slots))
    else props.children = children.map(child => jsxHtml(child[0], unpackHostProps(child, slots)))
  } else if (children) {
    props.children = slots['s' + children]
  }
  return props
}

function elementProps(child) {
  const spec = child[templateSpec]
  if (!spec) return child.props
  return child[templateProps] ??= unpackHostProps(spec, child.props)
}

function makeHostTemplate(parent, [type, attrs, children]: HostBranch) {
  const node = createElement(parent, type)
  const names = []
  for (let index = 0; index < attrs.length; index += 2) {
    const name = attrs[index]
    const value = attrs[index + 1]
    if (typeof value === 'number') {
      names.push(name, 's' + value)
      if (name === 'className') node.setAttribute('class', '')
    }
    else node.setAttribute(name, value)
  }
  let branches
  if (typeof children === 'number' && children) {
    node.appendChild(parent.ownerDocument.createTextNode(''))
    branches = 's' + children
  }
  else if (Array.isArray(children)) {
    const specs = singleHostBranch(children) ? [children] : children
    branches = specs.map(child => {
      const template = makeHostTemplate(node, child)
      node.appendChild(template.node)
      return template
    })
  }
  return { node, names, branches }
}

function bindTemplateValue(owner, node, marker, child) {
  if (typeof child === 'function' && !child[factory]) {
    owner.domNodes.push(marker)
    dynamic(owner, node, null, child, marker)
  } else if (typeof child === 'string' || typeof child === 'number' || typeof child === 'bigint') {
    owner.domNodes.push(marker)
    marker.data = String(child)
  } else {
    node.removeChild(marker)
    render(owner, node, null, child)
  }
}

function bindTemplateClass(owner, node, slots, key) {
  if (!Object.getOwnPropertyDescriptor(slots, key)?.get) {
    const value = slots[key]
    if (!isReader('className', value)) {
      if (value !== '') simpleAttribute(node, 'className', value)
      return
    }
  }
  let before = ''
  observe(owner, () => readAttribute(slots, key), next => {
    if (Object.is(before, next)) return
    simpleAttribute(node, 'className', next)
    before = next
  })
}

function bindHostTemplate(owner, node, slots, template) {
  const { names, branches } = template
  if (typeof branches === 'string') {
    bindTemplateValue(owner, node, node.firstChild, slots[branches])
  } else if (branches) {
    let child = node.firstElementChild
    for (let index = 0; index < branches.length; index++) {
      const next = index + 1 < branches.length ? child.nextElementSibling : null
      owner.domNodes.push(child)
      const branch = branches[index]
      if (branch.branches || branch.names.length) bindHostTemplate(owner, child, slots, branch)
      child = next
    }
  }
  for (let index = 0; index < names.length; index += 2) {
    const name = names[index]
    const key = names[index + 1]
    if (name === 'className') bindTemplateClass(owner, node, slots, key)
    else {
      const detach = listen(node, name, slots[key])
      if (detach) owner.cleanups.push(detach)
    }
  }
}

function finishTemplateGroup(batch) {
  const group = batch.group
  if (!group) return
  for (let node = group.next; node;) {
    const next = node.nextElementSibling
    node.remove()
    node = next
  }
  batches.delete(group.fragment)
  batch.group = undefined
}

function takeTemplateRoot(document, batch, template) {
  let group = batch.group
  if (group?.template !== template || !group.next) {
    finishTemplateGroup(batch)
    if (batch.rowsLeft < templateGroupSize) return
    let seed = templateGroupSeeds.get(document)
    if (seed?.template !== template) {
      if (batch.lastTemplate !== template) {
        batch.lastTemplate = template
        return
      }
      const fragment = document.createDocumentFragment()
      for (let index = 0; index < templateGroupSize; index++) fragment.appendChild(template.node.cloneNode(true))
      seed = { template, fragment }
      templateGroupSeeds.set(document, seed)
    }
    const fragment = seed.fragment.cloneNode(true)
    group = batch.group = { template, fragment, next: fragment.firstElementChild }
    batches.set(fragment, batch)
    ;(batch.roots ??= []).push(fragment)
  }
  const node = group.next
  group.next = node.nextElementSibling
  return node
}

function mountHostTemplate(owner, parent, end, slots, spec) {
  const host = insertionParent(parent, end)
  const document = parent.ownerDocument
  let template
  // Only detached HTML batches share a cached skeleton. Everywhere else
  // instantiate in the actual namespace and bind once, without first
  // reconstructing JSX factories for each descendant.
  if (openBatches && parent.namespaceURI === html && (host !== parent || !parent.isConnected)) {
    let templates = hostTemplates.get(document)
    if (!templates) hostTemplates.set(document, templates = new Map())
    template = templates.get(spec)
    if (!template && templates.size < 64) {
      template = makeHostTemplate(parent, spec)
      templates.set(spec, template)
    }
  }
  if (!template) {
    const fresh = makeHostTemplate(parent, spec)
    const node = append(owner, parent, end, fresh.node)
    bindHostTemplate(owner, node, slots, fresh)
    return node
  }
  const batch = host !== parent && batches.get(host)
  if (batch && end === batch.tail && typeof host.append === 'function') {
    const grouped = takeTemplateRoot(document, batch, template)
    const node = grouped ?? template.node.cloneNode(true)
    ;(owner.domNodes ??= []).push(node)
    // Dynamic children can still mount refs, portals or nested keyed lists.
    if (grouped) {
      bindHostTemplate(owner, node, slots, template)
    } else {
      batches.set(node, batch)
      try { bindHostTemplate(owner, node, slots, template) }
      finally { batches.delete(node) }
      ;(batch.roots ??= []).push(node)
    }
    batch.beforeLastRoot = batch.lastRoot ?? batch.tail.previousSibling
    batch.lastRoot = node
    return node
  }
  const node = append(owner, parent, end, template.node.cloneNode(true))
  bindHostTemplate(owner, node, slots, template)
  return node
}

function component(owner, parent, end, type, props) {
  const child = scope(owner)
  return inside(child, () => render(child, parent, end, type(props)))
}

// Each compiler site owns one immutable shape. Only the slots belong to the instance.
export function jsxTemplate(spec: HostBranch, slots) {
  const type = spec[0]
  const child = (owner, parent, end) => mountHostTemplate(owner, parent, end, slots, spec)
  child[factory] = true
  child.type = type
  child.props = slots
  child[templateSpec] = spec
  return child
}

export function memo(type, equal) {
  const component = props => type(props)
  compareProps.set(component, equal)
  return component
}

// A closed production module can omit the property diff, composition, style
// and SVG alias code. The parser proves these events are literal functions.
export function jsxBasic(type, props, write: typeof simpleAttribute = listen) {
  const child = (owner, parent, end) => {
    if (typeof type === 'function') return component(owner, parent, end, type, Object.create(null))
    const node = element(owner, parent, end, type, props)
    for (const name of Object.keys(props)) {
      if (name === 'children') continue
      const detach = write(node, name, props[name])
      if (detach) owner.cleanups.push(detach)
    }
    if (!type.includes('-')) return node
  }
  child[factory] = true
  return child
}

export function jsxBasicAttrs(type, props) {
  return jsxBasic(type, props, simpleAttribute)
}

// A single construction site fixes the property names for the life of the
// row. Subscribe to fields independently and never invoke a getter to diff it.
let FixedRow
function fixedRow(props, type) {
  FixedRow ??= class {
    declare props: Record<string, unknown>
    declare type: unknown
    declare scope: Root
    declare slots?: Record<string, Source>

    constructor(props, type) {
      this.props = props
      this.type = type
    }

    track(name) {
      if (!isTracking()) return
      const slots = this.slots ??= Object.create(null)
      track(slots[name] ??= { version: 0 })
    }

    refresh(_owner, item) {
      const before = this.props
      const next = this.props = item.props
      for (const name in this.slots) {
        const slot = this.slots[name]
        if (!hasSubscribers(slot)) {
          delete this.slots[name]
          continue
        }
        const old = Object.getOwnPropertyDescriptor(before, name)
        const value = Object.getOwnPropertyDescriptor(next, name)
        if (!old.get && !value.get && Object.is(old.value, value.value)) continue
        slot.version++
        publish(slot, true)
      }
      refreshFallback(this.scope)
    }
  }
  return new FixedRow(props, type)
}

// Neither a keyed host nor a live spread can enter this writer. Getter
// listeners still need to detach the old function when a prop changes.
function plainElement(owner, parent, end, type, props) {
  const node = element(owner, parent, end, type, props)
  for (const name of Object.keys(props)) {
    if (name === 'children' || name === 'key') continue
    if (!Object.getOwnPropertyDescriptor(props, name).get && !isReader(name, props[name])) {
      const stop = simpleAttribute(node, name, props[name])
      if (stop) owner.cleanups.push(stop)
    } else {
      let stop
      let before: unknown = absentProp
      if (eventName.test(name)) owner.cleanups.push(() => stop?.())
      observe(owner, () => readAttribute(props, name), value => {
        if (Object.is(before, value)) return
        stop?.()
        stop = simpleAttribute(node, name, value)
        before = value
      })
    }
  }
  if (!type.includes('-')) return node
}

export function jsxRows(type, props, key?: Key) {
  const child = (owner, parent, end, row) => {
    if (typeof type === 'string') return plainElement(owner, parent, end, type, props)
    const view = fixedView(props, row)
    if (row) return render(owner, parent, end, type(view))
    return component(owner, parent, end, type, view)
  }
  child[factory] = key == null ? true : reconcile
  child.type = type
  child.props = props
  if (key != null) {
    child.key = key
    child.createRow = fixedRow
  }
  return child
}

export function jsx(type, props, key?: Key) {
  return createFactory(type, props ?? {}, key ?? props?.key, attach)
}

export function jsxHtml(type, props, key?: Key) {
  return createFactory(type, props ?? {}, key ?? props?.key, simpleAttribute)
}

// Keyed factories carry the reconciler. A mount that only uses basic JSX
// and primitive bindings has no direct reference to the list implementation.
function createFactory(type, props, key, write) {
  const mountChild = (owner, parent, end, row) => {
    const spread = props[refreshProps]
    const keyed = !!row
    if (keyed || spread) {
      row ??= rowProps(props, type, owner)
      rowSources(row)
    }
    if (typeof type === 'function') {
      const view = propsFor(props, row)
      // Reconcile already entered the scope for a keyed item. Only a live
      // spread needs a separate owner for its prop forwarding subscription.
      if (keyed && !spread) return render(owner, parent, end, type(view))
      return component(owner, parent, end, type, view)
    }
    if (type === 'style' && Object.hasOwn(props, 'nonce')) {
      const node = createElement(parent, type)
      return attributes(owner, node, props, write, row, () => element(owner, parent, end, type, props, row, node))
    }
    const node = element(owner, parent, end, type, props, row)
    attributes(owner, node, props, write, row)
    if (!type.includes('-') && !Object.hasOwn(props, 'ref') && !spread) return node
  }
  mountChild[factory] = key == null ? true : reconcile
  mountChild.type = type
  mountChild.props = props
  if (key != null) {
    mountChild.key = key
    mountChild.createRow = rowProps
    if (typeof type === 'string') mountChild.write = write
  }
  return mountChild
}

// Only full JSX factories can escape to a wrapper. Basic and static entries
// don't pay for mapping, merging or retaining any additional metadata.
export function mapElement(child, map) {
  if (!isMountable(child) || !child.props || child.type === Fragment) {
    throw new TypeError('Expected one JSX tag or function component')
  }
  const props = mergeProps(elementProps(child), () => {
    const overrides = map(child.type, elementProps(child))
    if (Object.hasOwn(overrides, 'key')) throw new TypeError('Cannot replace the editor key')
    return overrides
  })
  return createFactory(child.type, props, child.key, attach)
}

export function isMountable(value: unknown) {
  return typeof value === 'function' && !!value[factory]
}

export function Fragment(props) {
  return props[refreshProps] ? () => props.children : props.children
}

function render(owner, parent, end, child) {
  if (child == null || typeof child === 'boolean') return
  if (Array.isArray(child)) {
    for (const item of child) render(owner, parent, end, item)
  } else if (typeof child === 'function') {
    if (child[factory]) return child(owner, parent, end)
    dynamic(owner, parent, end, child)
  } else if (typeof child === 'object') {
    if (typeof child.nodeType !== 'number') throw new TypeError('Invalid AOT DOM child')
    append(owner, parent, end, child)
  } else {
    append(owner, parent, end, parent.ownerDocument.createTextNode(String(child)))
  }
}

function moveBefore(parent, row, target, nativeMove) {
  if (row.end.nextSibling === target) return
  let node = row.start
  while (node) {
    const next = node.nextSibling
    if (nativeMove) parent.moveBefore(node, target)
    else parent.insertBefore(node, target)
    if (node === row.end) break
    node = next
  }
}

function focusedIndex(parent, items, previous) {
  const focused = parent.getRootNode().activeElement
  if (!focused || !parent.contains(focused)) return -1
  return items.findIndex(item => {
    const row = previous.get(item.key)
    if (!row) return false
    for (let node = row.start; node; node = node.nextSibling) {
      if (node.contains(focused)) return true
      if (node === row.end) break
    }
    return false
  })
}

function stationaryRows(positions, pinned) {
  const stationary = new Set()
  const predecessors = []
  function keepIncreasing(start, end, lower, upper) {
    const tails = []
    for (let index = start; index < end; index++) {
      const position = positions[index]
      if (position <= lower || position >= upper) continue
      let low = 0
      let high = tails.length
      while (low < high) {
        const middle = (low + high) >>> 1
        if (positions[tails[middle]] < position) low = middle + 1
        else high = middle
      }
      predecessors[index] = tails[low - 1]
      tails[low] = index
    }
    for (let index = tails.at(-1); index !== undefined; index = predecessors[index]) stationary.add(index)
  }
  if (pinned < 0) keepIncreasing(0, positions.length, -1, Infinity)
  else {
    // insertBefore can blur a moved input. Reorder around its existing range.
    const position = positions[pinned]
    keepIncreasing(0, pinned, -1, position)
    stationary.add(pinned)
    keepIncreasing(pinned + 1, positions.length, position, Infinity)
  }
  return stationary
}

function openBatch(parent, target) {
  const fragment = parent.ownerDocument.createDocumentFragment()
  const tail = fragment.appendChild(parent.ownerDocument.createTextNode(''))
  const batch = { parent, target, fragment, tail }
  batches.set(fragment, batch)
  openBatches++
  return batch
}

function closeBatch(batch) {
  if (batch.group) batches.delete(batch.group.fragment)
  batches.delete(batch.fragment)
  openBatches--
}

function flushTemplateRoots(batch) {
  const { fragment, tail, roots } = batch
  if (!roots?.length) return
  finishTemplateGroup(batch)
  for (let index = 0; index < roots.length; index += 512) {
    fragment.append(...roots.slice(index, index + 512), tail)
  }
  roots.length = 0
  batch.lastRoot = undefined
}

function insertBatch(batch) {
  const { parent, target, fragment, tail, refs } = batch
  const host = insertionParent(parent, target)
  try {
    flushTemplateRoots(batch)
    fragment.removeChild(tail)
    host.insertBefore(fragment, target)
  } finally { closeBatch(batch) }
  if (!refs) return
  // A nested list may publish into an outer fragment that is still detached.
  const enclosing = openBatches && batches.get(host.getRootNode())
  if (enclosing) {
    const queued = enclosing.refs ??= []
    for (const ref of refs) queued.push(ref)
  } else {
    for (const ref of refs) ref()
  }
}

function retainedPrefix(list, previous) {
  if (list.length < previous.size) return -1
  let index = 0
  for (const row of previous.values()) {
    const item = list[index++]
    if (item.type !== row.type || previous.get(item.key) !== row) return -1
  }
  return index
}

// A data property is already a snapshot from the parent's list expression.
// Never evaluate a getter or replace the binding protocol for a live spread.
function rowText(item) {
  const props = item.props
  const names = Object.keys(props)
  if (names.length !== 1 || names[0] !== 'children' || props[refreshProps]) return
  const value = Object.getOwnPropertyDescriptor(props, 'children')?.value
  if (typeof value === 'string' || typeof value === 'number' || typeof value === 'bigint') return String(value)
}

function releaseRow(owner, row) {
  if (!row.text) return release(row.scope)
  owner.textRows.delete(row)
  if (row.text.parentNode !== row.start) row.text.remove()
  row.start.remove()
}

function refreshTextRow(owner, row, item) {
  const next = rowText(item)
  const marker = row.text
  row.props = item.props
  if (next !== undefined) {
    if (marker.data !== next) marker.data = next
    return
  }
  // Keep the same element when its shape expands to refs, attributes or
  // dynamic children. Subsequent updates use the normal row subscriptions.
  owner.textRows.delete(row)
  row.scope = scope(owner)
  row.scope.domNodes = [row.start, marker]
  row.text = undefined
  inside(row.scope, () => {
    rowSources(row)
    dynamic(row.scope, row.start, null, () => { row.track('children'); return row.props.children }, marker, marker.data)
    attributes(row.scope, row.start, row.props, item.write, row)
  })
}

function refreshFallback(scope) {
  if (scope.fallback.size || scope.fallbackChildren.size) invalidate(scope, true)
}

function reconcile(owner, parent, end, list, previous) {
  const prefix = retainedPrefix(list, previous)
  const retained = Math.max(0, prefix)
  const next = new Map()
  for (let index = retained; index < list.length; index++) {
    const item = list[index]
    if (next.has(item.key) || (retained && previous.has(item.key))) {
      throw new Error('Duplicate key: ' + String(item.key))
    }
    next.set(item.key, item)
  }
  if (prefix < 0) {
    for (const [key, old] of previous) {
      if (old.type !== next.get(key)?.type) {
        previous.delete(key)
        releaseRow(owner, old)
      }
    }
  }
  const positions = prefix < 0 && previous.size ? list.map(item => previous.get(item.key)?.index ?? -1) : []
  let previousPosition = -1
  const reordered = positions.some(position => {
    if (position < 0) return false
    if (position < previousPosition) return true
    previousPosition = position
    return false
  })
  const host = insertionParent(parent, end)
  const nativeMove = reordered && typeof host.moveBefore === 'function' && host.isConnected
  const stationary = reordered
    ? stationaryRows(positions, nativeMove ? -1 : focusedIndex(host, list, previous))
    : undefined
  const insertionPoints = []
  let before = end
  for (let index = positions.length - 1; index >= 0; index--) {
    if (positions[index] < 0) insertionPoints[index] = before
    else if (!stationary || stationary.has(index)) before = previous.get(list[index].key).start
  }
  let batch
  function flushBatch() {
    if (!batch) return
    const current = batch
    batch = undefined
    insertBatch(current)
  }
  try {
    for (let index = 0; index < retained; index++) {
      const item = list[index]
      previous.get(item.key).refresh(owner, item)
    }
    let index = retained
    for (const [key, item] of next) {
      let row = prefix < 0 ? previous.get(key) : undefined
      if (row) {
        flushBatch()
        row.refresh(owner, item)
        next.set(key, row)
      } else {
        const target = positions.length ? insertionPoints[index] : end
        row = item.createRow(item.props, item.type)
        const text = row.readText?.(parent)
        const isolated = text !== undefined && !batch && positions[index + 1] >= 0
        if (!isolated && (!batch || batch.target !== target)) {
          flushBatch()
          batch = openBatch(parent, target)
        }
        if (prefix >= 0) row.index = index
        next.set(key, row)
        if (text !== undefined) {
          row.mountText(owner, host, target, batch, text)
          index++
          continue
        }
        const child = row.scope = scope(owner)
        const { fragment, tail } = batch
        const preceding = batch.lastRoot ?? tail.previousSibling
        batch.rowsLeft = list.length - index
        const hostNode = inside(child, () => item(child, parent, tail, row))
        const queued = hostNode && batch.lastRoot === hostNode && batch.beforeLastRoot === preceding
        if (!queued) flushTemplateRoots(batch)
        if (queued || (hostNode && hostNode.parentNode === fragment &&
            hostNode.previousSibling === preceding && hostNode.nextSibling === tail)) {
          row.start = row.end = hostNode
        } else {
          const first = preceding ? preceding.nextSibling : fragment.firstChild
          row.start = anchor(child, fragment, first)
          row.end = anchor(child, fragment, tail)
        }
      }
      index++
    }
    flushBatch()
  } catch (error) {
    if (batch) closeBatch(batch)
    for (const [key, row] of next) {
      if ((!row.scope && !row.text) || previous.has(key)) continue
      try { releaseRow(owner, row) } catch { /* Keep the original failure and finish rollback. */ }
    }
    throw error
  }
  if (stationary) {
    before = end
    for (let index = list.length - 1; index >= 0; index--) {
      const row = next.get(list[index].key)
      if (positions[index] >= 0 && !stationary.has(index)) moveBefore(host, row, before, nativeMove)
      before = row.start
    }
  }
  if (prefix < 0) {
    let index = 0
    for (const row of next.values()) row.index = index++
  } else if (retained) {
    // Append to the existing keyed index only after the new cohort was
    // mounted successfully. Rollback only owns the new entries.
    for (const [key, row] of next) previous.set(key, row)
    return previous
  }
  return next
}

function dynamic(owner, parent, end, read, textNode?: Text, initialText?: string) {
  let marker = textNode ?? (openBatches && !parent.isConnected ? undefined : anchor(owner, parent, end))
  let last = initialText
  let branch
  let rows
  let listInput: WeakSet<object> | undefined
  let text = initialText ?? ''
  function update(next) {
    if (marker && (listInput ? listInput.has(next) : Object.is(last, next))) return
    if (branch) { release(branch); branch = undefined }
    const keyed = typeof next?.[factory] === 'function' ? [next] : next
    const list = Array.isArray(keyed) && keyed.length && keyed.every(item => typeof item?.[factory] === 'function')
    if (!list && rows) {
      for (const row of rows.values()) releaseRow(owner, row)
      rows = undefined
    }
    const nested = next != null && (typeof next === 'object' || typeof next === 'function')
    const value = next == null || nested || typeof next === 'boolean' ? '' : String(next)
    if (!marker) marker = append(owner, parent, end, parent.ownerDocument.createTextNode(value))
    else if (text !== value) marker.data = value
    text = value

    if (list) {
      // New rows must be direct children of the updating owner. Its refresh
      // snapshot then excludes rows already initialized during this update.
      rows = keyed[0][factory](owner, parent, marker, keyed, rows ?? new Map())
      // The keyed index owns the mounted rows. Remember input identity without
      // retaining the array of factories (and all their captured props).
      listInput = new WeakSet([next])
      last = undefined
    } else {
      if (nested) {
        branch = scope(owner)
        inside(branch, () => render(branch, parent, marker, next))
      }
      listInput = undefined
      last = next
    }
  }
  observe(owner, read, update)
}

export function createPortal(child, container) {
  const portal = owner => { render(owner, container, null, child) }
  portal[factory] = true
  return portal
}

export function ErrorBoundary(props) {
  const boundary = (owner, parent, end) => {
    const marker = anchor(owner, parent, end)
    const branch = scope(owner)
    const fail = error => {
      release(branch)
      inside(owner, () => render(owner, parent, marker, props.fallback(error)))
    }
    branch.catchError = fail
    try { inside(branch, () => render(branch, parent, marker, props.children)) }
    catch (error) { fail(error) }
  }
  boundary[factory] = true
  return boundary
}

export function mount(container: Element | DocumentFragment, child: Child): Cleanup {
  const root = scope()
  try { commit(() => inside(root, () => render(root, container, null, child))) }
  catch (error) { release(root); throw error }
  return () => release(root)
}
