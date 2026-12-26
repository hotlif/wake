# wake_transform_css_env

`CssEnv::new(&TargetEnv)` 接收 `wake_browserslist` 已解析的目标。`transform(String)`
接收完整样式表。无需在此包再次读取配置。兼容性处理使用 Lightning CSS 的 Rust 库，
关闭默认特性，包括其打包器、Node.js 和 source map 支持。

```rust
use wake_transform_css_env::{BrowserTarget, CssEnv, TargetEnv};

let env = TargetEnv::new(vec![BrowserTarget::new("chrome", "69")]);
let css = CssEnv::new(&env).transform(".box{inset:2px}".into());
assert!(css.contains("top: 2px"));
```

## 构建路径

- 普通 CSS 和 CSS Modules 在导入提取、类名作用域化及 URL 改写后执行。静态 CSS-in-JS 在生成完整规则后执行。
- 开发注入和生产抽取使用同一份转换结果。目标参与缓存键，已有目标变更机制使旧任务失效。
- 无浏览器目标或未命中候选语法时直接返回原字符串。候选扫描允许误报，最终由 CSS 解析器决定如何改写。
  进入后端的样式表可能被重新排版、合并规则或移除普通注释。解析、优化或输出失败时返回完整输入。
- 纯 CSS 的依赖扫描遇到 at 规则、转义字符或 URL 候选时保留原有 CST 分析。CSS Modules 仍需要进行类名解析。

## 目标和边界

Chrome 69 是兼容下限，默认目标仍取自 Wake。区间取下端，同一引擎的别名取最旧版本。
Firefox、Safari 和 iOS Safari 独立判断，多目标取缺口并集。为排除历史前缀，输入版本下限分别设为
Firefox 62、Safari 和 iOS 12、Opera 56、Samsung Internet 10。Chromium Edge 从 79 起单独判断。
旧 Edge 和未知浏览器回退到 Chrome 69。仅 Node、Deno、Bun 或 Hermes 目标跳过处理。

| 已覆盖的输入 | 输出或限制 |
| --- | --- |
| 嵌套规则、简单的 `:is()` 和列表形式 `:not()` | 展开嵌套，按需补充引擎选择器 |
| 媒体查询的宽高区间 | 转换为 min/max 形式。严格不等式用 0.001px 近似排除端点，极小的分数边界可能有差异 |
| `inset`、逻辑方向缩写 | 拆分为目标支持的长属性，保留方向、优先级和覆盖关系 |
| OKLCH、Lab、Display P3、静态混色 | 按目标输出颜色回退，超色域颜色可能有差异 |
| 双位置渐变色标 | 展开为单位置色标 |
| `light-dark()` | 无显式配色方案时使用浅色。保留显式方案和空白变量值 |
| `appearance`、`user-select`、遮罩、背景滤镜 | 按引擎添加前缀。前缀无法补齐缺少的渲染能力 |
| `clamp()` | 常量可折叠。跨单位表达式可能生成 min/max，可启用按需补丁 |
| 独立的 translate、rotate、scale | 同一规则内按标准顺序合成 transform，使用能力查询隔离回退。跨规则组合与动画不能保证等价 |
| overflow: clip | 静态回退使用 hidden，保留固定定位元素的定位基准，仍允许脚本滚动。开启 usage 后，支持的双轴裁剪可额外阻止脚本滚动 |
| scrollbar-gutter: stable | 同一规则内纵向 overflow 为 auto 时回退为 scroll。仅对禁用状态的 WebKit 滚动条部件清除背景、阴影和边框颜色。启用状态不注入轨道、滑块或宽度样式，保留跨文件和动态主题的正常层叠。开启 usage 可额外隐藏旧 Blink 的空槽。暂不处理 both-edges |
| content-visibility | auto 使用 contain: content 保持可见，无法跳过屏外绘制。hidden 使用 visibility: hidden，未显式设置 contain 时再使用 strict。背景绘制、显式可见子项和固有尺寸可能有差异 |
| round、mod、rem、abs、hypot、带单位的除法 | 同单位常量取整及简单可约分乘除式 |
| 逻辑圆角、选择器列表 | 物理圆角回退按水平 LTR 处理。拆分 :not() 可能改变权重 |
| @layer | 同文件的平级层按首次声明排序，合并同名层，重要声明按反向层序输出。保留原生声明。嵌套层、跨文件层序、不同选择器权重之间的冲突和 revert-layer 不保证等价 |

Flex gap、容器查询、`:has()`、层叠层等没有通用的等价静态改写。运行时补丁由 [wake_transform_css_polyfill](../wake_transform_css_polyfill/README.md) 按需处理，支持范围和限制见该包文档。
通过运行时字符串生成的样式不进入此流程。

## 验证

```sh
cargo test --locked -p wake_transform_css_env -p wake_browserslist -p wake_css
cargo test --locked -p wake_bundler --lib css
cargo run --locked --release -p wake_transform_css_env --example css_env_bench
```

基准每组使用 512 条规则，包含依赖分析和空 URL 改写。交错运行关闭兼容、Chrome 130、
Chrome 69 三个分支。每个分支预热 3 轮后采样 21 轮，每轮执行 10 次，输出单次耗时的中位数。
该基准不包含文件读取、模块图、CSS Modules 作用域化和浏览器渲染。
