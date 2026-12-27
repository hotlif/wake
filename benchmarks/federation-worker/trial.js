async function trial(n, script) {
  function check(ok, label) { if (!ok) throw Error(label) }
  const now = () => performance.now()
  const start = now()
  await import(script)
  const loaded = now()
  const apps = Array.from({length:n}, () => globalThis.openApp())
  await Promise.all(apps.map(app => app.ready))
  const ready = now()
  const first = apps[0]
  const button = first.root.querySelector('button')
  const input = first.root.querySelector('input')
  input.focus()
  input.value = 'draft'
  check(apps.every(app => app.root.querySelector('button').textContent === '0'), 'initial')
  const clicks = []
  for (let i=0;i<40;i++) {
    const t = now()
    await first.click()
    clicks.push(now()-t)
    check(button.textContent === String(i+1), 'click')
  }
  check(apps.slice(1).every(app => app.root.querySelector('button').textContent === '0'), 'isolation')
  const rows = []
  for (let i=0;i<15;i++) {
    const t = now()
    await first.run('rows', i)
    rows.push(now()-t)
    check([...first.root.querySelectorAll('span')].every((el,j) => el.textContent === String(i+j)), 'rows')
  }
  check(input === first.root.querySelector('input') && input.value === 'draft' &&
    first.root.activeElement === input && first.root.querySelectorAll('span').length === 100, 'DOM identity')
  const heavy = [], delay = [], values = []
  for (let r=0;r<3;r++) {
    await new Promise(resolve => requestAnimationFrame(resolve))
    const channel = new MessageChannel()
    const probe = new Promise(resolve => { channel.port1.onmessage = () => resolve(now()) })
    const t = now()
    channel.port2.postMessage(0)
    await Promise.all(apps.map((app,i) => app.run('compute', r*100+i+1)))
    heavy.push(now()-t)
    delay.push((await probe)-t)
    channel.port1.close()
    channel.port2.close()
    values.push(apps.map(a => a.root.querySelector('output').textContent))
  }
  const t = now()
  apps.forEach(a => a.destroy())
  const teardown = now()-t
  check(!document.querySelector('section') && apps.every(a => !a.root.firstChild), 'unmount')
  return { load: loaded-start, mount:ready-loaded, ready:ready-start, clicks, rows, heavy, delay, values, teardown }
}
