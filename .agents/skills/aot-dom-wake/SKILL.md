---
name: aot-dom-wake
description: 开发或审查 Wake 的 AOT DOM 客户端组件模型，覆盖 JSX 静态绑定计划、Hook、信号订阅、DOM 提交、原生控件和 keyed 列表。用于 @crab-dev/aot-dom 及其编译产物，不用于普通页面样式调整。
---

# 从一个交互追到一次提交

用最小 TSX 保留触发交互、状态读写和卸载时机。外部行为查 `npm/aot-dom/README.md`、
`npm/aot-dom/DOM.md` 及相关测试。先分辨出错的是读取值、更新范围、提交顺序还是节点身份。

## 分离生成代码与运行时

对照真实编译产物和等价的直接运行时调用。两者须保留相同的读值时机、闭包与 key。
若仅编译路径异常，沿 JSX 输出检查 `wake_transform_aot_dom` 的读取和绑定计划，再看
`wake_ecma_minify` 如何落实计划。用别名、遮蔽或副作用打破不成立的静态假设。
计划依赖解析后的符号；不能证明等价的表达式保留普通路径。

两条路径都异常时，从 `npm/aot-dom/` 找到第一个多做或漏做的操作。

- **读写**　`reactivity.mjs` 中跟踪实际读取和订阅。切换条件分支后分别写旧源和新源，
  检查过期订阅与派生值。区分事件闭包捕获的局部值和信号的当前值。
- **调度**　`scope.mjs` 中比较写入后、微任务提交后、提交前卸载三种观测。
  同轮多次写入要检查最终值和提交次数。仅靠 `flushSync` 会掩盖正常调度问题。
- **节点**　`dom.mjs` 中沿 `reconcile` 检查行和节点范围。给某一行输入文字，
  交换顺序、删除邻行，再更换目标行的 key。分别验证节点引用、状态、焦点和清理次数。
  插入、移动与重建可得到相同 HTML，保留节点引用才能区分。

## 选择验证层

运行时从 `corepack yarn workspace @crab-dev/aot-dom test` 和 `test/update-cost.test.mjs`
等相邻用例入手。生成代码看 `crates/wake_compiler/tests/aot_dom.rs` 与 `aot_golden.rs`。
端到端看 `crates/wake_test/tests/aot_dom_conformance.rs`。依赖焦点、选区或真实事件时，
显式运行其中默认忽略的浏览器用例，分别报告快速 DOM 和浏览器的结果。
