# @crab-dev/aot-dom

## 0.5.0

No changes in this release.

## 0.4.3

No changes in this release.

## 0.4.2

No changes in this release.

## 0.4.1

No changes in this release.

## 0.4.0

### Minor Changes

- ade5977: 不可变 `keyed` 列表切换选中项时通过索引定位受影响的行。选中判断和索引使用相同的键比较规则。
  Lint 识别 `useList` 的读取依赖及稳定的写入和交换函数。
  
  普通应用可设置 `WAKE_DEV_CSS_HOT=1` 试用单个入口样式表的热替换。连续保存时保留原样式直到最新样式就绪。JavaScript 更新仍使用整页 Live Reload。
- f297c2c: 移除 `useEvent`。已有的 `useEvent(fn)` 可直接使用 `fn`。处理器会变更时，在事件回调内读取最新值。
  例如将 `useEvent(bind(readHandler))` 改为 `function forward(...args) { return readHandler().apply(this, args) }`。
  使用旧导出的预编译组件库需要同步迁移并重新构建。Lint 对其他模块导出的同名函数应用自定义 Hook 规则。

### Patch Changes

- d97c0bf: 改进开发服务器的源码调试。支持在 JSX 内联事件正文命中断点，在支持作用域映射的 Chrome 中查看可识别的状态值，单步调试时跳过框架依赖。CPU 采样的函数入口映射回源码声明。

## 0.3.0

No changes in this release.

## 0.2.0

### Minor Changes

- c3813ee: 这是一次不兼容的 0.x 更新。Wake 的 JSX、Docs、测试、Lint 和组件联邦已切换到 @crab-dev/aot-dom。旧的 React 配置、适配器和预设已移除。
  
  应用需安装同版本的 @crab-dev/aot-dom，使用 mount 和返回的清理函数管理组件，将配置段改为 [aot_dom]。组件测试和联邦入口分别改为 @crab-dev/wake/test/dom 和 @crab-dev/wake/federation/dom，Lint 预设改为 aot-dom@1。
  
  Wake Lint 和 Crab CSS 的 VS Code 扩展只启用 JavaScript 和 TypeScript 语言模式。命令行构建与 lint 继续处理 JSX 和 TSX 文件。
  
  组件中的筛选和汇总可以直接声明为普通常量。无依赖参数的 useEffect 和 useLayoutEffect 自动追踪同步读取，无关状态更新不再重复触发已有订阅。编译器和 JSX 运行时请一起升级。
  
  生产入口按需加载宿主模板实现。简单挂载可省去列表行的属性代理。模板只支持当前编译器生成的结构，升级时需要重建应用和预编译组件库。
