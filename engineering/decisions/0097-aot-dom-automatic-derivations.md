# ADR 0097: AOT DOM 自动派生与副作用订阅

- Status: accepted
- Date: 2026-12-12

## Context

组件仅初始化一次。商品筛选结果被列表和总价共同读取时，保留初始化快照会显示旧数据，
直接展开表达式则会重复遍历。要求作者手动维护缓存和依赖数组容易遗漏分支依赖。

## Decision

沿用 ADR 0095 的符号分析与单次挂载模型。Parser 为候选计算预留无冲突的运行时绑定，
由 wake_aot_dom 在组件和 Hook 的顶层 const 中识别可跟踪的集合计算，typed lowering
生成按实例创建的惰性读取。有自动 JSX 运行时的模块按实际读取订阅并共享结果。
无 JSX 的 Hook 模块保留按需读取，不额外引入运行时依赖。普通标量保留现有低成本路径。
无依赖参数的 effect 在提交阶段跟踪回调的同步读取。显式依赖继续由调用者控制。

## Invariants

- 计算针对不可变数据与标准的无副作用集合方法。未知调用、赋值、异步回调和事件局部快照保留原语义。
- 每个实例独立缓存。同一轮读取共享一次计算，输入不变时无关写入不触发集合遍历。
- 提交阶段检查所订阅计算的结果。仅依赖该结果的副作用在结果按 Object.is 比较相同时跳过。
- 清理中的读取不属于新依赖。分支切换释放旧订阅，卸载取消排队的更新。无可跟踪来源的命令式副作用沿用提交时回退。

## Evidence

- `crates/wake_compiler/tests/aot_dom.rs` 检查生成的读取和不参与转换的反例。
- `crates/wake_test/tests/aot_dom_conformance` 与 `npm/aot-dom/test/reactivity.test.mjs`
  检查实际输入、节点身份、计算次数和清理。

## Consequences

新生成的计算需要配套运行时。保留显式读取与依赖接口供手写运行时和无法推断的计算使用。
性能比较分别记录生产体积、持续更新和首次创建成本。

## Validation

- `cargo test -p wake_compiler --test aot_dom`
- `corepack yarn workspace @crab-dev/aot-dom test`
- `cargo test -p wake_test --test aot_dom_conformance -- --include-ignored --test-threads=1`

## Supersedes

None.

## Removal plan

若调整生成协议，同时更新编译管线身份、运行时入口和已编译组件库的消费测试。
