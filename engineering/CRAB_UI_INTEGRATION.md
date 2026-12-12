# UI 组件工程集成

本文记录 Wake 文档站与 Components 工作台的集成边界。项目目录只描述当前仓库，业务项目可自行组织。

## 集成边界

- Docs、Demo 与工作台的组件采用普通函数，使用 `@crab-dev/aot-dom` 的 JSX 类型和挂载语义。
- 工作台使用原生控件和随 Wake 分发的函数组件。页面与预览在各自的运行环境内共享 AOT DOM 及其
  `jsx-runtime` 和 `jsx-dev-runtime` 入口。不要从本机绝对路径导入组件源码。
- 编译期 CSS-in-JS 入口为 `@crab-dev/css`。普通样式表沿用现有 CSS 管线。

## 当前文档站依赖

首页、流程图、任务卡片和提示块由 [站点组件](../docs/site/components.tsx) 实现。
主题样式集中在 [theme.css](../docs/site/theme.css)，Demo 外层由
[preview.tsx](../docs/site/preview.tsx) 提供。页面可直接复用这些函数组件。
根项目和 Wake 主包都显式声明 `@crab-dev/aot-dom`。版本以各自的清单和锁文件为准，
组件边界见 [ADR 0095](decisions/0095-aot-dom.md)。

## 自动样式发现

Wake loader 只对满足以下条件的入口启用组件样式发现：

1. 最近包根的 `package.json#name` 匹配 `@crab-dev/rc-*`；
2. 文件是包根、`esm/` 或 `cjs/` 下受支持的公开 `index` 入口；
3. 同包存在 `css/index.css`。

loader 把 CSS 作为普通模块加入依赖图，因此开发注入、生产抽取、资源改写、顺序和缓存失效复用
标准 CSS 管线。内部实现文件、业务源码和其他第三方包不能触发这项行为。

## 已发布组件的 CSS 兼容边界

对不可修改的旧归档，只有已验证身份的 `@crab-dev/rc-*` 公开入口中由 parser 记录的静态
ESM/CJS 请求，才可以把旧 CSS runtime 的解析目标映射到 `@crab-dev/css`。loader 不修改源码，
模块记录、缓存和代码生成保留原始 specifier 与 kind。业务源码、组件内部文件和动态 import 不映射。
具体条件见 [ADR 0035](decisions/0035-parser-owned-crab-runtime-resolution.md)。

Yarn PnP 按发起请求的包检查依赖。项目应显式声明所需依赖，不能依赖 hoist 或隐式顶层 fallback。
本仓库的文档站无需为组件归档补充 `packageExtensions`。

## 发布与验证

组件集成变更可通过下列命令核对页面、生产构建与隔离安装。

```powershell
corepack yarn docs:check
corepack yarn docs:build
corepack yarn pnp:components:check
```

PnP 门禁从本地 tarball 建立隔离安装。fixture 直接依赖 Wake 和 AOT DOM，检查独立工作台与
聚合工作区的生产输出，包括带内容哈希的入口和样式、HTML 引用、工作台控件导出与样式选择器，
以及工作区清单和独立入口。检查脚本见
[check-components-pnp.mjs](../scripts/conformance/check-components-pnp.mjs) 与
[components-runtime-smoke.mjs](../scripts/conformance/components-runtime-smoke.mjs)。

组件导出检查只验证打包后的函数入口。明暗主题、键盘、移动视口与 portal 的实际交互需要浏览器验证。
