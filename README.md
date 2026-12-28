# Wake

Wake 为 JavaScript、TypeScript 和 AOT DOM 项目提供编译、构建和开发服务器，也提供配套的样式、测试、
组件包构建和文档站能力。可以使用 CLI，也可以通过带 TypeScript 类型的 Node.js API 集成到脚本。

项目当前为 Beta。CSS-in-JS、Wake Test、库构建和低层实验 API 有各自的实验性边界，
团队项目请锁定版本，并验证自己的依赖、类型检查和生产构建。

## 从任务开始

- [创建 AOT DOM 应用](docs/start/create-aot-dom-app.mdx)：完整入口、配置、样式和类型检查。
- [接入现有项目](docs/start/existing-project.mdx)：核对插件、别名、资源和代理。
- [编写样式](docs/styles/overview.mdx)：普通 CSS 或构建期 CSS-in-JS。
- [编写测试](docs/testing/overview.mdx)：逻辑断言、AOT DOM 交互和浏览器环境。
- [构建组件库](docs/app/library.mdx)：ESM、CJS、声明和可选样式。
- [建设文档站](docs/wake-docs/overview.mdx)：MDX、Demo、Props API 和自定义展示组件。
- [进阶集成](docs/integration/overview.mdx)：Node API 与浏览器 Federation。

## 安装与运行

运行发布包需要 Node.js `>=22.14 <27`，组件教程使用同一版本的 Wake 和 AOT DOM。普通使用无需安装 Rust。

```bash
npm install @crab-dev/aot-dom
npm install --save-dev --save-exact @crab-dev/wake
npm install --save-dev typescript
```

按[快速开始](docs/start/create-aot-dom-app.mdx)创建配置和入口后运行：

```bash
npx wake dev .
npx wake build --outdir dist
```

独立应用默认尝试模块热替换，无法安全替换时回退到整页刷新（Live Reload）。生产输出交给自己的静态服务器。
Wake 默认执行内置 TypeScript 检查，项目可保留 `tsc --noEmit` 做完整校验。npm node_modules 与 Yarn 4 PnP 的选择见[安装说明](docs/start/install.mdx)。

## 文档与源码贡献

用户文档从 [Wake 首页](docs/index.mdx)阅读。贡献者可从[工程目录](engineering/README.md)定位模块，按[路线图](engineering/ROADMAP.md)选择任务，
再查阅[测试与门禁](engineering/TESTING.md)。首次检出后，先运行 `corepack yarn install --immutable`
和 `corepack yarn npm:build`，生成三个 npm 包的 `dist/`，再运行 Rust 测试或类型检查。
只构建文档站时，安装依赖后可直接运行 `corepack yarn docs:build`。该命令会先构建本地
CSS、AOT DOM 和 Wake 模块，再将站点输出到 `docs-dist/`。

影响 npm 用户的变更随代码提交 `corepack yarn changeset` 生成的说明，选择受影响的公共包及
patch、minor 或 major。CI 会汇总为面向 `canary` 的 Release PR。维护者核对版本和变更日志后合并，
由 CI 完成构建、发布和打标签。发布与重试步骤见[发布门禁](engineering/TESTING.md#6-发布门禁)。

```bash
corepack yarn docs:check
corepack yarn docs:build
```

文档保留已有公开 URL；示例使用当前工作树实现，实验性能力不因示例通过而变为稳定接口。

## License

Wake 采用 [MIT 许可证](LICENSE)。
