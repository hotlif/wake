import { expect, test } from '@crab-dev/wake/test'
import { mount, useState } from '@crab-dev/aot-dom'
import { Row } from './rows/esm/index.mjs'

test('a compiled library shares template structure but keeps live fields and handlers per row', async () => {
  const root = document.body.appendChild(document.createElement('main'))
  let replace
  function Grid() {
    const [rows, setRows] = useState([])
    replace = setRows
    return <div>{rows.map(row => <Row key={row.id} id={row.id} title={row.title} />)}</div>
  }
  const stop = mount(root, <Grid />)
  try {
    const rows = Array.from({ length: 65 }, (_, i) => ({ id: String(i), title: 'row ' + i }))
    replace(rows)
    await Promise.resolve()
    const articles = root.querySelectorAll('article')
    expect(articles.length).toBe(65)
    const first = articles[0]
    const link = first.querySelector('a')
    link.click()
    await Promise.resolve()
    expect(first.className).toBe('selected')
    expect(articles[1].className).toBe('')
    replace([rows[64], { id: '0', title: 'renamed' }])
    await Promise.resolve()
    expect(root.querySelectorAll('article')[1]).toBe(first)
    expect(first.querySelector('p').textContent).toBe('renamed')
    expect(first.className).toBe('selected')
    link.click()
    await Promise.resolve()
    expect(first.className).toBe('')
  } finally {
    stop()
    root.remove()
  }
})
