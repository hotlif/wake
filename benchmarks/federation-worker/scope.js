import { model } from './model.js'
import { render } from './view.tsx'
globalThis.openApp = () => {
  const reduce = model()
  return render({ run: msg => reduce(msg), close() {} })
}
