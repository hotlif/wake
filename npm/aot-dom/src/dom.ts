import { enqueueMicrotask } from './microtask.js'
import type { Key, Child, Cleanup, TextCell } from '../types/index.js'
import type { Root, Source, Observer } from './reactivity.js'
type RowSlot = Source & { name: string; before: unknown }
type ActiveAttributes = Map<string, { value: unknown; detach?: Cleanup }>
interface LiveRow {
  props: Record<string, unknown>
  names: string[]
  direct?: ActiveAttributes
  targets?: Map<string, string>
  write?: typeof attach
  track(name: string): void
  keys(): void
}
import { cell, hasSubscribers, isTracking, prepareRead, publish, signalReader, track, writeSignal } from './reactivity.js'
import { addCleanup, afterChildren, binding, commit, deferMutation, inside, invalidate, observe, observeDirect, registerMeasurement, release as releaseScope, runJob, scope, stopObserving } from './scope.js'
import { attachRef } from './refs.js'
export { mergeRefs } from './refs.js'

const hasOwn = Object.hasOwn || ((object: object, key: PropertyKey) => Object.prototype.hasOwnProperty.call(object, key))
const factory = Symbol('mount')
const templateSpec = Symbol()
const templateProps = Symbol()
const refreshProps = Symbol()
const propSource = Symbol()
const propOrder = Symbol()
const absentProp = Symbol()
const accessorProp = Symbol()
const spreads = new WeakMap()
const compareProps = new WeakMap()
const batches = new WeakMap()
const hostTemplates = new WeakMap()
const templateGroupSeeds = new WeakMap()
const templateGroupSize = 32 // Power of two for the doubling loop in templateGroup.
const html = 'http://www.w3.org/1999/xhtml'
const svg = 'http://www.w3.org/2000/svg'
const eventName = /^on[A-Za-z]/
let openBatches = 0

// Inserting a DocumentFragment transfers its ranges, not the fragment.
// Resolve each range from its own marker. A private batch, in contrast,
// still needs the destination parent for element and namespace creation.
function rangeParent(parent, end) {
  if (!end || parent.nodeType !== 11) return parent
  const actual = end.parentNode
  return !actual || (openBatches && batches.get(actual)?.parent === parent) ? parent : actual
}

function insertionParent(parent, end) {
  if (!openBatches || !end) return parent
  const actual = end.parentNode
  return actual !== parent && batches.get(actual)?.parent === parent ? actual : parent
}

function insert(parent, end, node) {
  const host = insertionParent(parent, end)
  if (host !== parent) flushTemplateRoots(batches.get(host))
  host.insertBefore(node, end)
}

function append(owner, parent, end, node) {
  insert(parent, end, node)
  ;(owner.domNodes ??= []).push(node)
  return node
}

function anchor(owner, parent, end) {
  return append(owner, parent, end, parent.ownerDocument.createTextNode(''))
}

function release(owner, batch?: ChildNode[][]) {
  if (!owner.active) return
  let owned: ChildNode[] | undefined = owner.domNodes
  owner.domNodes = undefined
  let failure
  try {
    // A leaf already has its complete set of nodes.
    releaseScope(owner, !owner.children.size && !owner.textRows && !owner.snapshots ? undefined : instance => {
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
      if (instance.snapshots) {
        for (const row of instance.snapshots.values()) {
          if (!row.scope && row.domNodes) (owned ??= []).push(...row.domNodes)
        }
        instance.snapshots = undefined
      }
    })
  } catch (error) {
    failure = { error }
  }
  if (owned?.length) {
    if (batch) batch.push(owned)
    else {
      try { removeOwned(owned) } catch (error) { failure ??= { error } }
    }
  }
  if (failure) throw failure.error
}

function removeOwned(owned: ChildNode[]) {
  // Compact only at removal time. An earlier sibling's disconnection
  // can move a descendant after the bulk ownership check has failed.
  let last = 0
  for (let i = 1; i < owned.length; i++) {
    if (!owned[last].contains(owned[i])) owned[++last] = owned[i]
  }
  if (!last) return owned[0].parentNode && owned[0].remove()
  owned.length = last + 1
  // Portals, multiple roots and descendants moved outside the row.
  const nodes = new Set<Node>(owned)
  let failure
  for (const node of nodes) {
    let parent = node.parentNode
    if (!parent) continue
    while (parent && !nodes.has(parent)) parent = parent.parentNode
    if (parent) continue
    try { (node as ChildNode).remove() } catch (error) { failure ??= { error } }
  }
  if (failure) throw failure.error
}

function sourceKeys(source): string[] {
  return source[propOrder] ?? Object.keys(source)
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
      for (const key of sourceKeys(source)) {
        // The last occurrence determines precedence against other spellings
        // of the same DOM target. Component props still expose both names.
        if (hasOwn(next, key)) delete next[key]
        next[key] = source
      }
    }
    return next
  }
  function publish(next) {
    if (next === byName) return false
    for (const key of Object.keys(next)) {
      if (!hasOwn(view, key)) Object.defineProperty(view, key, {
        configurable: true, enumerable: true, get: () => byName[key]?.[key],
      })
    }
    for (const key of Object.keys(view)) if (!hasOwn(next, key)) delete view[key]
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
    [propOrder]: { get: () => Object.keys(byName) },
    [refreshProps]: { value: () => publish(read()) },
    [propSource]: { value: name => byName[name]?.[propSource]?.(name) ?? byName[name] },
  })
  return view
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
  const keys = previous && Object.keys(previous)
  let replay = false
  if (keys) for (const name of keys) {
    if (!style || !hasOwn(style, name)) {
      set(name, null)
      replay = true
    }
  }
  if (!style) return
  // Let the inline CSSOM resolve overlaps instead of maintaining a list of
  // shorthands. A changed declaration can invalidate later unchanged ones.
  // A removal may also reveal an earlier declaration, so start at the front.
  let index = 0
  for (const [name, value] of Object.entries(style)) {
    if (!keys || keys[index++] !== name || !Object.is(previous[name], value)) {
      set(name, value)
      replay = true
    } else if (replay) {
      const current = name.includes('-') ? css.getPropertyValue(name) : css[name]
      if (current !== String(value ?? '')) set(name, value)
    }
  }
}

function svgName(name) {
  const qualified = /^(xlink|xml)(?::(.+)|([A-Z].*))$/.exec(name)
  if (qualified) return qualified[1] + ':' + (qualified[2] ?? qualified[3].toLowerCase())
  // Only presentation attributes use these aliases. SVG also has many native
  // mixed-case names (viewBox, gradientUnits) which must stay case-sensitive.
  if (/^(accentHeight|alignmentBaseline|arabicForm|baselineShift|capHeight|clipPath|clipRule|colorInterpolation(Filters)?|colorProfile|colorRendering|dominantBaseline|enableBackground|fillOpacity|fillRule|floodColor|floodOpacity|font(Family|Size(Adjust)?|Stretch|Style|Variant|Weight)|glyph(Name|OrientationHorizontal|OrientationVertical)|horiz(AdvX|OriginX)|imageRendering|letterSpacing|lightingColor|marker(End|Mid|Start)|overline(Position|Thickness)|paintOrder|panose1|pointerEvents|renderingIntent|shapeRendering|stop(Color|Opacity)|strikethrough(Position|Thickness)|stroke(Dasharray|Dashoffset|Linecap|Linejoin|Miterlimit|Opacity|Width)|text(Anchor|Decoration|Rendering)|transformOrigin|underline(Position|Thickness)|unicode(Bidi|Range)|unitsPerEm|v(Alphabetic|Hanging|Ideographic|Mathematical)|vectorEffect|vert(AdvY|OriginX|OriginY)|wordSpacing|writingMode|xHeight)$/.test(name)) {
    name = name.replace(/[A-Z1]/g, letter => '-' + letter.toLowerCase())
  }
  return name
}

function svgAttribute(node, name, value) {
  name = svgName(name)
  if (/^(xml|xlink):/.test(name)) {
    const ns = name.startsWith('xml:') ? 'http://www.w3.org/XML/1998/namespace' : 'http://www.w3.org/1999/xlink'
    if (value == null) node.removeAttributeNS(ns, name.slice(name.indexOf(':') + 1))
    else node.setAttributeNS(ns, name, String(value))
    return
  }
  if (value == null) node.removeAttribute(name)
  else node.setAttribute(name, String(value))
}

// A select's options may belong to independently scheduled descendants.
// Capture the latest value in the normal binding, then reconcile with the
// final option set without evaluating the binding a second time.
function applySelection(node, value, defaults = false) {
  const values = Array.isArray(value) ? value : [value]
  if (!defaults && !node.multiple) {
    if (!values.length) { node.selectedIndex = -1; return }
    const next = String(values[0])
    if (node.value !== next || node.selectedIndex < 0) node.value = next
    return
  }
  const selected = new Set(values.map(String))
  for (const option of node.options) {
    const next = selected.has(option.value)
    if (next && !node.multiple) selected.clear()
    // Form reset reads the selected attribute, not the live selected flag.
    if (defaults) writeHtml(option, 'selected', next)
    if (option.selected !== next) option.selected = next
  }
}

type Control = { composing?: boolean; value?: unknown; cancel?: Cleanup }
function controlSelection(owner, node, value, state: Control = {}) {
  if (!hasOwn(state, 'value')) addCleanup(owner, () => state.cancel?.())
  state.value = value
  if (value == null) {
    state.cancel?.()
    state.cancel = undefined
  } else if (!state.cancel) {
    const settle = () => applySelection(node, state.value)
    settle()
    state.cancel = afterChildren(owner, settle)
  }
}

function attribute(node, name, value, previous?: unknown) {
  if (name === 'className') {
    if (typeof value === 'string') { node.setAttribute('class', value); return }
    name = 'class'
  }
  if (name === 'htmlFor') name = 'for'
  if (name === 'style') return applyStyle(node, value, previous)
  if (node.namespaceURI === svg) return svgAttribute(node, name, value)
  if (name === 'value' && node.localName === 'option') {
    // Without an attribute the value tracks the option's text.
    if (value == null) node.removeAttribute('value')
    else if (node.getAttribute('value') !== String(value)) node.setAttribute('value', String(value))
    return
  }
  if (/^(checked|defaultChecked|defaultValue|disabled|hidden|indeterminate|multiple|muted|open|readOnly|required|selected|value)$/.test(name) && name in node) {
    writeProperty(node, name, value)
  } else writeHtml(node, name, value)
}

function writeProperty(node, name, value) {
  const current = node[name]
  const next = typeof current === 'string' ? String(value ?? '') : value ?? (typeof current === 'boolean' ? false : '')
  if (Object.is(current, next)) return
  if (name === 'value' && node.selectionStart != null && node.getRootNode().activeElement === node) {
    const { selectionStart, selectionEnd, selectionDirection } = node
    node.value = next
    node.setSelectionRange(selectionStart, selectionEnd, selectionDirection)
  } else node[name] = next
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
  if (typeof value === 'boolean' && !/^(?:aria-|data-|contenteditable$|draggable$|spellcheck$)/i.test(name)) {
    value = value ? '' : null
  }
  if (value == null) node.removeAttribute(name)
  else node.setAttribute(name, String(value))
}

function eventTarget(name) {
  const capture = name.endsWith('Capture') && !name.endsWith('PointerCapture')
  const type = name.slice(2, capture ? -7 : undefined).toLowerCase()
  return { event: type === 'doubleclick' ? 'dblclick' : type, capture }
}

function listen(node, name, value) {
  if (value == null) return
  if (typeof value !== 'function') throw new TypeError(name + ' requires a function')
  if (name === 'onClick') {
    node.addEventListener('click', value, false)
    return () => node.removeEventListener('click', value, false)
  }
  const { event, capture } = eventTarget(name)
  node.addEventListener(event, value, capture)
  return () => node.removeEventListener(event, value, capture)
}

function attach(node, name, value, owner: Root, previous?: unknown, input?: Control) {
  if (name === 'ref') {
    if (!value) return
    const batch = openBatches && batches.get(node.getRootNode())
    if (!batch) return attachRef(node, value, owner)
    let cancelled = false
    let detach
    ;(batch.refs ??= []).push(() => {
      if (cancelled) return
      detach = attachRef(node, value, owner)
      if (cancelled) detach()
    })
    return () => { cancelled = true; detach?.() }
  }
  if (eventName.test(name)) return listen(node, name, value)
  if (node.localName === 'select' && node.namespaceURI === html) {
    if (name === 'value') return controlSelection(owner, node, value, input)
    if (name === 'defaultValue') {
      if (value != null) applySelection(node, value, true)
      return
    }
  }
  if (input) return writeField(node, name, value, owner, previous, input)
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

function simpleTarget(name: string) {
  if (eventName.test(name)) {
    const { event, capture } = eventTarget(name)
    return 'on' + event + (capture ? 'Capture' : '')
  }
  return name === 'className' ? 'class' : name === 'htmlFor' ? 'for' : name
}

function attributeTarget(node, name: string) {
  const target = simpleTarget(name)
  if (eventName.test(name)) return target
  return node.namespaceURI === svg ? svgName(target) : target.toLowerCase()
}

// Choose sources before reading any of them, including descriptor getters.
// Keep the surviving attributes in their original application order.
function winningKeys(names: string[], target: (name: string) => string) {
  if (names.length < 2) return names
  if (names.length === 2) return target(names[0]) === target(names[1]) ? names.slice(1) : names
  const seen = new Set<string>()
  let start = names.length
  for (let i = names.length - 1; i >= 0; i--) {
    const key = target(names[i])
    if (seen.has(key)) continue
    seen.add(key)
    names[--start] = names[i]
  }
  return start ? names.slice(start) : names
}

function attributeKeys(node, source) {
  const names = winningKeys(sourceKeys(source), name => attributeTarget(node, name))
  // Select values need the final multiple flag. Refs observe the result.
  if (names.length > 1 && node.localName === 'select') {
    const rank = name => name === 'ref' ? 3 : name === 'value' ? 2 : name === 'defaultValue' ? 1 : 0
    names.sort((a, b) => rank(a) - rank(b))
  }
  return names
}

function writeField(node, name, value, _owner?, _previous?, input?) {
  if (input) {
    if (input.composing === undefined) watchComposition(node, input)
    if (input.composing) return
  }
  if (node.namespaceURI !== svg && name in node) writeProperty(node, name, value)
  else simpleAttribute(node, name, value)
}

function watchComposition(node, input) {
  const { owner, active, row, props } = input
  input.composing = false
  const track = event => {
    input.composing = event.type === 'compositionstart'
    if (input.composing) return
    // Let the native compositionend and input handlers see the draft first.
    enqueueMicrotask(() => {
      if (owner.active && !input.composing && active.has('value')) {
        writeField(node, 'value', readAttribute(row?.props ?? props, 'value'))
      }
    })
  }
  for (const name of ['compositionstart', 'compositionend']) {
    node.addEventListener(name, track, true)
    addCleanup(owner, () => node.removeEventListener(name, track, true))
  }
}

function liveAttributes(owner, node, props, row, write) {
  const active = new Map()
  let input, registered
  function update(name, next, target) {
    const before = active.get(target)
    const same = before && Object.is(before.value, next)
    // Controlled fields can drift even with an unchanged application value.
    if (same && name !== 'value' && name !== 'checked') return
    if (before?.detach) {
      // A failed detach or replacement must not leave a cached connection.
      active.delete(target)
      before.detach()
      if (!owner.active) return
    }
    const apply = row?.write ?? write
    const control = name !== 'value' ? undefined
      : node.localName === 'select' && node.namespaceURI === html ? input ??= {}
      : node.localName === 'input' || node.localName === 'textarea' ? input ??= { owner, active, row, props }
      : undefined
    const detach = apply(node, name, next, owner, before?.value, control)
    // A ref can dispose its scope before its cleanup has been registered.
    if (!owner.active) { detach?.(); return }
    if (!same) active.set(target, { value: next, detach })
    // A data-only host has no external resources to visit during disposal.
    if (detach && !registered) {
      registered = true
      addCleanup(owner, () => {
        let failure
        for (const item of active.values()) {
          try { item.detach?.() } catch (error) { failure ??= { error } }
        }
        if (failure) throw failure.error
      })
    }
  }
  function watch(name, target = name) {
    return observe(owner, () => {
      row?.track(name)
      const source = row?.props ?? props
      return !row || hasOwn(source, name) ? readAttribute(source, name) : undefined
    }, value => update(name, value, target), name === 'value' || name === 'checked')
  }
  return {
    watch, update, active,
    remove(name, target) { update(name, undefined, target); active.delete(target) },
  }
}

function plainTargets(props, targets: Map<string, string>, active?: ActiveAttributes) {
  for (const [target, name] of targets) {
    if (name === 'value' || name === 'checked' || name === 'ref') return false
    const field = Object.getOwnPropertyDescriptor(props, name)
    if (!field || field.get || isReader(name, field.value)) return false
    if (active && !Object.is(active.get(target)?.value, field.value)) return false
  }
  return true
}

function attributes(owner, node, props, write, row?: LiveRow, connectStyle?: () => void) {
  if (!owner.active) return
  if (row) row.write = write
  let live = row || connectStyle ? liveAttributes(owner, node, props, row, write) : undefined
  if (connectStyle) {
    // CSP checks the sheet as soon as the style enters its document.
    // Consume the nonce once, then mount the contents before attaching refs.
    live.watch('nonce')
    connectStyle()
  }
  if (row) {
    let watches, previous
    let mounting = true
    observe(owner, () => {
      row.keys()
      return row.names
    }, names => {
      if (names !== previous) {
        const next = new Map()
        for (const name of attributeKeys(node, row.props)) {
          if (name !== 'children' && name !== 'key' && !(connectStyle && name === 'nonce'))
            next.set(attributeTarget(node, name), name)
        }
        // The attachment belongs to the target, even if the source changes.
        if (row.targets) for (const [target, name] of row.targets) {
          if (next.get(target) === name) continue
          const old = watches?.get(target)
          if (old) { stopObserving(old); watches.delete(target) }
          if (!next.has(target)) live.remove(name, target)
          if (!owner.active) return
        }
        previous = names
        row.targets = next
      }
      const targets = row.targets
      // Compare committed values rather than props identity. A retained
      // factory may receive the same object with changed fields.
      if (!watches) {
        if (!connectStyle && node.localName !== 'select' && plainTargets(row.props, targets)) {
          row.direct = live.active
          for (const [target, name] of targets) {
            live.update(name, row.props[name], target)
            if (!owner.active) return
          }
          return
        }
        row.direct = undefined
        watches = new Map()
      }
      // A new ref runs synchronously. Validate earlier retained fields first,
      // so it sees this publication even when their jobs are still queued.
      for (const [target, name] of targets) {
        if (!owner.active) return
        if (name === 'defaultValue' && node.localName === 'select') {
          if (mounting) write(node, name, readAttribute(row.props, name), owner)
          continue
        }
        const old = watches.get(target)
        if (!old) watches.set(target, live.watch(name, target))
        else if (targets.get('ref') === 'ref' && !watches.has('ref')) runJob(old, false)
      }
    })
    mounting = false
    return
  }
  for (const name of attributeKeys(node, props)) {
    if (!owner.active) return
    if (name === 'children' || name === 'key' || (connectStyle && name === 'nonce')) continue
    if (name === 'defaultValue' && node.localName === 'select') {
      write(node, name, readAttribute(props, name), owner)
      continue
    }
    if (!Object.getOwnPropertyDescriptor(props, name)?.get) {
      const value = props[name]
      if (!isReader(name, value)) {
        const detach = write(node, name, value, owner)
        if (!owner.active) { detach?.(); return }
        addCleanup(owner, detach)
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
        write(node, name, value, owner)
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
    declare scope: Root
    declare write?: LiveRow['write']
    declare names: string[]
    declare direct?: ActiveAttributes
    declare targets?: Map<string, string>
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
      if (name === propOrder) { this.keys(); return this.names.slice() }
      if (typeof name === 'string') {
        if (!this.view) {
          this.track(name)
          if (!this.names.includes(name)) return undefined
          const value = this.props[name] as (() => unknown) | undefined
          return name !== 'children' && value?.[binding] ? value() : value
        }
        if (!hasOwn(target, name)) this.track(name)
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
      const names = sourceKeys(this.props)
      const keys = this.names
      let different = names.length !== keys.length
      for (let index = 0; !different && index < names.length; index++) different = names[index] !== keys[index]
      if (different) {
        const view = this.view
        if (view) {
          for (const name of Object.keys(view)) if (!hasOwn(this.props, name)) delete view[name]
          for (const name of names) {
            if (!hasOwn(view, name)) defineProp(view, name, this)
          }
        }
        this.names = names
      }
      if (this.keySource && (different || (this.direct && !plainTargets(this.props, this.targets, this.direct)))) {
        this.keySource.version++
        publish(this.keySource, true)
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
      if (this.spread && typeof this.type === 'function') this.spread.prepare = true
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
  row.names = sourceKeys(row.props)
  row.connectSpread()
}

function createElement(parent, type) {
  if (typeof type !== 'string') throw new TypeError('Expected a DOM tag or function component')
  const doc = parent.ownerDocument
  return type === 'svg' || (parent.namespaceURI === svg && parent.localName !== 'foreignObject')
    ? doc.createElementNS(svg, type) : doc.createElement(type)
}

// In a retained host, ordinary JSX may describe the same fixed children
// that a compiled template would clone. Give those positions private
// identities, distinct from every caller key. Mixed lists and components
// keep their own branch semantics.
function hostChildren(row: LiveRow, retained: boolean) {
  let positions: symbol[] | undefined
  const host = child => child?.[factory] === true && typeof child.type === 'string' && child.withKey
  return () => {
    row.track('children')
    const next = row.props.children
    if (!retained || !next) return next
    if (Array.isArray(next)) {
      for (const item of next) if (!host(item)) return next
      positions ??= []
      positions.length = next.length
      return next.map((item, index) => item.withKey(positions[index] ??= Symbol()))
    }
    const withKey = host(next)
    if (!withKey) return next
    positions ??= []
    return withKey(positions[0] ??= Symbol())
  }
}

function element(owner, parent, end, type, props, row?: LiveRow, node = createElement(parent, type), retained = false) {
  append(owner, parent, end, node)
  return elementChildren(owner, node, type, props, row, retained)
}

function elementChildren(owner, node, type, props, row, retained) {
  // HTML void elements must not receive even an empty dynamic marker.
  if (/^(area|base|br|col|embed|hr|img|input|link|meta|source|track|wbr)$/i.test(type) && node.namespaceURI !== svg) return node
  if (row) dynamic(owner, node, null, hostChildren(row, retained))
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
    if (singleHostBranch(children)) props.children = jsx(children[0], unpackHostProps(children, slots))
    else props.children = children.map(child => jsx(child[0], unpackHostProps(child, slots)))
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

function isTextPrimitive(value: unknown): value is string | number | bigint {
  return typeof value === 'string' || typeof value === 'number' || typeof value === 'bigint'
}

function bindTemplateValue(owner, node, marker, child) {
  if (typeof child === 'function' && !child[factory]) {
    owner.domNodes.push(marker)
    dynamic(owner, node, null, child, marker)
  } else if (isTextPrimitive(child)) {
    owner.domNodes.push(marker)
    marker.data = String(child)
  } else {
    node.removeChild(marker)
    render(owner, node, null, child)
  }
}

function templateAttribute(node, name, value) {
  if (name === 'defaultValue' && name in node) {
    const next = String(value ?? '')
    if (node[name] !== next) node[name] = next
  } else simpleAttribute(node, name, value)
}

function bindTemplateAttribute(owner, node, slots, key, name) {
  const before = name === 'className' ? '' : absentProp
  if (!Object.getOwnPropertyDescriptor(slots, key)?.get && !isReader(name, slots[key])) {
    if (slots[key] !== before) templateAttribute(node, name, slots[key])
    return
  }
  observeTemplateAttribute(owner, node, name, before, () => readAttribute(slots, key))
}

function observeTemplateAttribute(owner, node, name, before, read) {
  observe(owner, read, next => {
    if (Object.is(before, next)) return
    templateAttribute(node, name, next)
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
    if (eventName.test(name)) addCleanup(owner, listen(node, name, slots[key]))
    else bindTemplateAttribute(owner, node, slots, key, name)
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

// Bound the retained skeletons to one group per document. A heterogeneous
// batch waits for a repeated template before replacing the cached group.
function templateGroup(document, template, repeated) {
  let seed = templateGroupSeeds.get(document)
  if (seed?.template !== template) {
    if (!repeated) return
    const fragment = document.createDocumentFragment()
    // Clone only detached, unbound structure. The first copy seeds one
    // root and each subsequent fragment copy doubles the number of roots.
    for (let size = 1; size <= templateGroupSize; size *= 2) {
      fragment.appendChild((size === 1 ? template.node : fragment).cloneNode(true))
    }
    seed = { template, fragment }
    templateGroupSeeds.set(document, seed)
  }
  return seed.fragment
}

function takeTemplateRoot(document, batch, template) {
  let group = batch.group
  if (group?.template !== template || !group.next) {
    finishTemplateGroup(batch)
    if (batch.rowsLeft < templateGroupSize) return
    const seed = templateGroup(document, template, batch.lastTemplate === template)
    if (!seed) {
      batch.lastTemplate = template
      return
    }
    const fragment = seed.cloneNode(true)
    group = batch.group = { template, fragment, next: fragment.firstElementChild }
    batches.set(fragment, batch)
    ;(batch.roots ??= []).push(fragment)
  }
  const node = group.next
  group.next = node.nextElementSibling
  return node
}

// Both staging paths clone the same inert HTML skeleton. Bound rows and
// their slot values never enter the document's bounded cache.
function htmlTemplate(parent, spec) {
  const document = parent.ownerDocument
  let templates = hostTemplates.get(document)
  if (!templates) hostTemplates.set(document, templates = new Map())
  let template = templates.get(spec)
  if (!template) {
    template = makeHostTemplate(parent, spec)
    if (templates.size === 64) templates.delete(templates.keys().next().value)
    templates.set(spec, template)
  }
  return template
}

function mountHostTemplate(owner, parent, end, slots, spec) {
  const host = insertionParent(parent, end)
  const document = parent.ownerDocument
  // Only detached HTML batches share a cached skeleton. Everywhere else
  // instantiate in the actual namespace and bind once, without first
  // reconstructing JSX factories for each descendant.
  const staged = openBatches && parent.namespaceURI === html && (host !== parent || !parent.isConnected)
  const template = staged ? htmlTemplate(parent, spec) : makeHostTemplate(parent, spec)
  const batch = staged && host !== parent && batches.get(host)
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
  const node = append(owner, parent, end, staged ? template.node.cloneNode(true) : template.node)
  bindHostTemplate(owner, node, slots, template)
  return node
}

function component(owner, parent, end, type, props) {
  const child = scope(owner)
  return inside(child, () => render(child, parent, end, type(props)))
}

// Each compiler site owns one immutable shape. Only the slots belong to the instance.
export function jsxTemplate(spec: HostBranch, slots, dataOnly = false) {
  const type = spec[0]
  const child = (owner, parent, end) => mountHostTemplate(owner, parent, end, slots, spec)
  child[factory] = true
  child.type = type
  child.props = slots
  child[templateSpec] = spec
  child.dataOnly = dataOnly
  return child
}

// A text cell always represents a single string, even when empty. Other
// readers can change the shape of a subtree and need the live template path.
const textSource = Symbol()
export function createTextCell(initial: string) {
  const read = signalReader(String(initial))
  const text = read as typeof read & TextCell
  const source = text[textSource] = text[cell]
  text.set = value => { writeSignal(source, String(value)) }
  return text
}

// Fixed text and attribute slots keep the original nodes and native listeners.
const snapshotPlans = new WeakMap()
function snapshotPlan(spec) {
  let plan = snapshotPlans.get(spec)
  if (plan) return plan
  plan = { steps: [], values: [], events: [], supported: true }
  // The template always contains the same element/text nodes. A nonnegative
  // step takes a first child, a complemented index takes the next sibling.
  function visit([, attrs, children]: HostBranch, index: number) {
    for (let i = 0; i < attrs.length; i += 2) {
      if (typeof attrs[i + 1] !== 'number') continue
      const field = 's' + attrs[i + 1]
      // Text slots have no attribute name. Both use the same node index.
      const name = attrs[i] as string
      if (!eventName.test(name)) plan.values.push(field, index, name)
      else {
        plan.events.push(field, index)
        if (name !== 'onClick') plan.supported = false
      }
    }
    if (typeof children === 'number') {
      if (children) plan.values.push('s' + children, plan.steps.push(index), undefined)
    } else if (children) {
      let step = index
      for (const branch of singleHostBranch(children) ? [children] : children) {
        const position = plan.steps.push(step)
        visit(branch, position)
        step = ~position
      }
    }
  }
  visit(spec, 0)
  snapshotPlans.set(spec, plan)
  return plan
}

function snapshotSlots(plan, { props: slots, dataOnly }) {
  if (!plan.supported) return false
  for (let i = 0; i < plan.values.length; i += 3) {
    const key = plan.values[i]
    // Only the compiler can prove the slots were emitted without getters.
    // The values themselves may still need the live template path.
    if (!dataOnly) {
      const field = Object.getOwnPropertyDescriptor(slots, key)
      if (!field || field.get) return false
    }
    const value = slots[key]
    if (typeof value === 'function') {
      if (plan.values[i + 2] || !value[textSource]) return false
    } else if (!emptyChild(value) && !isTextPrimitive(value)) return false
  }
  return true
}

function emptyChild(value) { return value == null || typeof value === 'boolean' }

function writeCellText() {
  if (!this.active) return
  const value = this.source.value
  if (this.last !== value) this.target.data = this.last = value
}

function bindCellText(owner, row, target, read) {
  const previous = row.texts
  row.texts = observeDirect(owner, read[textSource], target, writeCellText)
  owner.textBindings = (owner.textBindings ?? 0) + 1
  row.texts.nextText = previous
  row.texts.run()
}

function detachCellText(row, target?) {
  let previous
  for (let job = row.texts; job; job = job.nextText) {
    if (!target || job.target === target) {
      job.root.textBindings--
      job.dispose()
      if (previous) previous.nextText = job.nextText
      else row.texts = job.nextText
      if (target) return
    } else previous = job
  }
}

function bindSnapshot(row, owner, node) {
  const { steps } = row.plan
  const nodes = row.domNodes = new Array(steps.length + 1)
  row.start = row.end = nodes[0] = node
  for (let i = 0; i < steps.length; i++) {
    const step = steps[i]
    nodes[i + 1] = step < 0 ? nodes[~step].nextSibling : nodes[step].firstChild
  }
  writeSnapshot(row, owner)
  if (row.plan.events.length) owner.clicks(row.start, row.key)
}

function writeSnapshot(row, owner, before?) {
  const fields = row.plan.values
  const nodes = row.domNodes
  for (let i = 0; i < fields.length; i += 3) {
    const field = fields[i]
    const value = row.props[field]
    const node = nodes[fields[i + 1]]
    const name = fields[i + 2]
    if (before) {
      if (Object.is(before[field], value)) continue
      if (typeof before[field] === 'function') detachCellText(row, node)
    }
    if (typeof value === 'function') bindCellText(owner, row, node, value)
    else if (!name) node.data = emptyChild(value) ? '' : String(value)
    else if (before || value !== '' || name !== 'className') templateAttribute(node, name, value)
  }
}

function rowReader(row, field) {
  return () => { row.track(field); return readAttribute(row.props, field) }
}

function rowListener(row, field) {
  return function (event) { return row.props[field]?.call(this, event) }
}

function activateSnapshot(owner, row) {
  const fields = row.plan.events
  row.scope = scope(owner)
  row.scope.domNodes = row.domNodes
  for (let i = 0; i < fields.length; i += 2) {
    addCleanup(row.scope, listen(row.domNodes[fields[i + 1]], 'onClick', rowListener(row, fields[i])))
  }
}

// The compiler shape owns the nodes. A slot that outgrows its direct
// binding changes how we observe the row, never the identity of that row.
// Attach the existing slots first, then publish the new props through the
// same subscriptions as a row that started live.
function promoteSnapshot(owner, row) {
  // A live subtree may also own nodes outside the observed container.
  if (owner.exclusive) loseGroup(owner)
  if (!row.scope) activateSnapshot(owner, row)
  if (row.texts) detachCellText(row)
  // Start with committed text, not a detached cell's pending write. A
  // retained cell will subscribe again when the new props are published.
  const live = fixedRow({}, row.type)
  live.scope = row.scope
  const fields = row.plan.values
  for (let i = 0; i < fields.length; i += 3) {
    const field = fields[i]
    const node = row.domNodes[fields[i + 1]]
    const name = fields[i + 2]
    const read = rowReader(live, field)
    const initial = live.props[field] = name ? row.props[field] : node.data
    if (name) observeTemplateAttribute(row.scope, node, name, initial, read)
    else dynamic(row.scope, node.parentNode, null, read, node, initial)
  }
  row.refresh = (owner, item) => {
    row.props = item.props
    live.refresh(owner, item)
  }
}

function refreshSnapshot(owner, item) {
  // An aligned data-only patch can arrive directly as a JSX descriptor.
  if (!item.plan && !item[templateSpec]) {
    promoteSnapshot(owner, this)
    return this.refresh(owner, item)
  }
  const before = this.props
  if (before === item.props) return
  this.props = item.props
  writeSnapshot(this, owner, before)
}

// A deletion has just the outgoing half of a move. Counts alone would
// also accept a foreign replacement or an escaped descendant.
function rootEdit(parent, node, out: MutationRecord, into?: MutationRecord) {
  return out.target === parent && !out.addedNodes.length
    && out.removedNodes.length === 1 && out.removedNodes[0] === node
    && (!into || into.target === parent && !into.removedNodes.length
      && into.addedNodes.length === 1 && into.addedNodes[0] === node)
}

function loseGroup(owner) {
  owner.exclusive = undefined
  owner.groupObserver.disconnect()
}

// One observer certifies that the exclusive group still owns the entire
// container. A moved descendant invalidates it even before async delivery.
function watchSnapshots(owner, parent) {
  if (!owner.groupObserver) {
    const observer = owner.groupObserver = new MutationObserver(() => loseGroup(owner))
    addCleanup(owner, () => observer.disconnect())
  }
  owner.exclusive = parent
  owner.groupObserver.observe(parent, { childList: true, subtree: true })
}

function takeSnapshots(owner, parent, rows) {
  if (owner.exclusive !== parent || owner.snapshots !== rows || owner.children.size) return false
  const untouched = !owner.groupObserver.takeRecords().length
  loseGroup(owner)
  return untouched
}

function detachGroupText(owner, rows) {
  if (!owner.textBindings) return
  for (const row of rows.values()) if (row.texts) detachCellText(row)
}

function releaseSnapshots(owner, parent, end, rows, roots = []) {
  parent.replaceChildren(...roots, end)
  if (roots.length) {
    // Replacement has already subscribed the incoming rows on this scope.
    detachGroupText(owner, rows)
  } else if (owner.textBindings) {
    // On an exclusive clear this list's direct observers all belong to the
    // outgoing rows. Disposal unlinks each job, so save its successor first.
    let job = owner.observers
    while (job && owner.textBindings) {
      const next = job.nextObserver
      if (job.fixedSource) {
        job.dispose()
        owner.textBindings--
      }
      job = next
    }
  }
  rows.clear()
}

// The batch has one fixed template and no hooks, refs or dynamic subtrees.
// Clone it in groups and insert the fragments directly at the list marker.
function cloneSnapshots(owner, parent, list, start, stop, pool?: { left: number; node?: Node }) {
  const first = list[start]
  const document = parent.ownerDocument
  const template = htmlTemplate(parent, first.type)
  const roots = []
  let node = pool?.node, whole, seed
  for (let i = start; i < stop; i++) {
    if (!node) {
      whole = stop - i >= templateGroupSize
      // Whole groups transfer directly. Split only a warm, detached copy
      // when enough new rows remain across this and subsequent gaps.
      const batch = (whole || pool && pool.left >= templateGroupSize) && (seed ??= templateGroup(document, template, whole))
      const root = (batch || template.node).cloneNode(true)
      if (whole) roots.push(root)
      node = batch ? root.firstChild : root
    }
    if (pool) pool.left--
    if (!whole) roots.push(node)
    const row = list[i]
    row.index = i
    bindSnapshot(row, owner, node)
    node = node.nextSibling
  }
  if (pool) pool.node = node
  return roots
}

function mountGroup(owner, parent, end, list, previous, index) {
  // A failed clone or insertion must release any direct text subscriptions.
  try {
    const roots = cloneSnapshots(owner, parent, list, 0, list.length)
    const replace = previous.size && takeSnapshots(owner, parent, previous)
    if (!replace && previous.size) releaseRows(owner, parent, end, previous, takeSnapshots)
    if (!owner.active) return index
    const exclusive = replace || parent.firstChild === end && parent.lastChild === end
    if (replace) releaseSnapshots(owner, parent, end, previous, roots)
    else end.before(...roots)
    if (exclusive && list.length >= templateGroupSize && typeof MutationObserver === 'function'
      && typeof parent.replaceChildren === 'function') watchSnapshots(owner, parent)
    return index
  } catch (error) {
    detachGroupText(owner, index)
    throw error
  }
}

// Keep live bindings on the normal scope path. A template's slot names are
// fixed, so the same per-field subscriptions as a fixed component suffice.
function liveTemplate(view, key, plan, spec) {
  const item = (owner, parent, end, row) => {
    const slots = fixedView(view.props, row)
    for (let i = 0; i < plan.values.length; i += 3) {
      if (plan.values[i + 2]) continue
      const field = plan.values[i]
      Object.defineProperty(slots, field, { value: rowReader(row, field) })
    }
    for (let i = 0; i < plan.events.length; i += 2) {
      const field = plan.events[i]
      Object.defineProperty(slots, field, { value: rowListener(row, field) })
    }
    return mountHostTemplate(owner, parent, end, slots, spec)
  }
  item.type = spec
  item.key = key
  item.props = view.props
  item.createRow = fixedRow
  return item
}

export function checkListKey(id: unknown): asserts id is Key {
  if (!isTextPrimitive(id)) throw new TypeError('Expected a list key')
}

// Use the row Map's SameValueZero comparison for selection, including NaN.
function sameKey(a, b) { return a === b || (a !== a && b !== b) }

// Prove one deletion from the committed order before changing any index.
// Live rows may need a fallback refresh even for identical props.
function removeSnapshot(owner, rows, views, records, items) {
  // Check the rows directly. A deletion does not need a key lookup for
  // every surviving record just to verify the template kind.
  for (const row of rows.values()) if (row.refresh !== refreshSnapshot) return false
  let skip = items.length
  for (let i = 0; i < items.length; i++) {
    const item = items[i]
    if (i < skip && !Object.is(records[i], item)) skip = i
    if (i >= skip && !Object.is(records[i + 1], item)) return false
  }
  const id = views[skip].key
  const row = rows.get(id)
  // Publish the surviving order before detaching a listener can throw.
  rows.delete(id)
  views.splice(skip, 1)
  for (let i = skip; i < views.length; i++) rows.get(views[i].key).index = i
  releaseRow(owner, row)
  if (owner.exclusive) snapshotGroups.checkMoves(owner, row)
  return true
}

export function keyed(read, { key, render, selected = () => undefined }) {
  const mountList = (parentOwner, parent, end) => {
    const owner: Root & { snapshots?: Pick<Map<Key, unknown>, 'values'>; snapshotGroups?: typeof snapshotGroups; clicks?: typeof clicks } = scope(parentOwner)
    owner.snapshotGroups = snapshotGroups
    owner.clicks = clicks
    const marker = anchor(owner, parent, end)
    const htmlParent = parent.namespaceURI === html
    let rows = new Map()
    let views = []
    let records = [], previousSelection
    const source = read[cell]
    const swap = source?.swap
    let committedVersion
    let clickKey
    // A mounted list has a fixed namespace. Remember only the latest
    // compiler shape, never the row's values or eligibility for snapshots.
    let lastSpec, plan
    function keyedView(view, id) {
      if (!view?.[factory] || !view.props || view.key != null) throw new TypeError('Expected a JSX view without a key')
      const spec = view[templateSpec]
      if (!spec) return view.withKey(id)
      if (spec !== lastSpec) {
        plan = snapshotPlan(spec)
        lastSpec = spec
      }
      if (!htmlParent || !snapshotSlots(plan, view)) return liveTemplate(view, id, plan, spec)
      // Both mounting paths promote this private descriptor in place.
      // Mounting operations and delegated clicks belong to the list.
      // Reserve the fields filled during binding so mounted rows need no
      // extra property storage. Unmounted descriptors own no DOM or jobs.
      return {
        type: spec, key: id, props: view.props, plan, refresh: refreshSnapshot,
        index: -1, start: null, end: null, domNodes: null, texts: null,
      }
    }
    function clicks(node, id) {
      if (!clickKey) {
        clickKey = Symbol()
        parent.addEventListener('click', capture, true)
        addCleanup(owner, () => parent.removeEventListener('click', capture, true))
      }
      node[clickKey] = id
    }
    // A list-private symbol stores the scalar key, never a callback or row.
    // Check identity too: a removed node can reappear after its key is reused.
    function capture(event) {
      let node = event.target
      while (node && node.parentNode !== parent) node = node.parentNode
      if (!node || node[clickKey] == null) return
      const row = rows.get(node[clickKey])
      if (!owner.active || row?.start !== node || row.scope) return
      activateSnapshot(owner, row)
    }
    let watcher: Observer
    watcher = observe(owner, () => [read(), selected()], ([items, selection]) => {
      const version = swap && source.value === items ? source.version : undefined
      const previous = committedVersion
      const sameSelection = sameKey(selection, previousSelection)
      // A failed commit or any write outside the certified run forces a scan.
      committedVersion = undefined
      if (!watcher?.prepare && swap && previous !== undefined && previous >= swap.since && version > previous && version === swap.version
        && sameSelection && items.length === views.length && rows.size === views.length) {
        const even = (version - previous) % 2 === 0
        const right = even ? undefined : rows.get(views[swap.last].key)
        if (even || (right?.plan && moveRecords(owner, parent, marker, views, swap.first, right))) {
          records = items
          committedVersion = version
          return
        }
      }
      // Committed records and views always share their length and order.
      if (sameSelection && !watcher?.prepare && items.length
        && items.length + 1 === records.length && records.length === rows.size) {
        try {
          if (removeSnapshot(owner, rows, views, records, items)) {
            records = items
            committedVersion = version
            return
          }
        } catch (error) { records = views = []; throw error }
      }
      // Keep a sparse patch list while keys stay in place. Allocate the
      // replacement order only if some position actually changes identity.
      let next = items.length === rows.size && rows.size === views.length ? undefined : new Array(items.length)
      // With the same immutable records only the old and new selection can
      // change. Read their current positions, including after a prior swap.
      const same = !next && items === records
      let start = 0, limit = items.length, step = 1
      if (same) {
        if (sameSelection) { committedVersion = version; return }
        // A missing key sits just past the end. Advance directly from the
        // earlier position to the later one without allocating an index list.
        const a = rows.get(previousSelection)?.index ?? limit
        const b = rows.get(selection)?.index ?? limit
        start = Math.min(a, b)
        const last = Math.max(a, b)
        step = last - start || 1
        if (last < limit) limit = last + 1
      }
      let patches
      for (let i = start; i < limit; i += step) {
        const data = items[i]
        if (i < records.length && (same || Object.is(records[i], data))
          && (sameSelection || (!sameKey(views[i].key, selection) && !sameKey(views[i].key, previousSelection)))) {
          if (next) next[i] = views[i]
          continue
        }
        const id = same ? views[i].key : key(data)
        checkListKey(id)
        const active = sameKey(id, selection)
        // A whole-group mount stores the actual row at its array position.
        // Its key and index prove identity without another hash lookup.
        const aligned = !next && views[i].plan && views[i].index === i && sameKey(views[i].key, id)
        const row = aligned ? views[i] : rows.size ? rows.get(id) : undefined
        const cached = row && views[row.index]
        let item
        if (cached && sameKey(id, previousSelection) === active && Object.is(records[row.index], data)) {
          item = cached
        } else {
          const view = render(data, active)
          if (aligned && view?.[templateSpec] === row.type && snapshotSlots(row.plan, view)) {
            ;(patches ??= []).push(row, view)
            continue
          }
          item = keyedView(view, id)
        }
        if (!next) {
          if (row?.index === i && row.type === item.type) {
            ;(patches ??= []).push(row, item)
            continue
          }
          // The prefix is identical. A crossed pair plus an unchanged
          // suffix proves uniqueness without a second sweep of the key map.
          if (!watcher?.prepare && !patches && sameSelection && row?.plan && cached === item
            && swapRecords(owner, parent, marker, views, records, items, i, row)) {
            records = items
            committedVersion = version
            return
          }
          next = i || same ? views.slice() : new Array(items.length)
          if (patches) for (let p = 0; p < patches.length; p += 2) {
            const old = patches[p]
            const patch = patches[p + 1]
            // Only a later structural change needs a full keyed descriptor.
            next[old.index] = patch[templateSpec] ? keyedView(patch, old.key) : patch
          }
        }
        next[i] = item
      }
      // Only the changed objects need refreshing. Finish validating every
      // position before writing anything, including when a later key repeats.
      let prepared: Set<object> | undefined
      if (watcher?.prepare && owner.measurements) {
        try { prepared = owner.measurements.stage(watcher, write, rows, next, patches) }
        catch (error) { records = views = []; throw error }
        if (prepared) return
      }
      write()
      function write() {
        try {
          if (next) {
            rows = owner.snapshots = reconcile(owner, parent, marker, next, rows, undefined, prepared)
            views = next
            if (watcher) watcher.prepare = !!owner.measurements
          } else if (patches) {
            for (let i = 0; i < patches.length; i += 2) {
              const row = patches[i]
              const patch = patches[i + 1]
              if (!prepared?.has(row)) row.refresh(owner, patch)
              if (!patch[templateSpec]) views[row.index] = patch
            }
          }
        } catch (error) {
          // Earlier patches may already be visible, even on a cached template
          // row. Rebuild descriptors on retry but keep the surviving instances.
          if (owner.snapshots instanceof Map) rows = owner.snapshots
          if (rows.size && rows.size !== views.length) {
            // Removals can leave gaps. The next commit may clear or swap rows
            // directly, and Map insertion order can differ from DOM order.
            let index = 0
            for (const row of orderedRows(rows)) if (row) row.index = index++
          }
          records = views = []
          throw error
        }
        previousSelection = selection
        records = items
        committedVersion = version
      }
    })
    watcher.prepare = !!owner.measurements
  }
  mountList[factory] = true
  return mountList
}

export function memo(type, equal) {
  const component = props => type(props)
  compareProps.set(component, equal)
  return component
}

// A closed production module can omit the property diff, composition, style
// and SVG alias code. The parser proves these events are literal functions.
export function jsxBasic(type, props, write: typeof simpleAttribute = listen, field?) {
  const child = (owner, parent, end) => {
    if (typeof type === 'function') return component(owner, parent, end, type, Object.create(null))
    const node = element(owner, parent, end, type, props)
    for (const name of winningKeys(Object.keys(props), simpleTarget)) {
      if (name === 'children') continue
      if (field && (name === 'value' || name === 'checked')) {
        field(owner, node, props, name)
        continue
      }
      addCleanup(owner, write(node, name, props[name]))
    }
    if (!type.includes('-')) return node
  }
  child[factory] = true
  return child
}

export function jsxBasicAttrs(type, props) {
  return jsxBasic(type, props, simpleAttribute)
}

// A closed control has a fixed set of props. Share the live field binding
// with the full writer without pulling in select, style, ref or keyed rows.
function bindField(owner, node, props, name) {
  if (!Object.getOwnPropertyDescriptor(props, name).get && !isReader(name, props[name])) {
    writeField(node, name, props[name])
  } else liveAttributes(owner, node, props, undefined, writeField).watch(name)
}

export function jsxFields(type, props) {
  return jsxBasic(type, props, simpleAttribute, bindField)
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
  for (const name of winningKeys(Object.keys(props), simpleTarget)) {
    if (name === 'children' || name === 'key') continue
    if (!Object.getOwnPropertyDescriptor(props, name).get && !isReader(name, props[name])) {
      addCleanup(owner, simpleAttribute(node, name, props[name]))
    } else {
      let stop
      let before: unknown = absentProp
      if (eventName.test(name)) addCleanup(owner, () => stop?.())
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
function createFactory(type, props, key, write, mountElement: (owner: Root, parent, end, tag: string, props, row: LiveRow, node, keyed: boolean, key?: Key) => Element = element) {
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
    if (type === 'style' && hasOwn(props, 'nonce')) {
      const node = createElement(parent, type)
      return attributes(owner, node, props, write, row, () => element(owner, parent, end, type, props, row, node))
    }
    const node = mountElement(owner, parent, end, type, props, row, undefined, keyed, key)
    attributes(owner, node, props, write, row)
    if (!type.includes('-') && !hasOwn(props, 'ref') && !spread) return node
  }
  mountChild[factory] = key == null ? true : reconcile
  mountChild.type = type
  mountChild.props = props
  if (key == null) mountChild.withKey = id => createFactory(type, props, id, write, mountElement)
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
    if (hasOwn(overrides, 'key')) throw new TypeError('Cannot replace the editor key')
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
  if (!owner.active || emptyChild(child)) return
  parent = rangeParent(parent, end)
  if (Array.isArray(child)) {
    for (const item of child) {
      render(owner, parent, end, item)
      if (!owner.active) break
    }
  } else if (typeof child === 'function') {
    if (child[factory]) return child(owner, parent, end)
    dynamic(owner, parent, end, child)
  } else if (typeof child === 'object') {
    if (typeof child.nodeType !== 'number') throw new TypeError('Invalid AOT DOM child')
    if (child.nodeType === 11) {
      // Snapshot the live collection before insertion empties it. A future
      // reuse of the fragment must not add nodes to this scope's cleanup.
      const nodes = [...child.childNodes]
      insert(parent, end, child)
      if (!nodes.length) return
      if (!owner.active) return removeOwned(nodes)
      const owned = owner.domNodes ??= []
      for (const node of nodes) owned.push(node)
    } else append(owner, parent, end, child)
  } else {
    append(owner, parent, end, parent.ownerDocument.createTextNode(String(child)))
  }
}

function canMove(host) {
  return typeof host.moveBefore === 'function' && host.isConnected
}

function swapMode(host) {
  // A focused fallback range needs the pinned subsequence path.
  return canMove(host) || (host.contains(host.getRootNode().activeElement) ? null : false)
}

function moveBefore(parent, row, target, nativeMove, swapping?: boolean) {
  // A swap has already read both insertion points. For other moves the
  // adjacency check is the only sibling read needed for a single root.
  if (!swapping && row.end.nextSibling === target) return
  let node = row.start
  while (node) {
    const next = node === row.end ? null : node.nextSibling
    if (nativeMove) parent.moveBefore(node, target)
    else parent.insertBefore(node, target)
    node = next
  }
}

function focusedIndex(parent, items, previous) {
  const focused = parent.getRootNode().activeElement
  if (!focused || !parent.contains(focused)) return -1
  return items.findIndex(item => {
    const row = previous.get(item.key)
    for (let node = row?.start; node; node = node.nextSibling) {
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
  for (let index = 0; index < previous.size; index++) {
    const item = list[index]
    const row = previous.get(item.key)
    if (row?.index !== index || item.type !== row.type) return -1
  }
  return previous.size
}

// A data property is already a snapshot from the parent's list expression.
// Never evaluate a getter or replace the binding protocol for a live spread.
function rowText(item) {
  const props = item.props
  const names = Object.keys(props)
  if (names.length !== 1 || names[0] !== 'children' || props[refreshProps]) return
  const value = Object.getOwnPropertyDescriptor(props, 'children')?.value
  if (isTextPrimitive(value)) return String(value)
}

function releaseRow(owner, row, batch?: ChildNode[][]) {
  if (row.texts) owner.snapshotGroups.detachCellText(row)
  if (row.domNodes && !row.scope) return batch ? batch.push(row.domNodes) : removeOwned(row.domNodes)
  if (!row.text) return release(row.scope, batch)
  owner.textRows.delete(row)
  if (batch) return batch.push([row.start, row.text])
  if (row.text.parentNode !== row.start) row.text.remove()
  row.start.remove()
}

function orderedRows(rows) {
  const ordered = new Array(rows.size)
  for (const row of rows.values()) ordered[row.index] = row
  return ordered
}

function releaseRows(owner, parent, end, rows, certify?: (owner, parent, rows) => boolean) {
  const batch = rows.size > 1 && parent.lastChild === end && typeof parent.replaceChildren === 'function'
    ? [] : undefined
  // The snapshot key index survives swaps. Only the fallback ownership
  // check needs the original DOM order, not the map's insertion order.
  let failure
  for (const row of batch && owner.snapshots === rows ? orderedRows(rows) : rows.values()) {
    if (!owner.active) break
    try { releaseRow(owner, row, batch) } catch (error) { failure ??= { error } }
  }
  rows.clear()
  if (batch?.length) {
    // A later cleanup can move an earlier row's descendants. Check both
    // containment and exclusive ownership only after the last cleanup.
    // Click scopes have now released their listeners. Any edits during
    // cleanup are still pending on the same subtree observer.
    const certified = certify?.(owner, parent, rows)
    let node = parent.firstChild
    let index = 0
    while (index < batch.length && node === batch[index][0] && (certified || batch[index].every(node.contains, node))) {
      node = node.nextSibling
      index++
    }
    if (index === batch.length && node === end && !end.nextSibling) parent.replaceChildren(end)
    else for (const owned of batch) {
      try { removeOwned(owned) } catch (error) { failure ??= { error } }
    }
  }
  if (failure) throw failure.error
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
    dynamic(row.scope, row.start, null, hostChildren(row, true), marker, marker.data)
    attributes(row.scope, row.start, row.props, item.write, row)
  })
}

function refreshFallback(scope) {
  if (scope.fallback.size || scope.fallbackChildren.size) invalidate(scope, true)
}

function swapRecords(owner, parent, end, views, before, after, i, right) {
  const j = right.index
  if (j <= i || !Object.is(before[i], after[j])) return false
  for (let k = i + 1; k < after.length; k++) {
    if (k !== j && !Object.is(before[k], after[k])) return false
  }
  return moveRecords(owner, parent, end, views, i, right)
}

function moveRecords(owner, parent, end, views, i, right) {
  const j = right.index
  const left = owner.snapshots.get(views[i].key)
  if (!left.plan) return false
  const host = insertionParent(parent, end)
  const nativeMove = swapMode(host)
  if (nativeMove === null) return false
  swapRows(owner, host, left, right, nativeMove)
  const saved = views[i]
  views[i] = views[j]
  views[j] = saved
  return true
}

function swapRows(owner, host, left, right, nativeMove) {
  const afterLeft = left.end.nextSibling
  const adjacent = afterLeft === right.start
  moveBefore(host, left, right.end.nextSibling, nativeMove, true)
  if (!adjacent) moveBefore(host, right, afterLeft, nativeMove, true)
  if (owner.exclusive === host) owner.snapshotGroups.checkMoves(owner, left, right, adjacent)
  const first = left.index
  left.index = right.index
  right.index = first
}

// Exactly two crossed positions certify a permutation, including uniqueness.
// Its LIS omits one adjacent range or both non-adjacent ranges.
function trySwap(owner, host, list, previous, prepared?: Set<object>) {
  let first = -1
  let left, right
  for (let i = 0; i < list.length; i++) {
    const item = list[i]
    const row = previous.get(item.key)
    if (!row || row.type !== item.type) return
    if (row.index === i) continue
    if (first < 0) { first = i; right = row }
    else if (!left && right.index === i && row.index === first) left = row
    else return
  }
  if (!left) return
  const nativeMove = swapMode(host)
  if (nativeMove === null) return
  const next = new Map()
  for (const item of list) {
    const row = previous.get(item.key)
    if (!prepared?.has(row) && (!row.plan || row.props !== item.props)) row.refresh(owner, item)
    next.set(item.key, row)
  }
  swapRows(owner, host, left, right, nativeMove)
  return next
}

// Deletions leave vacant offsets. Only size shrinks, the key span and
// remaining offsets stay stable even when the visual order changes.
const rangeRows = {
  get(key: Key) {
    if (!Number.isSafeInteger(key)) return
    const offset = (key as number) - this.first
    if (offset >= 0 && offset < this.byKey.length) return this.byKey[offset]
  },
  has(key: Key) { return !!this.get(key) },
  delete(key) { this.byKey[key - this.first] = undefined; this.size-- },
  *values() { for (const row of this.byKey) if (row) yield row },
  clear() { this.byKey.length = this.size = 0 },
  asMap() {
    const index = new Map()
    for (const row of this.values()) index.set(row.key, row)
    return index
  },
}

function freshRange(list, previous) {
  const first = list[0].key
  if (!Number.isSafeInteger(first)) return
  const last = first + (list.length - 1)
  if (!Number.isSafeInteger(last)) return
  if (previous.size) {
    if (!previous.byKey) return
    if (last >= previous.first && first <= previous.first + (previous.byKey.length - 1)) return
  }
  // Endpoints alone cannot establish uniqueness or template homogeneity.
  for (let i = 1; i < list.length; i++) {
    if (list[i].key !== first + i || !list[i].plan || list[i].type !== list[0].type) return
  }
  return { __proto__: rangeRows, first, size: list.length, byKey: list.slice() }
}

// Only keyed() creates snapshot rows. Keep the bulk mounting and disposal
// paths reachable through that entry, not through every JSX key.
const snapshotGroups = {
  freshRange, mountGroup, detachCellText,
  eligible(list, end) {
    return list[0]?.plan && typeof end.before === 'function' && list.length <= templateGroupSize * 1024
  },
  insert(owner, host, target, list, start, stop, pool) {
    const roots = cloneSnapshots(owner, host, list, start, stop, pool)
    if (roots.length === 1) host.insertBefore(roots[0], target)
    else target.before(...roots)
  },
  checkMoves(owner, left, right?, adjacent?) {
    // Drain only the expected moves. Foreign edits invalidate exclusive ownership.
    const edits = owner.groupObserver.takeRecords()
    const host = owner.exclusive
    if (edits.length !== (!right ? 1 : adjacent ? 2 : 4)
      || !rootEdit(host, left.start, edits[0], edits[1])
      || (right && !adjacent && !rootEdit(host, right.start, edits[2], edits[3]))) loseGroup(owner)
  },
  release(owner, host, end, rows) {
    if (takeSnapshots(owner, host, rows)) releaseSnapshots(owner, host, end, rows)
    else releaseRows(owner, host, end, rows, takeSnapshots)
  },
}

export function useBeforeUpdate(fn, deps) {
  registerMeasurement(fn, deps, prepareRows)
}

// Publish props only for retained JSX rows with measurements. Text and
// template refreshes may write DOM directly. Patches are already aligned
// by key, whereas a new order must be validated before the first publish.
function prepareRows(job: Observer, apply: Cleanup, rows, list, patches?) {
  if (!deferMutation(job, apply)) return
  const prepared = new Set<object>()
  function prepare(row, item) {
    if (!row?.scope?.measurements || row.type !== item.type || row.plan) return
    row.refresh(job.root, item)
    prepared.add(row)
  }
  if (list?.length) {
    const keys = new Set()
    for (const { key } of list) {
      if (keys.has(key)) throw new Error('Duplicate key: ' + String(key))
      keys.add(key)
    }
    for (const item of list) prepare(rows.get(item.key), item)
  } else if (patches) {
    for (let i = 0; i < patches.length; i += 2) prepare(patches[i], patches[i + 1])
  }
  return prepared
}

function reconcile(owner, parent, end, list, previous, beforeMount?: () => void, prepared?: Set<object>) {
  parent = rangeParent(parent, end)
  const groups = owner.snapshotGroups
  const host = insertionParent(parent, end)
  let group = groups?.eligible(list, end)
  if (group && list.length >= templateGroupSize) {
    const range = groups.freshRange(list, previous)
    if (range) return groups.mountGroup(owner, host, end, list, previous, range)
  }
  let prefix = retainedPrefix(list, previous)
  if (prefix < 0 && previous.size === list.length) {
    const swapped = trySwap(owner, host, list, previous, prepared)
    if (swapped) return swapped
  }
  const retained = Math.max(0, prefix)
  const next = new Map()
  let replace = prefix < 0
  for (let index = retained; index < list.length; index++) {
    const item = list[index]
    // Never write a retained key. Every new key must grow the index by one.
    if ((retained && previous.has(item.key)) || next.set(item.key, item).size !== index - retained + 1) {
      throw new Error('Duplicate key: ' + String(item.key))
    }
    if (replace && previous.get(item.key)?.type === item.type) replace = false
    if (group && (!item.plan || item.type !== list[0].type)) group = false
  }
  // A switch from ordinary children has an empty index. Keep those children
  // and their resources intact until all incoming keys have been validated.
  if (beforeMount) {
    beforeMount()
    if (!owner.active) return
  }
  if ((replace || prefix === 0) && group) {
    return groups.mountGroup(owner, host, end, list, previous, next)
  }
  // Convert the range only after validating all keys. Publish the mutable
  // index before removals so a failed mount cannot revive released rows.
  if (!replace && previous.byKey) previous = owner.snapshots = previous.asMap()
  if (replace) {
    if (groups) groups.release(owner, host, end, previous)
    else releaseRows(owner, host, end, previous)
    if (!owner.active) return
    prefix = 0
  } else if (prefix < 0) {
    for (const [key, old] of previous) {
      if (old.type !== next.get(key)?.type) {
        previous.delete(key)
        releaseRow(owner, old)
        if (!owner.active) return
      }
    }
  }
  let lastPosition = -1, reordered = false
  const positions = prefix < 0 && previous.size ? list.map(item => {
    const row = previous.get(item.key)
    if (!row) return -1
    if (row.index < lastPosition) reordered = true
    return lastPosition = row.index
  }) : []
  const nativeMove = reordered && canMove(host)
  const stationary = reordered
    ? stationaryRows(positions, nativeMove ? -1 : focusedIndex(host, list, previous))
    : undefined
  const insertionPoints = []
  // Only interleaved gaps need to share a detached tail. A contiguous
  // append clones whole groups directly. cloneSnapshots checks the size.
  const pool = group && positions.length && { left: list.length - previous.size }
  let before = end, gapEnd = list.length
  for (let index = positions.length - 1; index >= 0; index--) {
    // After the LIS pass a negative position can also carry the number
    // of new rows left in this gap. Every retained row flushes the batch,
    // even when it will move and the insertion anchor stays the same.
    if (positions[index] < 0) {
      positions[index] = index - gapEnd
      insertionPoints[index] = before
    } else {
      gapEnd = index
      if (!stationary || stationary.has(index)) before = previous.get(list[index].key).start
    }
  }
  let batch, complete = false
  function flushBatch() {
    if (!batch) return owner.active
    const current = batch
    batch = undefined
    if (owner.active) insertBatch(current)
    else closeBatch(current)
    // Publishing a ref can dispose this entire list, including the anchor.
    return owner.active
  }
  try {
    for (let index = 0; index < retained; index++) {
      const item = list[index]
      const row = previous.get(item.key)
      if (!prepared?.has(row)) row.refresh(owner, item)
    }
    // Iterate the validated descriptors even if mounting a component calls
    // user code. Each homogeneous gap binds its own entries in place.
    let index = retained - 1, stop = 0
    for (const [key, item] of next) {
      if (++index < stop) continue
      let row = prefix < 0 ? previous.get(key) : undefined
      if (row) {
        if (!flushBatch()) return
        if (!prepared?.has(row)) row.refresh(owner, item)
        next.set(key, row)
      } else {
        const target = insertionPoints[index] ?? end
        const left = positions.length ? -positions[index] : list.length - index
        // Validated, homogeneous snapshots have no refs or mount hooks.
        // Insert exactly this gap, leaving retained rows and their inputs live.
        if (groups && item.plan) {
          if (!flushBatch()) return
          stop = index + (group ? left : 1)
          groups.insert(owner, host, target, list, index, stop, pool)
          continue
        }
        row = item.createRow(item.props, item.type)
        const text = row.readText?.(parent)
        const isolated = text !== undefined && !batch && positions[index + 1] >= 0
        if (!isolated && (!batch || batch.target !== target)) {
          if (!flushBatch()) return
          batch = openBatch(parent, target)
        }
        if (prefix >= 0) row.index = index
        next.set(key, row)
        if (text !== undefined) {
          row.mountText(owner, host, target, batch, text)
          continue
        }
        const { fragment, tail } = batch
        batch.rowsLeft = left
        const child = row.scope = scope(owner)
        const preceding = batch.lastRoot ?? tail.previousSibling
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
    }
    if (!flushBatch()) return
    complete = true
  } finally {
    if (!complete) {
      if (batch) closeBatch(batch)
      for (const [key, row] of next) {
        // Disposal already collected scoped and plain text rows. New template
        // nodes may have reached the DOM before joining the owner's index.
        if (!owner.active && !row.domNodes) continue
        if ((!row.scope && !row.text && !row.domNodes) || previous.has(key)) continue
        try { releaseRow(owner, row) } catch { /* Keep the original failure and finish rollback. */ }
      }
    }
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

// Match render's empty children, including holes in sparse arrays.
// Dense keyed arrays keep their identity and need no copy.
function keyedChildren(next) {
  if (!Array.isArray(next)) return typeof next?.[factory] === 'function' ? [next] : undefined
  let dense = true
  for (let i = 0; i < next.length; i++) {
    const item = next[i]
    if (emptyChild(item)) dense = false
    else if (typeof item[factory] !== 'function') return
  }
  return dense ? next : next.filter(item => !emptyChild(item))
}

function dynamic(owner, parent, end, read, textNode?: Text, initialText?: string) {
  let marker = textNode ?? (openBatches && !parent.isConnected ? undefined : anchor(owner, parent, end))
  let last: unknown = initialText
  let branch
  let rows
  let watcher: Observer
  let listInput: WeakSet<object> | undefined
  let text = initialText ?? ''
  function clearBranch() {
    last = absentProp
    if (branch) {
      release(branch)
      branch = undefined
    }
  }
  function update(next) {
    if (marker && (rows ? listInput?.has(next) : Object.is(last, next))) return
    // Both removal and reconciliation can throw after changing the row set.
    // Only a successful commit can certify the input identity again.
    listInput = undefined
    const list = keyedChildren(next)
    if (watcher?.prepare && owner.measurements) {
      const prepared = owner.measurements.stage(watcher, () => write(next, list, prepared), rows, list)
      if (prepared) return
    }
    write(next, list)
  }
  function write(next, list, prepared?: Set<object>) {
    if (list?.length) {
      marker ??= anchor(owner, parent, end)
      // New rows must be direct children of the updating owner. Its refresh
      // snapshot then excludes rows already initialized during this update.
      rows = list[0][factory](owner, parent, marker, list, rows ?? new Map(), branch || text ? () => {
        clearBranch()
        if (owner.active && text) marker.data = text = ''
      } : undefined, prepared)
      if (watcher) watcher.prepare = !!owner.measurements
      // The keyed index owns the mounted rows. Remember input identity without
      // retaining the array of factories (and all their captured props).
      listInput = new WeakSet([next])
      return
    }
    clearBranch()
    if (!owner.active) return
    if (rows) {
      releaseRows(owner, parent, marker, rows)
      rows = undefined
      watcher.prepare = false
      if (!owner.active) return
    }
    const nested = next != null && (typeof next === 'object' || typeof next === 'function')
    const value = nested || emptyChild(next) ? '' : String(next)
    if (!marker) marker = append(owner, parent, end, parent.ownerDocument.createTextNode(value))
    else if (text !== value) marker.data = value
    text = value

    if (!list && nested) {
      branch = scope(owner)
      inside(branch, () => render(branch, parent, marker, next))
    }
    last = next
  }
  watcher = observe(owner, read, update)
  if (rows) watcher.prepare = !!owner.measurements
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
      if (!owner.active) return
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

// Internal host primitives for the development JSX runtime. The public
// production entries select their exports explicitly and never import HMR.
export {
  anchor, applySelection, attach, attribute, createFactory, element, elementChildren,
  eventName, factory, hasOwn, html, insert, rangeParent, propSource, release, removeOwned, render
}
