// SPDX-License-Identifier: Apache-2.0
// Benchmark data and markup adapted from krausest/js-framework-benchmark.
import { mount, useState, useEffect } from '@crab-dev/aot-dom'

const adjectives = [
  'pretty', 'large', 'big', 'small', 'tall', 'short', 'long', 'handsome', 'plain', 'quaint', 'clean',
  'elegant', 'easy', 'angry', 'crazy', 'helpful', 'mushy', 'odd', 'unsightly', 'adorable', 'important',
  'inexpensive', 'cheap', 'expensive', 'fancy',
]
const colours = ['red', 'yellow', 'blue', 'green', 'pink', 'brown', 'purple', 'brown', 'white', 'black', 'orange']
const nouns = ['table', 'chair', 'house', 'bbq', 'desk', 'car', 'pony', 'cookie', 'sandwich', 'burger', 'pizza', 'mouse', 'keyboard']

interface Item {
  id: number
  label: string
  updateLabel?: () => void
  setSelected?: (selected: boolean) => void
}

let nextId = 1

function randomWord(words: readonly string[]) {
  return words[Math.round(Math.random() * 1000) % words.length]
}

function buildData(count: number): Item[] {
  const items = new Array<Item>(count)
  for (let index = 0; index < count; index++) {
    items[index] = {
      id: nextId++,
      label: randomWord(adjectives) + ' ' + randomWord(colours) + ' ' + randomWord(nouns),
    }
  }
  return items
}

function Row({ item, select, remove }: {
  item: Item
  select: (item: Item) => void
  remove: (item: Item) => void
}) {
  const [label, setLabel] = useState(item.label)
  const [selected, setSelected] = useState(false)
  useEffect(() => {
    const row = item
    row.updateLabel = () => setLabel(previous => previous + ' !!!')
    row.setSelected = setSelected
    return () => {
      row.updateLabel = undefined
      row.setSelected = undefined
    }
  })

  return <tr className={selected ? 'danger' : ''}>
    <td className="col-md-1">{item.id}</td>
    <td className="col-md-4"><a onClick={() => select(item)}>{label}</a></td>
    <td className="col-md-1">
      <a onClick={() => remove(item)}><span className="glyphicon glyphicon-remove" aria-hidden="true" /></a>
    </td>
    <td className="col-md-6" />
  </tr>
}

function Button({ id, title, action }: { id: string, title: string, action: () => void }) {
  return <div className="col-sm-6 smallpad">
    <button type="button" className="btn btn-primary btn-block" id={id} onClick={action}>{title}</button>
  </div>
}

function App() {
  const [items, setItems] = useState<Item[]>([])
  let selected: Item | undefined

  function replace(count: number) {
    selected = undefined
    setItems(buildData(count))
  }

  function append() {
    setItems(previous => previous.concat(buildData(1000)))
  }

  function update() {
    const snapshot = items
    for (let index = 0; index < snapshot.length; index += 10) snapshot[index].updateLabel?.()
  }

  function select(item: Item) {
    if (selected === item) return
    selected?.setSelected?.(false)
    item.setSelected?.(true)
    selected = item
  }

  function remove(item: Item) {
    if (selected === item) selected = undefined
    setItems(previous => {
      const index = previous.indexOf(item)
      return index < 0 ? previous : [...previous.slice(0, index), ...previous.slice(index + 1)]
    })
  }

  function swap() {
    setItems(previous => {
      if (previous.length <= 998) return previous
      const next = previous.slice()
      next[1] = previous[998]
      next[998] = previous[1]
      return next
    })
  }

  return <div className="container">
    <div className="jumbotron">
      <div className="row">
        <div className="col-md-6"><h1>AOT DOM keyed</h1></div>
        <div className="col-md-6">
          <div className="row">
            <Button id="run" title="Create 1,000 rows" action={() => replace(1000)} />
            <Button id="runlots" title="Create 10,000 rows" action={() => replace(10000)} />
            <Button id="add" title="Append 1,000 rows" action={append} />
            <Button id="update" title="Update every 10th row" action={update} />
            <Button id="clear" title="Clear" action={() => replace(0)} />
            <Button id="swaprows" title="Swap Rows" action={swap} />
          </div>
        </div>
      </div>
    </div>
    <table className="table table-hover table-striped test-data">
      <tbody>{items.map(item => <Row key={item.id} item={item} select={select} remove={remove} />)}</tbody>
    </table>
    <span className="preloadicon glyphicon glyphicon-remove" aria-hidden="true" />
  </div>
}

mount(document.getElementById('main')!, <App />)
