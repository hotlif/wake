import { render } from './view.tsx'
globalThis.openApp = () => {
  const worker = new Worker(new URL('./logic.js', import.meta.url), { type: 'module' })
  const queue = []
  worker.onmessage = ({ data }) => queue.shift().resolve(data)
  worker.onerror = e => { for (const p of queue.splice(0)) p.reject(Error(e.message)) }
  return render({
    run(msg) {
      return new Promise((resolve, reject) => {
        queue.push({resolve, reject})
        worker.postMessage(msg)
      })
    },
    close() { worker.terminate() }
  })
}
