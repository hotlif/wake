// Private controls for the Components workbench. The Site entry never imports this module.
import { bind, useEffect, useRef } from '@crab-dev/aot-dom'
import { jsx } from '@crab-dev/aot-dom/jsx-runtime'

export const NodeType = Object.freeze({ FOLDER: 0, FILE: 1 })
export const LoadStateType = Object.freeze({ UNLOADED: 0, LOADING: 1, LOADING_COMPLETED: 2 })

function icon(path) {
  return ({ size = 16 }) => jsx('svg', {
    width: size, height: size, viewBox: '0 0 24 24', fill: 'none', 'aria-hidden': 'true',
    stroke: 'currentColor', 'stroke-width': 1.8, 'stroke-linecap': 'round', 'stroke-linejoin': 'round',
    children: jsx('path', { d: path })
  })
}
export const Check = icon('M4 12l5 5L20 6')
export const Code2 = icon('M7 7l-5 5 5 5m10-10 5 5-5 5M14 4l-4 16')
export const Copy = icon('M9 9h12v12H9zM5 15H3V3h12v2')
export const Menu = icon('M3 5h18M3 12h18M3 19h18')
export const Monitor = icon('M2 3h20v14H2zM12 17v4M7 21h10')
export const Moon = icon('M20 14A9 9 0 0 1 10 3a9 9 0 1 0 10 11Z')
export const RotateCcw = icon('M3 4v6h6M3 10a9 9 0 1 1 1 7')
export const SlidersHorizontal = icon('M2 6h5m4 0h11M7 4h4v4H7zM2 17h11m4 0h5m-9-2h4v4h-4z')
export const Sun = icon('M12 7a5 5 0 1 0 .01 0M12 1v2m0 18v2M1 12h2m18 0h2M4 4l2 2m12 12 2 2M4 20l2-2M18 6l2-2')

export function Button(input) {
  const { icon, children, appearance, size, shape, ...props } = input
  if ('aria-expanded' in props) props['aria-expanded'] = bind(() => input['aria-expanded'])
  return jsx('button', { type: 'button', ...props, children: [icon, children] })
}
export function Tag({ size, ...props }) { return jsx('span', props) }
export function Tooltip({ title, children, className = '' }) {
  return jsx('span', { className: ('workbench-tooltip ' + className).trim(), title, children })
}
export function Alert({ className, title, type, children }) {
  return jsx('div', { className, role: type === 'error' ? 'alert' : 'status', children: [title && jsx('strong', { children: title }), children] })
}
export function Empty({ className, title, description }) {
  return jsx('div', { className, role: 'status', children: [jsx('strong', { children: title }), description && jsx('p', { children: description })] })
}
export function Switch(props) {
  return jsx('input', { type: 'checkbox', role: 'switch', className: props.className,
    'aria-label': props['aria-label'], checked: bind(() => props.checked),
    onChange: event => props.onChange(event.currentTarget.checked) })
}
function textField(tag, props) {
  const { allowClear, onClear, onChange, status, ...attrs } = props
  return jsx(tag, { ...attrs, type: allowClear ? 'search' : undefined, value: bind(() => props.value),
    'aria-invalid': bind(() => props.status === 'error' || undefined),
    onInput: event => !(event.currentTarget as HTMLInputElement).value && onClear ? onClear() : onChange(event) })
}
export function LineEdit(props) { return textField('input', props) }
export function TextEdit(props) { return textField('textarea', props) }
export function NumberEdit(props) {
  return jsx('input', { type: 'number', step: 'any', 'aria-label': props['aria-label'],
    value: bind(() => props.value ?? ''), onInput: event => {
      const input = event.currentTarget
      if (input.value === '') props.onChange(null)
      else if (Number.isFinite(input.valueAsNumber)) props.onChange(input.valueAsNumber)
    } })
}
export function Select(props) {
  return jsx('select', { className: props.className, 'aria-label': props['aria-label'],
    value: bind(() => props.value), onChange: event => props.onChange(event.currentTarget.value),
    children: props.options.map(({ label, value }) => jsx('option', { value, children: label })) })
}
export function Segmented(props) {
  return jsx('div', { className: props.className, role: 'group', 'aria-label': props['aria-label'],
    children: props.options.map(({ label, value }) => jsx('button', { type: 'button',
      'aria-pressed': bind(() => props.value === value), children: label, onClick: () => props.onChange(value) })) })
}

export function Dialog(props) {
  const ref = useRef(null)
  const dismiss = () => props.onOpenChange(false)
  useEffect(() => {
    const element = ref.current
    if (props.open && !element.open) element.showModal()
    if (!props.open && element.open) element.close()
  })
  return jsx('dialog', {
    ref, id: props.id, className: props.className, 'data-placement': props.placement,
    'aria-label': bind(() => typeof props.title === 'string' ? props.title : props.closeLabel),
    onCancel: dismiss,
    onClick: event => {
      if (event.target !== ref.current || !props.maskClosable) return
      const { top, bottom, left, right } = ref.current.getBoundingClientRect()
      if (event.clientX < left || event.clientX > right || event.clientY < top || event.clientY > bottom) dismiss()
    },
    children: [
      jsx('header', { children: [jsx('strong', { children: () => props.title }),
        jsx('button', { type: 'button', 'aria-label': props.closeLabel || props.i18n?.cancelText || 'Close', onClick: dismiss, children: '×' })] }),
      props.children,
      props.onConfirm && jsx('footer', { children: [
        jsx('button', { onClick: dismiss, children: props.i18n?.cancelText }),
        jsx('button', { onClick: props.onConfirm, children: () => props.i18n?.confirmText })
      ] })
    ]
  })
}
export const Drawer = Dialog

export function Tree(props) {
  const children = new Map()
  for (const item of props.treeData) {
    const id = item.parent?.id
    if (!children.has(id)) children.set(id, [])
    children.get(id).push(item)
  }
  const visible = () => {
    const expanded = new Set(props.expandedKeys)
    const matches = props.filterTreeNode
    const rows = []
    function visit(id, depth) {
      for (const node of children.get(id) || []) {
        const folder = node.type === NodeType.FOLDER
        const open = expanded.has(node.id)
        if (matches && !matches(node) && !(folder && open)) continue
        rows.push(jsx('button', {
          type: 'button', role: 'treeitem', 'aria-level': depth, 'aria-expanded': folder ? open : undefined,
          'aria-selected': props.selectKeys.includes(node.id), 'data-selected': props.selectKeys.includes(node.id),
          disabled: node.disabled, style: { paddingInlineStart: (depth * 12 - 4) + 'px' },
          onClick: event => folder ? props.onExpanded({ event, node }) : props.onSelect({ event, node }),
          children: [folder ? (open ? '▾ ' : '▸ ') : '', node.title]
        }, node.id))
        if (folder && open) visit(node.id, depth + 1)
      }
    }
    visit(undefined, 1)
    return rows
  }
  return jsx('div', { role: 'tree', className: props.className,
    onKeyDown: event => {
      const items = [...event.currentTarget.querySelectorAll<HTMLElement>('[role=treeitem]')]
      const index = items.indexOf(event.target as HTMLElement)
      const next = { ArrowUp: index - 1, ArrowDown: index + 1, Home: 0, End: items.length - 1 }[event.key]
      if (next != null) { event.preventDefault(); items[next]?.focus() }
      if (event.key === 'ArrowRight' && (event.target as HTMLElement).getAttribute('aria-expanded') === 'false' ||
          event.key === 'ArrowLeft' && (event.target as HTMLElement).getAttribute('aria-expanded') === 'true') (event.target as HTMLElement).click()
    },
    children: bind(visible, () => [props.expandedKeys, props.selectKeys, props.filterTreeNode]) })
}
