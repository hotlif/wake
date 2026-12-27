import { model } from './model.js'
if (typeof document !== 'undefined') throw Error('Expected worker context')
const reduce = model()
self.onmessage = ({ data }) => self.postMessage(reduce(data))
