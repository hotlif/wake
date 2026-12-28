# @crab-dev/wake-polyfill

使用 `npm install @crab-dev/wake-polyfill` 安装。升级时请替换旧包名及手写的子路径导入。

在使用 Wake 的应用中将 `@crab-dev/wake-polyfill` 声明为运行时依赖。本地开发可使用 `file:../wake/npm/wake-polyfill`，按实际位置调整路径。在应用的 `wake.config.toml` 中启用：

```toml
browserslist = ["chrome 70"]

[env]
polyfill = "usage"
```

默认关闭，可显式设置为 `false`。请提供浏览器目标，空目标集不会引入补丁。
例如，目标为 Chrome 70 时，`[2, 1].toSorted()` 触发 `@crab-dev/wake-polyfill/es.array.to-sorted`，`Array.prototype.includes` 已可用。补丁同步先于使用它的模块执行。仅异步页面需要的补丁可随该页面加载。多个页面共同使用的依赖由打包器分配。

109 个入口覆盖 Chrome 69 仍需要的 API 补丁，包括部分已有方法的行为修复。所有目标共享此范围。模块入口按 core-js 3.52.0 的稳定 `es.*` 快照生成，运行时执行对应的 core-js 模块，可能修改全局对象和原型。没有全量入口。按需指编译时选择模块，不会在每次调用 API 时发起网络请求。

浏览器运行时还会检查目标 API。Chromium 106 起的 V8 在 `Array.prototype` 有索引 setter 时可能错误处理单元素 `toSorted`。使用此方法且构建包含该补丁时，Wake 根据 Chromium 版本加载 core-js 修复。检查过程不会改写原型。未使用该方法的页面不会因此引入该补丁。

## 识别范围

Rust 分析 ES 模块 AST，包括静态属性、字符串字面量键、常量别名、部分解构、迭代与异步语法。动态键、跨文件传递的接收者、复杂别名和运行时生成的代码可能漏判。未知接收者的同名方法可能引入额外补丁。分析早于最终摇树，未调用的函数也可能留下导入。可在使用点显式导入单个入口，如 `import '@crab-dev/wake-polyfill/es.array.to-sorted'`。此包不覆盖 Web API、非稳定提案和语法降级。

## 维护和验证

在仓库根目录运行以下命令。生成器校验 core-js-compat 3.52.0 数据摘要。更新版本时需要同步 wake_browserslist 和运行时依赖。

```sh
cargo run -p wake_transform_ecma_polyfill --example generate -- /path/to/core-js-compat/entries.json
corepack yarn workspace @crab-dev/wake-polyfill test
cargo test -p wake_ecma_parser --lib polyfill
cargo test -p wake_bundler --lib polyfill
```

以下独立安装验证每个入口和直接加载 core-js 的模块集合，并为代表方法执行删除原生实现后的行为对比。分包测试使用真实 node_modules 验证普通和压缩输出。

```sh
fixture=$(mktemp -d)
cp npm/wake-polyfill/test/fixture/*.js "$fixture/"
npm pack ./npm/wake-polyfill --pack-destination "$fixture"
npm install --prefix "$fixture" --ignore-scripts "$fixture"/crab-dev-wake-polyfill-*.tgz
mkdir -p "$fixture/node_modules/@crab-dev/wake-polyfill/test"
cp npm/wake-polyfill/test/compare.mjs "$fixture/node_modules/@crab-dev/wake-polyfill/test/"
node "$fixture/node_modules/@crab-dev/wake-polyfill/test/compare.mjs"
WAKE_POLYFILL_FIXTURE="$fixture" cargo test -p wake_bundler --lib real_polyfill_runtime -- --ignored
```
