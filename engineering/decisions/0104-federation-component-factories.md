# ADR 0104: URL 组件工厂与挂载作用域

- Status: proposed
- Date: 2026-12-14

## Context

同页的两张订单卡片从同一个 URL 加载。ADR 0025 的普通模块缓存使入口、静态 store
和动态详情共享已经求值的顶层变量。单独创建 ShadowRoot 不能改变这个事实。

## Decision

普通模块和 URL 组件共用 `wake.federation.manifest.v1` 和 `wake.federation.v1`。
清单必须声明 `execution`。普通模块使用 `container` 共享求值结果，微应用使用 `sandbox` 在独立的不透明源文档内求值。
可信宿主通过独立包 `@crab-dev/federation` 显式安装组件运行时。宿主锁将规范 URL 绑定到描述摘要、发布方、
容器和构建。描述绑定工厂清单，清单绑定分块、样式、共享计划与数据契约。动态地址也必须先取得
宿主授权。协议 DTO 归 wake_federation_contract，分块和工厂归 wake_bundler，摘要和产物组装归
wake_federation_build，生产入口由 wake_app 复用独立发布事务。

宿主按获准的发布锁验证元数据和资源，只缓存字节。每次挂载使用无 src 的 sandbox iframe，
通过 srcdoc 安装由 CSP 摘要限定的启动程序。父页检查消息来源、随机票据和端口，再传输数据。
端口只接受已批准的数字资源编号、声明的事件和按地址授权的文本浮层请求。
宿主控制浮层内容结构和销毁。子文档在自身环境内执行脚本、加载样式、维护独立模块表。
AOT DOM 与 JSX 同组，按实例求值。构建时拒绝只依赖宿主对象的微应用。

## Invariants

- 仅接受单一 v1 清单和 ABI。旧 factory 与普通 container 清单不能挂载为沙箱。
- 预热不求值。脚本只在子文档内通过短期 blob URL 注册，随后撤销 URL。
- 每次挂载独享端口。卸载立即撤权、关闭通道、取消宿主请求、移除浮层并销毁 iframe。
- 单个实例卸载保留宿主验证过的字节缓存。宿主调用 `runtime.dispose()` 一次撤销全部实例、预加载、开发版本回滚和页面注册，释放缓存引用。
- 普通应用无需安装运行时。可信容器的 DOM 适配器不作为微应用回退。

## Evidence

`npm/federation/test/federation-components.browser.mjs` 验证 CSP、父文档访问限制、UI 授权、动态分块、
开发切换与回滚、未主动释放的计时器及重复卸载。自动依赖测试覆盖 AOT DOM 与 JSX 多实例。

## Consequences

每次挂载承担文档启动、模块执行和通信成本。插槽只传文本快照，事件异步送达。
宿主不能取得实例引用。卸载回调只在 pagehide 尽力执行，持久化必须提前完成。
浏览器不保证立即归还物理内存、为每个 iframe 分配独立进程或阻断所有自导航。

## 依赖中心

`wake_dependency_center` 解析精确版本并按最终产物的 SHA-384 登记资源。
打包器将 `@crab-dev/dependencies` 的字面量调用绑定为动态导入。发布器按入口绑定共享依赖，
通过组件描述定位清单分片。宿主只复用已授权且完整性匹配的字节，宿主与各个沙箱分别维护模块实例。

`@crab-dev/dependencies/runtime` 独占请求合并、最后一个消费者取消、完整性校验和缓存淘汰。
`@crab-dev/federation` 只通过类型化接口访问资源。授权、清单、版本绑定、消息端口和实例销毁由宿主管理。
宿主可显式传入同一模块创建的缓存，使用方无权销毁借入的缓存。沙箱运行时不依赖 Wake 主包。
`architecture:check` 检查两个包的静态导入、类型引用和运行时依赖方向。

### 本地宿主计划

显式的 host 构建生成同源 `host.mjs`、类型声明和内容寻址的依赖图。宿主业务入口与沙箱使用同一工厂加载器，
各自维护注册表、样式节点和模块求值缓存。宿主计划来自可信部署，远端只获得自身计划内的资源句柄。
普通构建继续走原生分块路径。宿主的全局副作用由应用清理，iframe 的生命周期由组件运行时管理。

构建时分离同一包内来源不同且无依赖的叶入口。显式组、AOT DOM 和 JSX、可能共享状态的关联入口保持合组。
运行时验证组内所有分块的一致性和静态依赖环，预加载只遍历首屏所需的静态边。
跨项目构建缓存由 `--cache` 和绝对目录 `WAKE_DEPENDENCY_CACHE` 共同启用，仅限可信构建环境。

## Validation

执行 test:federation、test:federation:browser、类型检查和 wake_cli 的 federation 用例。

## Supersedes

None.

## Removal plan

实验阶段同步重建宿主、远端和锁文件，不提供旧版适配器。
