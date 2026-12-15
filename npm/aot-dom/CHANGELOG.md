# @crab-dev/aot-dom

## 0.3.0

No changes in this release.

## 0.2.0

### Minor Changes

- c3813ee: 这是一次不兼容的 0.x 更新。Wake 的 JSX、Docs、测试、Lint 和组件联邦已切换到 @crab-dev/aot-dom。旧的 React 配置、适配器和预设已移除。
  
  应用需安装同版本的 @crab-dev/aot-dom，使用 mount 和返回的清理函数管理组件，将配置段改为 [aot_dom]。组件测试和联邦入口分别改为 @crab-dev/wake/test/dom 和 @crab-dev/wake/federation/dom，Lint 预设改为 aot-dom@1。
  
  Wake Lint 和 Crab CSS 的 VS Code 扩展只启用 JavaScript 和 TypeScript 语言模式。命令行构建与 lint 继续处理 JSX 和 TSX 文件。
  
  组件中的筛选和汇总可以直接声明为普通常量。无依赖参数的 useEffect 和 useLayoutEffect 自动追踪同步读取，无关状态更新不再重复触发已有订阅。编译器和 JSX 运行时请一起升级。
  
  生产入口按需加载宿主模板实现。简单挂载可省去列表行的属性代理。模板只支持当前编译器生成的结构，升级时需要重建应用和预编译组件库。
