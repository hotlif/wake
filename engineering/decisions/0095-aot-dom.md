# ADR 0095: AOT DOM 客户端编译与原生组件契约

- Status: accepted
- Date: 2026-12-11

## Context

现有 JSX 默认绑定、Docs 展示、浏览器测试、Lint 和 Federation 共同依赖 React。将这些入口作为一次破坏性迁移处理，避免同一个组件存在两种状态、事件和挂载语义。生成代码的增长、首屏加载和交互延迟均属性能成本。

## Decision

选择 @crab-dev/aot-dom 作为 Wake 自带的唯一客户端组件模型。组件和自定义 Hook 使用普通函数。
Parser 继续负责 JSX 文法、静态结构和 helper 名称。wake_aot_dom 基于 AST 和已解析的符号事实生成确定性的读取、派生和绑定计划，提供可复用的成本比较，不接触文件、产品配置、缓存或模块解析。
wake_ecma_minify 在原有 typed lowering 中将计划落实为节点，沿用同一套优化、代码生成和 Source Map。模块图、加载根及跨分块位置仍归 Bundler。禁止为 AOT 重解析完整模块或复制整棵树。
运行包按功能提供原生 DOM 挂载、动态绑定和作用域清理。生产模式下，仅含单一具名挂载导入与一次无属性、无行为的静态 HTML 树挂载的模块可由 Parser 选择 mountStatic 和 jsxStatic。两个 helper 共用无状态的 @crab-dev/aot-dom/static 子入口，保留本地绑定名，同步更新静态依赖记录。这个入口不持有组件或 Context 身份。存在其他语句或求值行为时回退。移除原 React 配置、兼容处理、测试适配、版本矩阵、专用 lint 预设、平台依赖和 Federation 组件适配。普通 ECMAScript 包解析保持通用。
Docs 使用函数型 UI 和原生控件，共享 AOT DOM 及其 JSX 入口。Wake Test 使用 test/browser，在隔离的 V8 环境运行逻辑测试，在浏览器运行组件测试。Federation 的宿主渲染边界使用同一套 AOT DOM 入口。将第九个包纳入固定版本组。

## Invariants

- 同步状态写入，事件局部快照保持 JavaScript 语义。组件实例和 Hook 调用位置隔离，DOM 在微任务内合并提交。销毁后不再运行待提交的更新。
- 只有求值次数、顺序、作用域、身份和生命周期等价的候选可参与比较。先去除劣势候选，再按加载和执行区域排序。共享代码不提前加载尚未访问的功能。
- 默认不增加首屏请求和字节预算。热点增长需要可量化的操作或分配收益，并受累计预算约束。未知、溢出和同分保持原实现。实际压缩与性能测量用于验证，机器负荷不能改变产物。
- 配置、测试与类型入口不再提供 React 专属兼容层。Wake 的 VS Code 扩展只订阅 JavaScript 和 TypeScript 文档。编译、CLI lint 和依赖分析继续按文件扩展名识别 JSX/TSX。历史 ADR 与归档发行记录保留原义。

## Evidence

- crates/wake_aot_dom、crates/wake_ecma_minify、crates/wake_compiler/tests 覆盖成本选择、作用域和产物。
- npm/aot-dom、npm/wake、crates/wake_docs、crates/wake_test 覆盖运行与消费边界。

## Consequences

旧应用需迁移 imports、配置、组件及测试。失去对原组件生态的直接兼容，应用可以单独度量生成代码、首次挂载及交互成本。JSX 自动导入仍是结构传递协议，不包含原渲染器。后续跨文件特化需单独验证模块身份和缓存失效。

## Validation

- cargo test -p wake_aot_dom -p wake_compiler -p wake_ecma_minify --offline
- yarn architecture:test
- yarn architecture:check
- yarn workspace @crab-dev/aot-dom test

## Supersedes

None.

## Amends

- [ADR 0002](0002-docs-runtime-and-content-contracts.md): Docs 默认界面与工作台采用原生控件和 AOT DOM。
- [ADR 0020](0020-react-browser-test-runtime.md): 测试适配器改为 test/browser，删除 React 版本、act、StrictMode、hydration 及相应报告字段，保留进程和浏览器隔离。
- [ADR 0025](0025-wake-native-federation-contract.md): 决策 8 的宿主组件一致性组改用 AOT DOM 三个入口，隔离模式仍持有独立的根。
- [ADR 0043](0043-react-module-compiler-boundary.md): 扩展编译前端为 AOT DOM，JSX 默认目标和开发入口改为对应 DOM 包，通用单模块 façade 继续复用相同后端。
- [ADR 0046](0046-docs-development-demand-bundles.md): 按访问开发的外壳持有 DOM 包与 JSX 两个子入口，站点上下文隔离和失败重试不变。
- [ADR 0047](0047-docs-rendering-interfaces.md): 展示接口仅接受函数组件，默认展示和 Components 工作台不再引入 React 组件库。
- [ADR 0062](0062-native-call-execution-paths.md): Hook 检查使用 AOT DOM 绑定身份，控制流与语义事实的所有权不变。
- [ADR 0085](0085-changesets-npm-release.md): 固定版本组增加 @crab-dev/aot-dom，九个包同版构建、审计和发布。

## Removal plan

随迁移移除旧入口和依赖，不保留双渲染器、隐式适配层或原生包别名。
