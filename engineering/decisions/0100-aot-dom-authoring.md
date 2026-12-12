# ADR 0100: AOT DOM 组件值语义与安全重构

- Status: proposed
- Date: 2026-12-12

## Context

本提案调整 [ADR 0097](0097-aot-dom-automatic-derivations.md) 中无 JSX 模块的计算共享、外部纯函数和无依赖副作用的规则。

组件只初始化一次。将数组回调改为单条 return、把依赖数组提取到局部常量、将提前返回改为条件表达式时，界面可能停留在初始值。手写读取函数还让类型与普通状态的写法不一致。

## Decision

组件与自定义 Hook 顶层的响应式 const 是纯派生值。编译器为普通函数调用、集合、对象和数组生成惰性共享读取，允许等价的标量内联。读取时校验当前分支的输入版本，失去订阅者后解除上游订阅并保留版本。相同输入保留对象身份，Object.is 相等的输出不触发下游更新。事件内局部变量仍保存快照。调用方负责保证派生函数纯净，资源获取和写入放到副作用中。

useEffect(fn) 在首次提交时运行，随后只跟踪同步读取。useEffect(fn, []) 固定运行一次。两者都在重新执行前和销毁时调用上次返回的清理函数。移除 useMemo、useMemoReader、useMount 和 useUnmount，不提供兼容别名。布局与命令式接口的依赖规则独立保留。

## Invariants

- 单一输入的派生值直接保存来源和版本，只有同时跟踪多个不同来源才创建依赖表。再次读到多个来源时复用该表，分支切换后释放不再需要的表和订阅。
- 源在实际发布时推进运行时的写入代次。无订阅的派生图在同一代只校验一次，校验失败允许重试。共享子图的工作量受节点和边数约束。
- 清理先交还所有权。清理中卸载则取消下一次获取，执行中卸载则立即释放本次返回的资源。独立根的提交互不丢弃。
- 普通对象和固定数组解构保留动态来源。组件和 Hook 直接传入的动态值在 Hook 内读取时取值，普通 JS 参数及状态初始值保持原语义。相对与包导入的 Hook 共享同一规则。
- 读取跟踪当前分支，切换时移除旧订阅。稳定分支保持节点和组件实例。
- 保留符号遮蔽、回调身份、一次性副作用与事件局部快照。无法安全跟踪的依赖给出诊断。
- 自定义 Hook 用对象或固定元组转发动态字段。直接返回字面量与仅为返回命名的顶层 const 使用相同的字段读取计划。纯复合字段独立惰性缓存，静态回调保持原引用。显式读取函数属于底层接口。

## Evidence

- `crates/wake_compiler/tests/aot_dom.rs` 检查编译与二次编译。
- `crates/wake_test/tests/aot_dom_conformance/component-updates.test.tsx` 检查更新与节点身份。
- `crates/wake_lint_core/tests/hook_dependencies.rs` 检查动态依赖。

## Consequences

使用旧读取写法的 TSX 需要迁移到值语法。编译器、运行时和组件库一起重建。保留初始化快照的代码需要明确读取时机。

## Validation

- `cargo test -p wake_compiler --test aot_dom`
- `corepack yarn workspace @crab-dev/aot-dom test`
- `cargo test -p wake_test --test aot_dom_conformance -- --include-ignored --test-threads=1`

## Supersedes

None.

## Removal plan

直接切换组件源码和配套类型，无旧调用方式的自动兼容。
