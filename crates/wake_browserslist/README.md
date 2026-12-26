# wake_browserslist

把一组运行环境转换为 Wake 语法开关和缺失的 ECMAScript API 集合。普通编译直接读取 Rust 静态表。
只有配置层启用 `query` 功能。项目根目录发现、配置优先级及文件监听仍由原有调用方处理。

```rust
use wake_browserslist::{EcmaFeature, PolyfillSet, Targets};

let targets = Targets::resolve(["chrome 70"])?;
assert!(targets.required_syntax().contains(EcmaFeature::OptionalChaining));

// 每组目标算一次，供各模块共享。
let missing = targets.required_polyfills();
let used = PolyfillSet::from_modules([
    "es.array.to-sorted",
    "es.promise.all-settled",
])?;
let needed = used & missing;
assert_eq!(needed.iter().collect::<Vec<_>>(),
           ["es.array.to-sorted", "es.promise.all-settled"]);
# Ok::<(), String>(())
```

`required_polyfills()` 在调用时计算，语法转换不会调用它。使用方保存返回的位集即可。
本包不扫描 AST，不安装 JavaScript 实现，也不生成 import。交集只表示直接需要的模块，
运行时依赖、作用域分析和按分块注入属于后续 Transform 的职责。

## 最低能力

生成时只保留 Chrome 69 仍需降级的语法和 core-js 判定需修复的 API。构建时对每个目标按自身门槛判断，再合并所有缺口。例如 Firefox 115 已支持 toSorted，Safari 15.2 仍需要补丁，两者一起使用时保留补丁。浏览器版本号不跨引擎比较。
该下限不会修改查询结果或默认目标。低于下限的环境可能无法运行输出。更新基线时同步调整生成器、转换实现、对照测试和运行时入口。

## 数据和更新

| 数据 | 来源 | 使用方式 |
| --- | --- | --- |
| 查询、浏览器发行版本和份额 | browserslist-rs 0.23.0、browserslist-data 0.4.1 | 通过 Cargo.lock 固定，复用 Rust 的 Can I Use 数据 |
| 13 项语法特性 | @babel/compat-data 7.29.17 | plugins.json 与 plugin-bugfixes.json 中的 transform 条目 |
| 109 个稳定 es.* 模块 | core-js-compat 3.52.0 | modules.json 与 data.json，排除 esnext.* 和 web.* |

语法表优先使用拆出引擎缺陷修复后的门槛。例如可选链按 Chrome 80 判断。
[data/overrides.json](data/overrides.json) 保留 Wake 迁移前对类字段的阈值。
更新数据时必须单独检查这些差异。API 表使用 core-js 的补丁需求判断，
即使某环境已有同名 API，也可能需要补丁。未知引擎、没有门槛数据或无法解析的版本按缺失处理。
范围版本取下限。同一引擎的数字版本折叠为最低值。显式 `Targets::esnext()` 返回空集合。

在仓库根执行以下维护命令。在线方式使用 curl 和 tar 读取指定版本的 npm 归档，
校验 SHA-512 后只读取清单列出的文件。离线方式可以使用已解包的 npm 包。
两种方式都校验 SHA-256、名称、版本和 MIT 许可。普通构建不执行这些命令。

```sh
cargo xtask update-browserslist
cargo xtask update-browserslist --check
cargo xtask update-browserslist --from /path/to/node_modules --check
cargo test --locked --offline -p wake_browserslist -p wake_transform_ecma_env -p wake_config
```

升级时先核对发布包的完整性与许可，更新 [data/sources.json](data/sources.json) 中的版本和摘要，
再重新生成，检查 Git 差异。浏览器份额和查询语法随 Cargo 依赖单独升级。
更新 core-js 对照测试时，对每组目标取 Chrome 69 缺失集合与该目标缺失集合的交集。上游集合使用 `compat({targets: {[name]: version}, modules: /^es\./}).list.sort()`，
用换行连接模块名并计算 SHA-256，不加末尾换行。测试同时固定清单长度和摘要。
表内容参与目标指纹，修改判定规则时还需递增 `COMPAT_DATA_VERSION`。
