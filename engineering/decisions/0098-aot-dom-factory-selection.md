# ADR 0098: AOT DOM 生产入口按需引入宿主模板

- Status: proposed
- Date: 2026-12-12

## Context

带状态的页面可能只需要普通节点。通用 JSX 工厂引用模板绑定器会让普通入口也加载模板代码。
让同一个参数同时表达开发信息和生产模板，还会让不同入口对同一份产物作出不同解释。

## Decision

沿用 ADR 0095 的自动导入和单一运行时。编译器与运行时只维护一套当前模板结构，不设协议版本、协商或历史解码器。
Parser 仅为实际生成的宿主模板导入独立的 `jsxTemplate`。它接收可复用的静态结构和每次求值的动态字段。
分析器通过自动导入的绑定识别模板。普通节点仍按属性需求选择写入方式，静态挂载和封闭的简单挂载优先。

## Invariants

- 只替换自动导入的 jsx 和 jsxs，保留本地标识符、模块依赖、Fragment、展开与自动派生绑定。
- 开发模式的第四个参数只表示子节点是否静态。普通 JSX、自定义来源和手写调用不参与模板识别。
- 静态结构不持有组件状态或事件。动态字段按源码顺序求值，DOM 克隆按文档隔离。映射、SVG 和普通挂载从同一结构还原属性。
- 普通元素和组件使用同一套身份、订阅及卸载逻辑，模板回退时保留原属性和事件。
- 模块全部 JSX 属性名都能确定且只需普通属性写入时，工厂可省去表单、样式和 SVG 别名处理。
  展开属性或无法证明的名称沿用完整写入。同一 key 在不同入口间交替使用时，已启用的完整写入能力必须保留，以便清除旧属性。

## Evidence

- `crates/wake_compiler/tests/aot_dom.rs` 检查生产入口选型和状态读取。
- `npm/aot-dom/bench/production.mjs` 核对生产产物中不应出现的功能。

## Consequences

编译器和 JSX 运行时需同版升级，应用与预编译组件库一起重建。按加载路径分别比较实际传输体积。

## Validation

- `cargo test -p wake_compiler --test aot_dom`
- `cargo test -p wake_test --test aot_dom_conformance -- --include-ignored --test-threads=1`
- `node npm/aot-dom/bench/production.mjs target/debug/wake.exe`

## Supersedes

None.

## Removal plan

删除历史模板、按格式分派的工厂和旧样例。后续直接替换格式，同步更新编译管线缓存身份、运行包及组件库消费测试。
