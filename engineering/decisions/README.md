# Wake 架构决策记录

本目录保存长期有效的架构决策。源码和测试仍是实现事实；ADR 说明为何选择某种架构、它保护哪些
不变量，以及未来如何替换它。ADR 文件中的状态和关系是唯一事实源；下方索引只是由架构检查器验证的
路由视图，不另设 JSON 清单。

## 入口与读取方式

会改变 crate/产品所有权、依赖方向、缓存身份、并发或发布事务、公共编译/运行时契约的任务，自动使用
`.agents/skills/architect-wake/SKILL.md`。Skill 先读取本页，按领域定位 ADR，再读取命中的当前决策及其
直接 `Supersedes`/`Amends` 关系；不默认遍历全部历史记录。

每份 ADR 只属于一个主领域。领域用于路由，不表示代码目录，也不取代 ADR 内的证据与边界说明。

## 决策索引

<!-- ADR-INDEX:START -->
### governance

- [ADR 0001: 将架构演进变为可执行闭环](0001-architecture-evolution-loop.md) — `superseded`
- [ADR 0044: 以 Skill 与验证索引路由架构决策](0044-architecture-decision-routing.md) — `accepted`

### compiler

- [ADR 0003: 明确编译器阶段和壳层依赖](0003-compiler-and-shell-boundaries.md) — `accepted`
- [ADR 0023: Closure 风格压缩管线所有权](0023-closure-style-minifier-pipeline.md) — `accepted`
- [ADR 0024: Linker-proven barrel and trivial-module compaction](0024-linker-proven-barrel-compaction.md) — `accepted`
- [ADR 0033: Structured module emit provenance](0033-structured-module-emit-provenance.md) — `accepted`
- [ADR 0042: Linker-owned `export *` resolution](0042-linker-owned-export-star-resolution.md) — `accepted`
- [ADR 0043: React 单模块编译边界](0043-react-module-compiler-boundary.md) — `accepted`
- [ADR 0049: Wake 原生 lint 产品边界](0049-native-lint-product.md) — `proposed`
- [ADR 0050: 原生单文件 lint 核心](0050-native-single-file-lint-core.md) — `accepted`
- [ADR 0051: lint 文本修复与源码替换事务](0051-lint-source-fix-transactions.md) — `accepted`
- [ADR 0052: lint 有效配置与规则参数所有权](0052-lint-effective-configuration.md) — `accepted`
- [ADR 0053: lint 复用原生语义事实](0053-source-semantic-facts-for-lint.md) — `accepted`
- [ADR 0054: lint 控制流 completion 事实](0054-lint-control-flow-completions.md) — `accepted`
- [ADR 0055: 按内容寻址的 lint 诊断缓存](0055-content-addressed-lint-cache.md) — `accepted`
- [ADR 0056: 显式 lint 抑制基线](0056-lint-suppression-baselines.md) — `accepted`
- [ADR 0057: 带版本的 lint 项目上下文](0057-versioned-lint-project-context.md) — `accepted`
- [ADR 0058: lint 文件监听与结果生命周期](0058-lint-watch-lifecycle.md) — `accepted`
- [ADR 0059: 有界 lint 文件并行执行](0059-bounded-lint-file-execution.md) — `accepted`
- [ADR 0060: 原始类型符号身份](0060-source-type-symbol-identities.md) — `accepted`
- [ADR 0061: 显式 lint 全局绑定](0061-explicit-lint-global-bindings.md) — `accepted`
- [ADR 0062: 原生调用执行路径事实](0062-native-call-execution-paths.md) — `accepted`
- [ADR 0063: lint 模块图快照与项目分析](0063-lint-module-graph-snapshots.md) — `accepted`
- [ADR 0064: 原生 lint 类型服务](0064-native-lint-type-service.md) — `proposed`
- [ADR 0065: Wake lint 独立扩展 SDK](0065-lint-extension-sdk.md) — `accepted`
- [ADR 0066: lint 宿主环境集合与版本身份](0066-lint-host-environments.md) — `accepted`
- [ADR 0067: 顶层 ambient 值绑定投影](0067-top-level-ambient-value-projection.md) — `accepted`
- [ADR 0068: 无损 ECMAScript 字符串值](0068-lossless-ecmascript-string-values.md) — `proposed`
- [ADR 0072: 显式授权的 lint 第三方规则宿主](0072-lint-third-party-rule-host.md) — `proposed`
- [ADR 0095: AOT DOM 客户端编译与原生组件契约](0095-aot-dom.md) — `accepted`
- [ADR 0096: AOT DOM 更新依赖](0096-aot-dom-update-dependencies.md) — `proposed`
- [ADR 0097: AOT DOM 自动派生与副作用订阅](0097-aot-dom-automatic-derivations.md) — `accepted`
- [ADR 0098: AOT DOM 生产入口按需引入宿主模板](0098-aot-dom-factory-selection.md) — `proposed`
- [ADR 0100: AOT DOM 组件值语义与安全重构](0100-aot-dom-authoring.md) — `proposed`
- [ADR 0116: AOT DOM 列表的可中断提交](0116-aot-dom-progressive-list.md) — `proposed`
- [ADR 0117: AOT DOM 可编辑记录的宿主模板](0117-aot-dom-record-templates.md) — `proposed`
- [ADR 0118: Rust 单模块转换与借用边界](0118-rust-transforms.md) — `proposed`
- [ADR 0119: 共享浏览器目标和 ECMAScript 能力数据](0119-browser-targets.md) — `proposed`
- [ADR 0120: 按模块使用情况加载 ECMAScript 补丁](0120-usage-polyfills.md) — `proposed`
- [ADR 0125: 组件样式跟随模块](0125-component-module-styles.md) — `proposed`

### build

- [ADR 0008: 分离 Node 库打包与 Web 应用构建](0008-node-library-bundle.md) — `accepted`
- [ADR 0013: 新增原生组件库产品边界](0013-native-component-library.md) — `proposed`
- [ADR 0026: Wake-owned failure-atomic output publication](0026-owned-failure-atomic-output-publication.md) — `accepted`
- [ADR 0027: BuildSession owns product compilation and engine lifetime](0027-build-session-ownership-and-lifetime.md) — `accepted`
- [ADR 0028: BuildGeneration owns coherent product publication](0028-build-generation-ownership-and-observation-cache.md) — `accepted`
- [ADR 0030: 普通开发更新采用诚实的 Live Reload 能力边界](0030-live-reload-capability-boundary.md) — `accepted`
- [ADR 0034: Transactional persistent-cache boundary](0034-transactional-persistent-cache-boundary.md) — `accepted`
- [ADR 0036: Input-disjoint exact-output transactions](0036-input-disjoint-exact-output-transactions.md) — `accepted`
- [ADR 0037: Typed development watches and isolated candidate generations](0037-typed-development-watch-and-candidate-generations.md) — `accepted`
- [ADR 0039: Owned immutable generated-input overlay](0039-owned-immutable-filesystem-overlay.md) — `accepted`
- [ADR 0045: Isolated incremental candidate sessions](0045-isolated-incremental-candidate-sessions.md) — `accepted`
- [ADR 0069: 原生构建活动与卡顿诊断](0069-live-build-progress-diagnostics.md) — `accepted`
- [ADR 0070: 构建归属、诊断上下文与步骤统计](0070-build-scoped-progress-context.md) — `accepted`
- [ADR 0076: 开发与生产共享 HTML 模板生成](0076-shared-html-template-generation.md) — `accepted`
- [ADR 0077: 原生开发代理流与升级连接](0077-development-proxy-streams.md) — `accepted`
- [ADR 0078: 原生 Worker 与静态资源 URL](0078-native-worker-resource-urls.md) — `accepted`
- [ADR 0079: 同步 ESM 库输出与源码映射组合](0079-synchronous-esm-bundle-and-affixes.md) — `accepted`
- [ADR 0081: PnP 包内静态资源边界](0081-pnp-package-resource-boundaries.md) — `accepted`
- [ADR 0082: 组件扫描导出按需加载函数](0082-component-scan-loaders.md) — `accepted`
- [ADR 0084: 浏览器内存构建与预览发布](0084-browser-preview-builds.md) — `accepted`
- [ADR 0089: 开发会话复用已验证的 Worker 产物](0089-validated-worker-artifacts.md) — `accepted`
- [ADR 0090: 开发服务的可选 Worker 磁盘缓存](0090-dev-worker-disk-cache.md) — `accepted`
- [ADR 0093: Crab CSS 模块的持久缓存复用边界](0093-module-cache-with-crab-css.md) — `accepted`
- [ADR 0094: 面向浏览器跨版本缓存的生产分包](0094-browser-cache-stable-chunks.md) — `proposed`
- [ADR 0099: npm 包的单份 TypeScript 模块构建](0099-typescript-library-modules.md) — `proposed`
- [ADR 0101: 按构建阶段限制模块缓存记录数](0101-module-cache-stage-budgets.md) — `accepted`
- [ADR 0105: 可选的入口样式热替换](0105-entry-style-update.md) — `accepted`
- [ADR 0113: 大构建缓存的有界增量提交](0113-bounded-cache-deltas.md) — `proposed`
- [ADR 0121: 单一所有者的并行构建运行时](0121-actor-runtime.md) — `proposed`
- [ADR 0122: 递归车间与事件驱动的时间预算](0122-recursive-pipeline.md) — `proposed`
- [ADR 0123: 统一数据流执行器与独立读写任务](0123-unified-dataflow-engine.md) — `proposed`
- [ADR 0124: 组件库导出的 CSS 变量元数据](0124-library-css-variables.md) — `proposed`
- [ADR 0126: 编译会话的输入验证、语义复用与发布](0126-compiler-session.md) — `proposed`

### css-editor

- [ADR 0004: 确定样式运行时所有权并限定 Docs CSS 桥接](0004-style-runtime-and-docs-css-bridge.md) — `accepted`
- [ADR 0005: 将抽取样式变为分块所有的产物](0005-chunk-owned-style-artifacts.md) — `accepted`
- [ADR 0006: 将 Crab CSS 设为唯一公共 CSS-in-JS 契约](0006-crab-css-public-contract.md) — `accepted`
- [ADR 0007: 在编辑器产品下层拥有 CSS 语言智能](0007-css-language-intelligence.md) — `accepted`
- [ADR 0009: 将语义绑定作为编辑器高亮的唯一权威](0009-semantic-css-highlighting.md) — `accepted`
- [ADR 0010: 由 wake_css 统一拥有所有 CSS 语法](0010-shared-css-syntax-tree.md) — `accepted`
- [ADR 0012: 显式标记跨模块 token 结构为不可变](0012-explicit-immutable-token-values.md) — `accepted`
- [ADR 0014: 为嵌入式 CSS 值赋予主题感知的语义标识](0014-theme-aware-css-semantic-values.md) — `accepted`
- [ADR 0015: 将自动补全触发器限定在嵌入式 CSS 内](0015-scope-embedded-css-completion-triggers.md) — `accepted`
- [ADR 0035: Parser-owned Crab runtime resolution](0035-parser-owned-crab-runtime-resolution.md) — `accepted`

### docs

- [ADR 0002: 分离 Wake Docs 运行时界面并强制执行内容契约](0002-docs-runtime-and-content-contracts.md) — `accepted`
- [ADR 0018: 通过隔离的应用挂载聚合 Docs 工作区](0018-docs-workspace-aggregation.md) — `accepted`
- [ADR 0031: Wake Docs 统一页面身份、语法所有权与源码溯源](0031-docs-page-identity-and-source-provenance.md) — `accepted`
- [ADR 0038: Docs generation directory transaction](0038-docs-generation-transaction.md) — `accepted`
- [ADR 0041: Cross-process Docs generation transaction](0041-cross-process-docs-generation-transaction.md) — `accepted`
- [ADR 0046: Docs 开发按访问构建页面与演示](0046-docs-development-demand-bundles.md) — `accepted`
- [ADR 0047: Docs 能力与可覆盖展示接口](0047-docs-rendering-interfaces.md) — `accepted`
- [ADR 0071: Docs Demo 浏览器视觉回归](0071-docs-demo-visual-regression.md) — `accepted`
- [ADR 0103: Wake Docs 入口与按需页面数据](0103-docs-registry.md) — `proposed`

### federation

- [ADR 0025: Wake-native federation contract and identity boundary](0025-wake-native-federation-contract.md) — `accepted`
- [ADR 0029: Node contracts and Federation control stay product-owned](0029-node-contract-and-federation-control-ownership.md) — `accepted`
- [ADR 0032: Federation 开发快照使用浏览器租约与有界竞态窗口](0032-federation-development-snapshot-leases.md) — `accepted`
- [ADR 0040: Parser-owned frozen declaration graph](0040-parser-owned-frozen-declaration-graph.md) — `accepted`
- [ADR 0087: Federation 生产资源预检策略与启动队列](0087-federation-production-preflight.md) — `accepted`
- [ADR 0092: 独立发布 Federation 容器](0092-standalone-federation-build.md) — `accepted`
- [ADR 0104: URL 组件工厂与挂载作用域](0104-federation-component-factories.md) — `proposed`
- [ADR 0107: Federation 浏览器请求的同源凭据](0107-federation-same-origin-credentials.md) — `accepted`
- [ADR 0108: Federation 动态分块按需并行预检](0108-federation-dynamic-preflight.md) — `proposed`
- [ADR 0111: Federation 校验正文的页面内复用](0111-federation-verified-bodies.md) — `proposed`
- [ADR 0112: Federation 生产资源调度与压缩发布](0112-federation-delivery.md) — `proposed`

### testing

- [ADR 0019: 拥有原生 JavaScript 测试运行时](0019-native-test-runtime.md) — `superseded`
- [ADR 0020: 拥有以 React 为先的浏览器测试运行时](0020-react-browser-test-runtime.md) — `accepted`
- [ADR 0048: Windows 发布浏览器采用已审查主版本清单](0048-windows-browser-reviewed-majors.md) — `accepted`
- [ADR 0073: Windows 与 Linux 浏览器证据纳入已审查主版本 155](0073-reviewed-browser-major-155.md) — `accepted`
- [ADR 0074: Windows 浏览器证据纳入已审查主版本 156](0074-reviewed-windows-browser-major-156.md) — `accepted`
- [ADR 0075: Wake Test 工程控制与可信统计](0075-test-engineering-controls.md) — `accepted`
- [ADR 0080: Linux 156 与 macOS arm64 157 浏览器镜像准入](0080-reviewed-linux-156-macos-arm64-157.md) — `accepted`
- [ADR 0083: Linux 157 浏览器镜像准入](0083-reviewed-linux-browser-major-157.md) — `accepted`
- [ADR 0086: Windows 157 与 macOS Intel 浏览器运行器修复](0086-windows-157-and-macos-intel-browser.md) — `accepted`
- [ADR 0088: macOS arm64 的 Chrome 158 镜像准入](0088-reviewed-macos-arm64-browser-major-158.md) — `accepted`
- [ADR 0091: Linux x64 的 Chrome 158 镜像准入](0091-reviewed-linux-browser-major-158.md) — `accepted`
- [ADR 0102: Windows x64 与 macOS Intel 的 Chrome 158 镜像准入](0102-reviewed-windows-macos-intel-browser-major-158.md) — `accepted`
- [ADR 0106: Windows x64 的 Chrome 159 镜像准入](0106-reviewed-windows-browser-major-159.md) — `accepted`
- [ADR 0109: macOS arm64 的 Chrome 159 镜像准入](0109-reviewed-macos-arm64-browser-major-159.md) — `accepted`
- [ADR 0110: macOS Intel 的 Chrome 159 镜像准入](0110-reviewed-macos-intel-browser-major-159.md) — `accepted`

### node-release

- [ADR 0011: 由产品拥有自动包发布流程](0011-release-automation.md) — `accepted`
- [ADR 0021: 用根级本地链接拥有平台 optional 包](0021-local-platform-package-links.md) — `superseded`
- [ADR 0022: Yarn PnP 权威与 npm 经典解析兼容](0022-yarn-pnp-ownership.md) — `accepted`
- [ADR 0085: 由 Changesets 管理 Wake npm 版本](0085-changesets-npm-release.md) — `accepted`
- [ADR 0114: 独立的 npm 构建发行包](0114-optional-build-only-distribution.md) — `proposed`

### cli

- [ADR 0016: 交互式终端控制台契约](0016-interactive-terminal-console.md) — `accepted`
- [ADR 0017: 带源码位置的终端诊断](0017-source-located-terminal-diagnostics.md) — `accepted`
- [ADR 0115: Rust 统一实现 Wake 命令行](0115-single-native-cli.md) — `accepted`
<!-- ADR-INDEX:END -->

索引必须覆盖除 `0000-template.md` 外的每份 ADR，且每份恰好出现一次。条目的编号、标题、文件名和状态
必须与 ADR 一致；领域内按编号升序排列。`superseded` 与 `rejected` 记录仍留在索引中，以保存可发现的
决策历史。

## 生命周期

允许的状态值：

- `proposed`：决策尚在验证，不能作为已实施边界的权威；
- `accepted`：决策已采纳并反映在仓库中；
- `superseded`：整份决策的当前权威已转移到后续 ADR；
- `rejected`：已评估但未采纳。

决策状态与产品成熟度分离。实验性产品只要其当前实现边界已被采纳，ADR 仍应为 `accepted`，并在正文
单独记录产品成熟度。`proposed` ADR 可以进入索引，但在转为 `accepted` 前不能激活 `Supersedes`、
`Amends` 或机器边界引用。

## 关系格式

`## Supersedes` 是必需章节，只表示完整替代。无替代时内容必须恰为 `None.`；有替代时逐行使用：

```md
- [ADR 0001](0001-architecture-evolution-loop.md)
```

被完整替代的旧 ADR 必须改为 `superseded`，并在头部添加唯一反向链接：

```md
- Superseded by: [ADR 0044](0044-architecture-decision-routing.md)
```

仍然有效、但局部约束被改变的 ADR 使用可选 `## Amends`；它必须位于 `## Supersedes` 与
`## Removal plan` 之间，每条关系必须写明非空范围：

```md
- [ADR 0025](0025-wake-native-federation-contract.md): decision 15 的开发快照保留边界
```

被修订的 ADR 保持 `accepted`，并在头部为每个修订者添加一条反向链接：

```md
- Amended by: [ADR 0032](0032-federation-development-snapshot-leases.md)
```

背景依赖、延伸或相关资料只放在正文，不创建 `Depends on`/`Related` 关系。`Supersedes` 与 `Amends`
以及头部反向链接必须互相一致；同一 ADR 对不能同时使用两种关系。

## 新建与更新规则

基于 `0000-template.md` 新建连续编号的 ADR。必需章节各出现一次，并按 `Context`、`Decision`、
`Invariants`、`Evidence`、`Consequences`、`Validation`、`Supersedes`、可选 `Amends`、`Removal plan`
排列。上下文变化后不重写旧决策的论证；用新的 ADR 完整替代或定点修订，并维护索引和双向关系。

`corepack yarn architecture:check` 验证编号、日期、状态、章节顺序、关系闭合、索引覆盖，以及机器边界策略
只引用 `accepted` ADR。
