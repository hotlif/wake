# wake_transform_ecma_env

按运行环境选择 JavaScript 语法转换。整个包使用 Rust，沿用 Wake 的 arena AST。
TypeScript、JSX 和 AOT DOM 各自负责源语言或框架语义。这里保留 ESM，不注入运行时 API 的 polyfill。

## 使用

在 `wake.config.toml` 中使用已有配置。通常只需指定 Browserslist。

```toml
browserslist = ["chrome 90", "safari 15"]

[transforms]
include = ["transform-optional-chaining"]
exclude = []
```

上例会强制转换可选链。名称也接受 `@babel/plugin-` 前缀，仅用于匹配内置规则。
先应用 include，再应用 exclude。未知名称会导致整次覆盖失败，原计划保持不变。
直接使用 Rust API 时，`TargetEnv::esnext()` 关闭自动降级，`TargetEnv::baseline()` 使用现代浏览器基线。

## 覆盖范围

[wake_browserslist](../wake_browserslist/README.md) 管理 13 个独立开关，按目标环境和覆盖配置生成位集合。默认目标只会启用部分新语法的局部转换，普通模块仍使用无需作用域降级的解析路径。最低能力为 Chrome 69，实际支持范围见[与 Babel 的 13 项对照](COMPATIBILITY.md)。

| 模块 | 转换及限制 |
| --- | --- |
| es2020 | 可选链、空值合并、命名空间再导出。 |
| es2021 | 逻辑赋值、BigInt 数字分隔符。无法安全分配临时变量时保留复杂成员赋值。 |
| es2022 | 私有方法、字段及私有品牌检查使用每次类求值独立创建的 WeakMap。无显式构造器且适合移动的公开实例字段通过 defineProperty 初始化。静态块降级要求目标支持私有静态字段和箭头函数。 |
| es2024 | 正则 v 标志下正向 ASCII 字符集合的交、差与并集，输出依赖 u 标志。 |
| es2025 | 部分局部 i、s 修饰符和跨分支重复命名组。复杂 Unicode 折叠、命名反向引用等场景可能保留。 |
| es2026 | 函数、普通块、静态块和不带导出的模块中的 using 与 await using。支持反向释放和组合异常。循环头及带导出的模块顶层声明暂不改写。 |

ES2023 在当前 Babel 清单中没有独立语法转换。正则转换共用 `regex.rs` 的字面量扫描逻辑。
转换器和目标选择均为 Rust。需要 类字段、资源释放等运行时行为时，解析器按需为每个模块注入一次对应的 JavaScript 辅助函数，构建时不运行这些函数。

### 使用限制

- Chrome 69 已具备的语法始终原生输出。比基线更旧的版本号仍可查询，但不会恢复旧版转换。已删除的转换名称不能用于 include 或 exclude。
- 类字段转换仍有边界，包括装饰器、动态键和私有访问器。请用实际源码验证输出。
- API 补丁由 [@crab-dev/wake-polyfill](../../npm/wake-polyfill/README.md) 单独提供。
- 显式排除某项转换可能阻止依赖它的组合降级。兼容矩阵与测试用例都不代表某一旧浏览器上完整应用的运行保证。

## 扩展

1. 在 `wake_browserslist/src/features.rs` 追加稳定的特性编号和名称，在 `targets.rs` 记录最低版本并更新兼容数据版本。
2. `preset.rs` 合并所有目标的需求。解析器使用同一个位集合，在已有的解析流程中调用对应年份的 AST 构造函数。
3. 添加版本边界、原生跳过和运行语义测试。涉及作用域的临时名称由解析器分配。
