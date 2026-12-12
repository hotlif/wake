import { isMountable, type Key, type Mountable } from '@crab-dev/aot-dom'

function childKey(child: unknown): Key | undefined {
  if (isMountable(child)) {
    const item: Mountable = child
    // @ts-expect-error The original JSX key is immutable to consumers.
    item.key = 'replacement'
    return child.key
  }
  return undefined
}

childKey(<span key={0}>item</span>)
