import { createRequire } from 'node:module'
import { checkerCompiler } from './native-typescript.mjs'

const require = createRequire(import.meta.url)

export function withParser(run) {
  const { API } = require('typescript/sync')
  const ast = require('typescript/ast')
  const api = new API({ tsserverPath: checkerCompiler() })
  try {
    return run(ast, (name, text, visit) => {
      const lease = api.createSourceFile(name, text)
      try {
        return visit(lease.sourceFile)
      } finally {
        lease.dispose()
      }
    })
  } finally {
    api.close()
  }
}
