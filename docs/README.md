# Wake 中文文档

`docs/` 面向了解 JavaScript 或 TypeScript 的使用者，无需预先掌握 AOT DOM。正文按任务编写，参考按接口查询；
页面路径是公开 URL，导航顺序由 [navigation.toml](navigation.toml) 管理。

## 内容边界

| 阅读章节 | 内容来源 | 写作目的 |
| --- | --- | --- |
| 开始使用 | 首页与 start 入门页 | 了解 Wake、新建或接入项目 |
| 性能评估 | start/benchmark、start/dom-benchmark | 对比构建耗时、产物体积和框架的表格交互耗时 |
| 开发应用 | app 中的项目结构、开发和资源页面 | 启动服务，处理刷新、依赖和代理 |
| AOT DOM | app 中的组件指南、start/tour | 编译与挂载、状态更新和组件演示 |
| CSS | styles、reference/css-api | 样式提取、变量和动画 |
| 测试与验证 | testing | 函数、组件、浏览器与持续集成 |
| 构建与发布 | app 中的构建、库、部署、CI 页面 | 检查、优化和部署产物 |
| 集成与自动化 | integration | Node.js 脚本、远程组件和浏览器预览 |
| 文档站 | wake-docs | 页面、示例、界面和部署 |
| 参考与排错 | reference | 命令、配置、API、诊断与术语 |

原有公开文件路径保留，不为调整导航移动页面。拆出的教程从旧参考页链接，既有字段约束不能随文案简化丢失。
逐页处理记录见 [REWRITE-MAP.md](REWRITE-MAP.md)。
`site` 是本站展示组件，`examples` 是可执行示例，不进入导航。Crab UI 组件参考属于其自己的文档；
本目录只说明如何将其接入 Wake。编译器、性能门禁、临时目录与发布维护放在 engineering。

## 阅读与展示约定

顶栏左侧的 Crab Dev 菜单按产品名展示六个入口，Crab UI 在新标签页打开独立官网。五个空间共享一个站点和主题，每个空间有独立的首页、主导航、侧栏、上下篇和搜索范围。

| 产品 | 首页 | 内容 |
| --- | --- | --- |
| Wake | `/` | 开发服务器、构建、集成和性能 |
| AOT DOM | `/aot-dom` | 组件、编译演示和 DOM 实测 |
| CSS | `/css` | 样式、变量和 API |
| Crab UI | [ui.crab-dev.com](https://ui.crab-dev.com/) | UI 组件库 |
| Wake Test | `/test` | 测试环境、断言和 CI |
| Wake Docs | `/docs` | MDX、交互示例、主题和发布 |

Wake Test 和 Wake Docs 是 `@crab-dev/wake` 的导出子路径，安装命令使用父包。新增页面时在 `navigation.toml` 对应产品下登记，
并核对 `site/spaces.ts` 的路由归属。旧 URL 保留，跨产品链接按目标页面切换导航。Wake 的侧栏和上下篇按顶栏分为指南、集成、配置与 API、性能实测四个栏目。分包与缓存属于指南中的构建与优化，性能实测单独展示构建器基准。其他产品共用各自的精简目录。
当前页所在分组自动展开。其他分组支持键盘展开和焦点恢复。
搜索复用 Wake Docs 生成的索引，先筛选本产品的页面，再按相关性排序。修改 Docs 运行时的虚拟模块时需验证
`site/ui.tsx` 和 `site/ScopedSearch.tsx` 的页面渲染、键盘搜索和锚点跳转。

构建基准按构建器分别取中位数，排除预热，Next.js 单列。详表与 `site/northstar.ts`、`site/dom-results.ts` 同步版本、
机器和日期。交互数据按[框架基准说明](../npm/aot-dom/bench/js-framework-benchmark/README.md)复测。

首页只介绍构建工具。
AOT DOM 的 `/start/tour` 用同一个 Counter.tsx 串起解析 TSX、生成代码、首次挂载、写入状态和提交文本五步。
源码与教程共用。编译结果在省略模块包装和还原导入名后，保留 jsxs、回调里的 count() 和子节点中的 count。
解释每个设计选择。构建时区分固定结构和状态读取，挂载时为当前实例建立绑定，事件中读取最新值，
状态同步写入，微任务合并同一轮提交。这个例子只改原数字文本，按钮与固定文字保留，组件无需重新执行。
演示使用 AOT DOM，文档站所有脚本都不得包含 React 运行时。
进入视口后自动演示一次点击，提前操作取消自动点击。读者可选择步骤，暂停或重播，重播保留真实计数。
源码和编译结果共用一个展示区。生成代码时分步移动原有代码，依次讲解标签、事件、子节点，最后整理为
Counter.js 节选。中间画面只解释语法对应关系，不代表编译器的内部阶段，也不提供复制。允许逐步回看，
挂载和更新时继续高亮编译产物。预览里的绑定值始终跟随真实计数器，
切换步骤和重播都不会把它退回初始值。只有写入步骤回顾最近一次变化的前后值。
只有重置才重新挂载示例。减少动态效果时关闭自动播放，仍能逐步阅读和操作真实计数器。

页面描述用一句话说明用途，正文第一段解释适用场景。教程先展示完成结果，再按实际操作顺序给出文件、
命令和预期表现；补充解释放在操作之后，排错集中在末尾。长配置可折叠查看，但必需步骤应明确提示展开复制。
参考页保留签名、默认值、错误码和限制，按主题分节，避免用内部实现过程代替使用说明。

正文使用 16px 字号和 1.8 倍行高，桌面三栏整体最宽 1400px，常规正文最宽 800px。教程开头只展示一次完成结果。
次要说明不能依赖过小或过淡的文字。代码块保留文件名和复制入口，
仅在块内横向滚动；导航和本页目录在窄屏切换为现有移动界面。布局、链接、展开控件和键盘焦点应同时检查
桌面、手机及明暗主题。本站主题样式不得作用到 Demo 内容。

## 内容格式

Frontmatter 使用 TOML，至少声明 title、description、kind 和 status。kind 为 overview、tutorial、
guide、reference 或 component；状态依据实际能力，不因重写说明而升级。路由来自文件路径，不能添加
slug、group、group_order、order 等旧字段。非 hidden 页面必须在导航中恰好出现一次。

教程包含完成结果、准备条件、带文件名的完整代码、验证、常见错误和下一步。指南说明适用条件与验证方法；
参考页维护类型、默认值、限制和最小例子，并链接教程。全中文解释，英文仅保留必要的 API 名称和代码。
不要把参考表重复粘贴进每篇教程，不用实现历史、内部架构或无关维护门禁打断使用步骤。

西文和代码分别使用 Fontsource 的 Inter 5.3.2 与 JetBrains Mono 5.3.1 拉丁可变字体，文件与 OFL 许可在
`public/fonts/`。中文优先使用系统已安装的思源黑体、Noto Sans SC、苹方或微软雅黑。

## 本地验证

在仓库根运行。示例检查使用 Linux x64 或 arm64、Bash、Node.js、npm、Corepack 和系统 Chrome 或 Chromium。
非标准安装位置可设置 `CHROME_BIN`。先准备好仓库指定的 Yarn 版本和项目依赖。`docs:ui:test` 还需要本机 CLI 和测试宿主，首次构建见[工程测试说明](../engineering/TESTING.md)。`docs:examples` 自行安装发行版和最低版本的 Node，请保留 npm 平台可选依赖。

```bash
corepack yarn docs:check
corepack yarn docs:ui:test
corepack yarn docs:build
corepack yarn docs:examples
```

- `docs:check` 校验 Frontmatter、导航、引用、配置字段、站内链接和搜索。
- `docs:ui:test` 检查文档运行时、控件与站点交互。`docs:build` 生成 `docs-dist`，检查运行时依赖。
- `docs:examples` 在临时目录用独立的 npm 锁文件安装发行版，再从当前 MDX 提取示例。主仓库的 PnP 钩子和本地 CLI 覆盖变量不参与消费测试。Polyfill 另用相同的包内容验证 strict PnP。
- 文档 CI 在现有站点构建之后执行 `node scripts/docs/run-examples.mjs docs-dist`。失败时先看场景名和报错的源码位置。只复测某条路径时，例如 `node scripts/docs/run-examples.mjs docs-dist cache`。单项模式不能替代完整覆盖检查。

### 如何看验证结果

| 检查 | 能发现的问题 | 验证边界 |
| --- | --- | --- |
| [检查器反例](../scripts/docs/examples/guards.test.mjs) | 参数类型错误、非法 CLI 枚举、未接入场景的中文文件名和无标题脚本 | 反例必须被拒绝，正常示例随后单独验证 |
| [代码与命令](../scripts/docs/examples/contracts.mjs) | 导入、实参、返回值、JSX、类型声明与命令选项错误 | JS、TS 和 TSX 按整段检查。缺少业务代码的节选只补充所需上下文。Bash 用 `bash -n`，可提取的 Wake 命令把参数传给发行版 CLI 并追加 `--help`，检查参数解析 |
| [发布与测试](../scripts/docs/examples/release.mjs) | 失败返回 0、报告缺失、包入口遗漏、声明退化 | 在 Node 22.14.0 和当前 Node 运行两种测试脚本，先让断言失败再恢复。用本地 tarball 做离线安装，再用包名验证 ESM、CommonJS 和类型 |
| [测试环境](../scripts/docs/examples/testing.mjs) | 用例漏跑、运行环境与教程不符 | 在 V8 中验证固定浏览器版本的配置可读，再用系统 Chromium 检查自动发现与显式指定的浏览器测试 |
| [浏览器场景](../scripts/docs/examples/check.mjs) | 挂载、样式、缓存、热更新和事件行为异常 | Chromium 实际访问构建结果，覆盖交互和计算样式。Docs 截图检查两种主题与两种视口 |
| [项目集成](../scripts/docs/examples/integrations.mjs) | 工作台挂载路径、远程类型、资源交付和清理异常 | 使用回环地址和本地资源。生产 HTTPS 锁需要受信任的部署，自动化覆盖了无 remote 时拒绝生成锁的分支 |

文件场景数表示代码已接入对应项目。一个应用可能同时使用多个文件。类型检查、命令解析和运行时结果分别记账。含占位符的用法、生产发布、第三方服务、PowerShell 与历史跑分不作为 Linux 上的可执行脚本。

### 新增和修改示例

1. 完整文件使用语言和相对路径，如 `tsx title="src/Counter.tsx"`。同名文件属于各自的教程，测试脚本会隔离不同页面上的同名测试文件。标为节选时要写明缺少的导入、外部服务或前置文件。
2. 在 [blocks.mjs](../scripts/docs/examples/blocks.mjs) 的 `projects` 中登记成组文件，或用 `sample`、`sections` 读取单个文件或多个配置段。用 [check.mjs](../scripts/docs/examples/check.mjs) 或 [integrations.mjs](../scripts/docs/examples/integrations.mjs) 构造项目并断言结果。仅写入文件不能证明运行正确，入口要真正引用它。新增测试需提供依赖和可观察的断言。
3. 示例采用临时目录。文本快照和示例站截图先创建基线，再以校验模式重跑，验证的是快照流程和同环境可重复性。不会自动更新仓库中经过审核的基线。交互 Demo 要在 [site.mjs](../scripts/docs/examples/site.mjs) 中登记浏览器行为，检查按钮、文本、节点身份或计算样式。
4. 无标题脚本也需接入场景。使用 `snippets(page, lang, count)` 提取同一页的片段，数量变化时逐条核对。参考[上下文示例](../scripts/docs/examples/excerpts.mjs)补全项目。确实依赖宿主或仅展示类型时，在 `contextual` 中登记数量并补上类型上下文。JSON、TOML、YAML 分别解析，示意编译产物与 GitHub Actions 工作流只查语法。
5. 发行版升级时，在临时目录更新 [示例清单和锁文件](../scripts/docs/examples/package.json)，同步安装、Polyfill 和 Federation 的版本约束并跑完整矩阵。`node scripts/docs/run-examples.mjs --measure` 可独立复测性能，保存原始 JSON、环境和输入输出摘要，比较前核对版本及计时口径。

历史手工验证范围见[示例说明](../fixtures/docs-handbook/README.md)和[验证记录](../fixtures/docs-handbook/VALIDATION.md)。
