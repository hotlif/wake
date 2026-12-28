# wake_transform_css_polyfill

在 `wake.config.toml` 中开启已有的按需补丁模式。这个开关同时启用 ECMAScript 和 CSS 补丁，默认关闭。

```toml
[env]
polyfill = "usage"
```

浏览器目标由 `wake_browserslist` 解析。Rust 在静态 CSS 转换和 CSS Modules 作用域化后检查实际声明和选择器。普通 CSS、CSS Modules 和静态 CSS-in-JS 共用同一套判断。服务端目标、已支持的目标及不涉及相关功能的样式表不生成补丁。

| 功能 | Chrome / Edge | Firefox | Safari / iOS | Opera | Samsung Internet |
| --- | ---: | ---: | ---: | ---: | ---: |
| 动态视口单位 | 108 | 101 | 15.4 | 94 | 21 |
| `:has()` | 105 | 121 | 15.4 | 91 | 20 |

表中为原生支持的起始版本。目标取版本区间下界，混合目标合并缺口。未知浏览器按 Chrome 69 的缺口处理。浏览器执行时再次检测原生能力。

## 支持范围

| 特性 | 回退范围和限制 |
| --- | --- |
| 动态、最小、最大视口单位 | 包括宽高、逻辑轴和 min/max。按方向跟踪已观测到的视口范围。工具栏、缩放和竖排书写可能带来差异 |
| :has、:not(:has)、:where、:nth-child 与 :nth-last-child 的 of 过滤 | Rust 拆分顶层组合符，运行时按真实祖先和兄弟关系从右向左验证。支持常见复合条件、列表、子代和兄弟关系。属性选择器的权重与原生可能不同，复杂相对链、嵌套伪类和 Shadow DOM 不保证等价 |
| min、max、clamp、lh、rlh、容器单位 | 支持长度、百分比、嵌套变量默认值和 calc 四则运算，容器单位区分书写方向并逐轴查找。计算后变量自身仍含函数、特殊包含块和 normal 行高可能有差异 |
| 容器查询、@scope | 支持宽高、逻辑轴、方向、宽高比、区间、and/or/not 组合，支持选择器列表和 @scope 的 to 边界。暂不支持 style() 查询、复杂作用域嵌套和作用域接近度比较。容器声明也要经过 Wake 编译，外部样式和行内声明不会生成标记 |
| flex gap、aspect-ratio | 非换行 flex 用子项外边距模拟间距。宽度已知且高度自动时按比例计算。排序、固有尺寸、跨规则覆盖可能有差异 |
| subgrid | 从父级已计算的像素轨道和简单跨度推导，不能参与父网格的固有尺寸计算 |
| 动态颜色 | 三通道 OKLCH 与等权 sRGB 混色，输出限于 sRGB |
| @property | 优先使用 CSS.registerProperty，缺失时仅补初值，无法模拟类型校验和动画插值 |
| overflow: clip | 对没有显式 contain、content-visibility 或独立轴声明的双轴裁剪，先检查第 257 个后代元素是否存在。较小的安全子树使用 paint 裁剪。超大子树、固定或粘性定位子树保留 hidden，在匹配元素上临时拦截 scrollTop、scrollLeft、scroll、scrollTo 和 scrollBy 的写入。不会修改 Element.prototype 或覆盖已有自有属性。退出匹配后在下一次观察器调度清理。不可扩展的元素、调用原型方法、焦点滚动和 scrollIntoView 等浏览器内部滚动不保证同步拦截 |
| text-wrap: balance | 支持嵌套链接、强调标签、上下标、行内 flex 和 grid、图标、双向文本及 br 和 wbr。只在隔离节点重建排版信息，保留业务节点和事件。适用于 border-box 或可确认宽度为 auto 的水平文本块，最多 1024 个 UTF-16 码元、六行、64 个行内或文本节点。多个强制分段共用测量宽度，竖排、伪元素及复杂字体排版不保证一致 |
| scrollbar-gutter: stable | 同一规则内纵向 overflow 为 auto 时，旧浏览器通过共享观察器检查是否溢出。只在没有溢出时临时启用透明背景，不覆盖活动滑块和轨道。最多额外观察 16 个直接子元素的尺寸，不为长列表逐行注册观察器 |

裁剪、滚动槽、内容可见性的静态回退见 [wake_transform_css_env](../wake_transform_css_env/README.md)。这些回退无需注入脚本。开启 usage 时，目标缺少均衡换行、内容可见性优化或稳定滚动槽时，保留原声明并发出 WAKE_CSS_COMPAT 警告。裁剪、子网格和部分超出支持范围的写法也会提示。本表列举支持子集，警告不覆盖所有 CSS 语法。

- 旧浏览器需要执行拥有样式的 JS 模块。单独分发抽取的 CSS 不会运行补丁。运行时源代码由 Rust 编译时从私有工作区 `npm/wake-css-polyfill` 嵌入，应用无需额外安装 CSS 包。
- 在浏览器 IIFE 分包构建中，Rust 按功能生成带内容哈希的 `wake-css-*.js`。模块执行时先检测浏览器能力。已支持的功能不会请求安装脚本，也不会启动 DOM 扫描、观察器或窗口监听器。同一模块缺失的多个功能并行加载，相同 URL 由浏览器复用。需要观察器的安装脚本依赖同目录下的 `wake-css-watch-*.js`，部署时请保留相对路径。只有实际请求这些安装脚本才会请求共享模块。普通样式模块等待安装完成，静态 CSS-in-JS 在所属模块执行时异步安装。
- 部署时需要保留输出的 JS 资源和配置的公开路径。跨域资源服务器需要允许模块请求并返回 JavaScript MIME 类型。严格单文件构建保留内联安装代码和能力检测。静态 CSS 回退声明随目标样式表发布。
- 在相同的分包模式下，标准 `@crab-dev/wake-polyfill` 入口也会逐项检测 ECMAScript API，缺失时才加载对应的 core-js 模块及共享依赖。自定义入口保持原有执行逻辑。

## 验证

```sh
cargo test --locked -p wake_transform_css_polyfill
cargo run --locked --release -p wake_transform_css_polyfill --example css_usage_bench
cargo test --locked -p wake_bundler --lib css_polyfill
node --test npm/wake-css-polyfill/runtime.test.mjs
cargo run --locked -p wake_bundler --example css_polyfills > dev.html
cargo run --locked -p wake_bundler --example css_polyfills -- --extract > extract.html
```

最后两条命令生成独立的浏览器检查页，分别覆盖样式注入和压缩抽取。成功时页面会将 `document.body.dataset.status` 设为 `passed`。

## 浏览器矩阵

以下命令生成 174 项浏览器对照页。请使用 800 × 600 CSS 像素视口和默认字体大小。每个用例独立编译成样式模块，容器声明随应用编译。基准值取自现代 Chromium 原生渲染。变换比较矩形，动态颜色比较画布 RGBA，其他项目比较计算样式或几何尺寸。第 81 至 84 项独立验证越界点击和脚本滚动、滚动区宽度、标题行宽差、隐藏按钮的命中行为。第 85 至 151 项覆盖复合容器条件、选择器边界、运算顺序、同文件层叠顺序和逻辑轴。第 152 至 154 项检查直接和嵌套固定定位、含行内标签的标题换行。第 155 至 165 项覆盖大子树、定位祖先、富文本断行、SVG 和自定义滚动条。第 166 至 174 项覆盖同步滚动、固定后代、上下标、行内 flex、双向文本、强制换行和两种跨文件导入顺序。Chrome 69 对四个原生属性的 computed style 检查仍显示 partial，几何和交互用例单独记录。

```sh
cargo run --locked -p wake_bundler --example css_matrix -- --native > native.html
cargo run --locked -p wake_bundler --example css_matrix > dev.html
cargo run --locked -p wake_bundler --example css_matrix -- --extract > extract.html
mkdir -p matrix
cargo run --locked -p wake_bundler --example css_matrix -- --extract --split-dir=matrix > matrix/index.html
python3 -m http.server --bind 127.0.0.1 --directory matrix
```

读取 document.body.dataset 的 status、failures、partial。partial 单列已知降级，不计作完全通过。不同引擎请同时查看 native 页，区分原生支持差异。

css_usage_bench 仅计量按需补丁分析与输出生成。每种输入含 256 条规则，预热 3 轮，采样 21 轮，每轮运行 10 次。仅启动实际缺失功能对应的运行时。

检查自定义滚动条时，分别对 `case161`、`case162`、`case172` 和 `case173` 的首个子元素设置 20px、200px、20px 的高度。前两项在同一文件中改变声明顺序，后两项分别把主题文件放在布局文件之前和之后。在使用传统滚动条的 Chromium 中，容器可用宽度应保持 168px。短内容时槽位显示红色底色，长内容时显示蓝色滑块和绿色轨道。可以在视口横坐标 194 和 394、纵坐标 410、450、510 和 550 交叉取样。覆盖式滚动条的实际宽度由系统决定。
