---
"@crab-dev/aot-dom": minor
"@crab-dev/wake": minor
---

移除 `useEvent`。已有的 `useEvent(fn)` 可直接使用 `fn`。处理器会变更时，在事件回调内读取最新值。
例如将 `useEvent(bind(readHandler))` 改为 `function forward(...args) { return readHandler().apply(this, args) }`。
使用旧导出的预编译组件库需要同步迁移并重新构建。Lint 对其他模块导出的同名函数应用自定义 Hook 规则。
