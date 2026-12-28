# TypeScript 类型检查矩阵

用同一份输入比较 Microsoft TypeScript 7.1.2 和 Wake 的公开构建 API。语法接受性由相邻的
[syntax](../syntax) 基线负责，声明消费者兼容性由 `scripts/conformance/check-typescript-7.mjs` 负责。

## 运行

按 [工程测试说明](../../engineering/TESTING.md) 安装锁定依赖并完成 `npm:build`、`native:build`。
CI 的 Linux x64 和 Windows x64 npm 产物作业使用本次构建的原生绑定和仓库锁定的 TypeScript 7.1.2（`@typescript/checker`）。
原生 Lint 的私有 AST 协议仍使用 `@typescript/native` 对应的 7.0.2。两者分别从自己的依赖解析平台二进制。

```sh
node scripts/conformance/check-typescript-checker.mjs
node scripts/conformance/check-typescript-checker.mjs --report
node scripts/conformance/check-typescript-checker.mjs --strict
```

- 默认逐项比较 [baseline.json](baseline.json)。新增、删除、修复、退化或诊断漂移都会失败，不能用一个修复抵消另一个回归。
- `--report` 列出每个差异。相同结果在基线中只存一次，空字符串表示无错误，差异分别记录 ts 和 wake。
- `--strict` 要求与 tsc 零差异。当前有已知缺口，预期返回非零。
- 确认改动后运行 `node scripts/conformance/check-typescript-checker.mjs --update`，逐项审阅 diff 并复跑默认模式。不要直接接受新增漏报。
- 可用 `WAKE_MATRIX_TSC` 指向指定的 TypeScript 7.1.2 原生 tsc 可执行文件，版本不符时直接失败。复核已发布版本时，
  `WAKE_MATRIX_PACKAGES` 指向同时安装了 Wake 和 AOT DOM 的 `node_modules/@crab-dev` 目录。

## 首次基线

Wake 0.6.0 与 TypeScript 7.0.2、7.1.2 在本矩阵上的对照结果相同。单位为用例，每例可以包含多个诊断。

| 维度 | 一致 | 漏报 | 误报 | 诊断不同 |
| --- | ---: | ---: | ---: | ---: |
| 基础类型与推导 | 16 | 6 | 0 | 0 |
| 名字绑定与声明合并 | 6 | 4 | 1 | 1 |
| 结构类型与交叉类型 | 14 | 4 | 1 | 1 |
| 数组与元组 | 5 | 5 | 0 | 0 |
| 函数与重载 | 12 | 6 | 0 | 0 |
| 泛型 | 10 | 2 | 0 | 0 |
| 高级类型与工具类型 | 11 | 9 | 0 | 0 |
| 控制流与收窄 | 15 | 5 | 2 | 0 |
| 类、继承与枚举 | 6 | 6 | 0 | 0 |
| 标准库、异步与 DOM | 5 | 5 | 0 | 0 |
| 跨模块、声明与路径解析 | 22 | 2 | 0 | 0 |
| AOT DOM TSX | 5 | 3 | 0 | 0 |
| tsconfig 选项 | 13 | 6 | 0 | 0 |
| 类型依赖增量编辑与恢复 | 3 | 0 | 0 | 0 |
| 合计 | 143 | 63 | 4 | 2 |

## 测试边界

[用例](cases.mjs) 包含 103 对正反例、3 个配置对照和 3 个连续构建步骤。默认启用 strict，
强制模块作用域。无特殊选项的用例共享一次 tsc 标准库加载，使用独立目录和相对导入。
配置用例独立运行。Wake 每例关闭持久缓存。增量用例在同一个 BuildContext 中修改仅类型依赖再恢复，
每次与新构建和 tsc 对比。编译器异常、非 TS 错误、诊断无法归属、正反例与 tsc 预期不符均会中止。

比较错误代码、文件、行号和重复次数。暂不比较消息文案、精确列和关联诊断。
通过率只反映选定场景，不能代表 TypeScript 全语言兼容率。部分选项超出 Wake 当前支持范围，
保留为行为差异。后续需扩展项目引用、第三方声明库内部检查、JS/JSDoc、装饰器、
复杂类型递归深度、多文件循环失效和大项目性能。新增场景应尽量保留相同源码形状的合法与非法输入。
