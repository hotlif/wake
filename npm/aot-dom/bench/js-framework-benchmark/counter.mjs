// Serialized into the page by Puppeteer after the official warmup.
export function installDOMCounter(root) {
  const key = Symbol.for('wake.js-framework-benchmark.counter')
  if (root[key]) throw new Error('DOM counter already active')

  const calls = Object.create(null)
  const created = { elements: 0, rows: 0, text: 0, comments: 0, fragments: 0 }
  const connected = { inserted: 0, moved: 0, removed: 0, rowsInserted: 0, rowsMoved: 0, rowsRemoved: 0 }
  const connectedCalls = { inserted: 0, fragments: 0 }
  const attributes = { sets: 0, removals: 0, missingRemovals: 0 }
  const mutations = {
    added: 0, removed: 0, attributes: 0, characterData: 0,
    addedRows: 0, removedRows: 0, movedNodes: 0, movedRows: 0,
  }
  const added = new Set()
  const removed = new Set()
  const restore = []
  const isRow = node => node?.localName === 'tr'
  const countCall = name => { calls[name] = (calls[name] ?? 0) + 1 }
  const rows = () => new Map([...root.querySelectorAll('tbody > tr')]
    .map(row => [row.firstElementChild?.textContent, row]))
  const beforeRows = rows()

  function recordMutations(records) {
    for (const record of records) {
      if (record.type !== 'childList') {
        mutations[record.type]++
        continue
      }
      for (const node of record.addedNodes) {
        added.add(node)
        mutations.added++
        if (isRow(node)) mutations.addedRows++
      }
      for (const node of record.removedNodes) {
        removed.add(node)
        mutations.removed++
        if (isRow(node)) mutations.removedRows++
      }
    }
  }

  function patchMethod(prototype, name, before, after) {
    const descriptor = Object.getOwnPropertyDescriptor(prototype, name)
    if (typeof descriptor?.value !== 'function') return
    const original = descriptor.value
    Object.defineProperty(prototype, name, {
      ...descriptor,
      value(...args) {
        const context = before?.(this, args)
        const result = Reflect.apply(original, this, args)
        countCall(name)
        after?.(context, result)
        return result
      },
    })
    restore.push(() => Object.defineProperty(prototype, name, descriptor))
  }

  function patchSetter(prototype, name) {
    const descriptor = Object.getOwnPropertyDescriptor(prototype, name)
    if (!descriptor?.set) return
    Object.defineProperty(prototype, name, {
      ...descriptor,
      set(value) {
        Reflect.apply(descriptor.set, this, [value])
        countCall(name)
      },
    })
    restore.push(() => Object.defineProperty(prototype, name, descriptor))
  }

  function beforeInsert(parent, [child, reference]) {
    if (!parent.isConnected || child === reference) return
    const fragment = child.nodeType === 11
    const nodes = fragment ? [...child.childNodes] : [child]
    return { fragment, nodes: nodes.map(node => ({ wasConnected: node.isConnected, row: isRow(node) })) }
  }

  function afterInsert(insertion) {
    if (!insertion) return
    let inserted = false
    for (const { wasConnected, row } of insertion.nodes) {
      if (wasConnected) {
        connected.moved++
        if (row) connected.rowsMoved++
      } else {
        inserted = true
        connected.inserted++
        if (row) connected.rowsInserted++
      }
    }
    if (inserted) {
      connectedCalls.inserted++
      if (insertion.fragment) connectedCalls.fragments++
    }
  }

  function beforeRemove(node) {
    return node.isConnected ? { row: isRow(node) } : undefined
  }

  function afterRemove(node) {
    if (!node) return
    connected.removed++
    if (node.row) connected.rowsRemoved++
  }

  const observer = new MutationObserver(recordMutations)
  observer.observe(root, { subtree: true, attributes: true, childList: true, characterData: true })
  let report

  function stop() {
    if (report) return report
    recordMutations(observer.takeRecords())
    observer.disconnect()
    for (const reset of restore.reverse()) reset()
    delete root[key]
    for (const node of added) if (removed.has(node)) {
      mutations.movedNodes++
      if (isRow(node)) mutations.movedRows++
    }
    const afterRows = rows()
    const retained = [...beforeRows].filter(([id, row]) => afterRows.get(id) === row).length
    report = { calls, created, connected, connectedCalls, attributes, mutations, rows: {
      before: beforeRows.size, after: afterRows.size, retained,
    } }
    return report
  }

  const elementCreated = (_, node) => {
    created.elements++
    if (isRow(node)) created.rows++
  }
  try {
    patchMethod(Document.prototype, 'createElement', undefined, elementCreated)
    patchMethod(Document.prototype, 'createElementNS', undefined, elementCreated)
    patchMethod(Document.prototype, 'createTextNode', undefined, () => { created.text++ })
    patchMethod(Document.prototype, 'createComment', undefined, () => { created.comments++ })
    patchMethod(Document.prototype, 'createDocumentFragment', undefined, () => { created.fragments++ })
    patchMethod(Node.prototype, 'cloneNode')
    patchMethod(DocumentFragment.prototype, 'append')
    patchMethod(Node.prototype, 'appendChild', beforeInsert, afterInsert)
    patchMethod(Node.prototype, 'insertBefore', beforeInsert, afterInsert)
    patchMethod(Element.prototype, 'moveBefore', beforeInsert, afterInsert)
    patchMethod(Node.prototype, 'removeChild', (_, [node]) => beforeRemove(node), afterRemove)
    for (const prototype of [Element.prototype, CharacterData.prototype]) {
      patchMethod(prototype, 'remove', beforeRemove, afterRemove)
    }
    for (const method of ['setAttribute', 'setAttributeNS']) {
      patchMethod(Element.prototype, method, undefined, () => { attributes.sets++ })
    }
    const afterAttributeRemoval = existed => {
      attributes.removals++
      if (!existed) attributes.missingRemovals++
    }
    patchMethod(Element.prototype, 'removeAttribute', (node, [name]) => node.hasAttribute(name), afterAttributeRemoval)
    patchMethod(Element.prototype, 'removeAttributeNS',
      (node, [namespace, name]) => node.hasAttributeNS(namespace, name), afterAttributeRemoval)
    patchMethod(EventTarget.prototype, 'addEventListener')
    patchMethod(EventTarget.prototype, 'removeEventListener')
    patchSetter(Node.prototype, 'textContent')
    patchSetter(Node.prototype, 'nodeValue')
    patchSetter(CharacterData.prototype, 'data')
    patchSetter(Element.prototype, 'className')
    patchSetter(Element.prototype, 'innerHTML')
    root[key] = stop
  } catch (error) {
    stop()
    throw error
  }
  return stop
}
