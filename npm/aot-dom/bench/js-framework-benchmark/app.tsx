// SPDX-License-Identifier: Apache-2.0
// Benchmark data and markup adapted from krausest/js-framework-benchmark.
import { createTextCell, mount, useCell, useList, keyed } from '@crab-dev/aot-dom'

const adjectives = [
  'pretty', 'large', 'big', 'small', 'tall', 'short', 'long', 'handsome', 'plain', 'quaint', 'clean',
  'elegant', 'easy', 'angry', 'crazy', 'helpful', 'mushy', 'odd', 'unsightly', 'adorable', 'important',
  'inexpensive', 'cheap', 'expensive', 'fancy',
]
const colours = ['red', 'yellow', 'blue', 'green', 'pink', 'brown', 'purple', 'brown', 'white', 'black', 'orange']
const nouns = ['table', 'chair', 'house', 'bbq', 'desk', 'car', 'pony', 'cookie', 'sandwich', 'burger', 'pizza', 'mouse', 'keyboard']

interface Item {
  id: number
  label: ReturnType<typeof createTextCell>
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
      label: createTextCell(randomWord(adjectives) + ' ' + randomWord(colours) + ' ' + randomWord(nouns)),
    }
  }
  return items
}

// These controls never change with the rows. Capture their values at mount.
function button(id: string, title: string, action: () => void) {
  return <div className="col-sm-6 smallpad">
    <button type="button" className="btn btn-primary btn-block" id={id} onClick={action}>{title}</button>
  </div>
}

function App() {
  const [items, setItems, swapItems] = useList<Item>([])
  const [selected, select] = useCell<number>()

  function replace(count: number) {
    select(undefined)
    setItems(buildData(count))
  }

  function append() {
    setItems(previous => previous.concat(buildData(1000)))
  }

  function update() {
    const data = items()
    for (let index = 0; index < data.length; index += 10) {
      const label = data[index].label
      label.set(label() + ' !!!')
    }
  }

  function remove(item: Item) {
    if (selected() === item.id) select(undefined)
    setItems(previous => {
      const index = previous.indexOf(item)
      return index < 0 ? previous : [...previous.slice(0, index), ...previous.slice(index + 1)]
    })
  }

  function swap() {
    swapItems(1, 998)
  }

  const rows = keyed(items, {
    key: item => item.id,
    selected,
    render: (item, active) => <tr className={active ? 'danger' : ''}>
      <td className="col-md-1">{item.id}</td>
      <td className="col-md-4"><a onClick={() => select(item.id)}>{item.label}</a></td>
      <td className="col-md-1">
        <a onClick={() => remove(item)}><span className="glyphicon glyphicon-remove" aria-hidden="true" /></a>
      </td>
      <td className="col-md-6" />
    </tr>,
  })

  return <div className="container">
    <div className="jumbotron">
      <div className="row">
        <div className="col-md-6"><h1>AOT DOM keyed</h1></div>
        <div className="col-md-6">
          <div className="row">
            {button("run", "Create 1,000 rows", () => replace(1000))}
            {button("runlots", "Create 10,000 rows", () => replace(10000))}
            {button("add", "Append 1,000 rows", append)}
            {button("update", "Update every 10th row", update)}
            {button("clear", "Clear", () => replace(0))}
            {button("swaprows", "Swap Rows", swap)}
          </div>
        </div>
      </div>
    </div>
    <table className="table table-hover table-striped test-data">
      <tbody>{rows}</tbody>
    </table>
    <span className="preloadicon glyphicon glyphicon-remove" aria-hidden="true" />
  </div>
}

mount(document.getElementById('main')!, <App />)
