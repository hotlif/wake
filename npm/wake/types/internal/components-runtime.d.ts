import type { Binding, ComponentType, DOMChild, Key, DOMEvent } from '@crab-dev/aot-dom'

type Live<T> = T | Binding<T>
interface Common {
  children?: DOMChild
  className?: string
  title?: DOMChild
  [key: string]: unknown
}
interface TextField extends Common {
  value?: Live<unknown>
  onChange(event: DOMEvent<HTMLInputElement | HTMLTextAreaElement, Event>): void
}
interface DialogProps extends Common {
  open: Live<boolean>
  onOpenChange(next: boolean): void
}
export declare const Alert: ComponentType<Common>
export declare const Button: ComponentType<Common>
export declare const Dialog: ComponentType<DialogProps>
export declare const Drawer: ComponentType<DialogProps>
export declare const Empty: ComponentType<Common>
export declare const LineEdit: ComponentType<TextField>
export declare const NumberEdit: ComponentType<Common & { onChange(value: number | null): void }>
export declare const Segmented: ComponentType<Common & { onChange(next: string): void }>
export declare const Select: ComponentType<Common & { onChange(next: string | undefined): void }>
export declare const Switch: ComponentType<Common & { onChange(next: boolean): void }>
export declare const Tag: ComponentType<Common>
export declare const TextEdit: ComponentType<TextField>
export declare const Tooltip: ComponentType<Common>

export declare enum NodeType {
  FOLDER = 0,
  FILE = 1,
}

export declare enum LoadStateType {
  UNLOADED = 0,
  LOADING = 1,
  LOADING_COMPLETED = 2,
}

export interface TreeNode {
  parent: TreeNode | null
  loadState: LoadStateType
  type: NodeType
  title: DOMChild
  id: Key
  disabled?: boolean
  icon?: DOMChild
  height?: number
  priority?: number
}

export declare const Tree: ComponentType<Common & {
  treeData: TreeNode[]
  expandedKeys: Live<Key[]>
  selectKeys: Live<Key[]>
  filterTreeNode?: Live<((node: TreeNode) => boolean) | undefined>
  onSelect(row: { node: TreeNode; event: Event }): void
  onExpanded(row: { node: TreeNode; event: Event }): void
}>

export declare const Check: ComponentType<{ size?: number }>
export declare const Code2: ComponentType<{ size?: number }>
export declare const Copy: ComponentType<{ size?: number }>
export declare const Menu: ComponentType<{ size?: number }>
export declare const Monitor: ComponentType<{ size?: number }>
export declare const Moon: ComponentType<{ size?: number }>
export declare const RotateCcw: ComponentType<{ size?: number }>
export declare const SlidersHorizontal: ComponentType<{ size?: number }>
export declare const Sun: ComponentType<{ size?: number }>
