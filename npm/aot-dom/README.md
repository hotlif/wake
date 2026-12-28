# @crab-dev/aot-dom

Wake 在构建时生成浏览器的 DOM 操作。这个包提供 TSX 类型、两个 JSX 入口和动态组合所需的辅助函数。
生产代码按需导入。组件是普通函数，每个挂载实例初始化一次。

```tsx
import { mount, useState } from '@crab-dev/aot-dom'

function Counter() {
  const [count, setCount] = useState(0)
  return <button disabled={count >= 10} onClick={() => setCount(count + 1)}>{count}</button>
}

const dispose = mount(document.getElementById('app')!, <Counter />)
```

Wake 会为 JSX 中读取的状态和 props 生成更新逻辑。上例的按钮文字和 `disabled` 都会随 `count` 更新。

## 直接调用运行时

绕过 Wake 编译、直接调用 JSX 运行时的代码可用 `useCell` 获取显式读取函数，
用 `bind` 声明需要重新读取的属性。

## 发布组件库

发布组件库时，Wake 把状态导入降为 `useCell` 的本地别名。已有读取在下游应用
再次打包时保持一次调用，包含函数类型的状态也不会被额外调用。应用与库应共享
同一份运行包，组件包将其列为 peer 依赖。

库产物用 `useCell` 和 `useExternalStoreReader` 标记已转换的读取。应用打包时保留依赖图中实际请求的导出名，确保生产构建裁剪未使用的导出后仍能读取同一绑定。

使用命名导出 `version` 获取正在运行的包版本。模块联邦宿主可使用此版本登记共享模块，无需在浏览器中导入包清单。

组件库应在 `peerDependencies` 中声明与构建时相同的 `@crab-dev/aot-dom` 版本，
将包根和使用到的所有子路径保留为外部导入，包括可选的 `/scheduler`。安装两个同版本副本也可能产生两个独立的 Hook 作用域。
同一棵树的挂载、组件和 JSX 工厂必须使用相同实例。不同实例仍可各自挂载独立的根。
使用不同版本的编译器和运行包时，请一并升级并重新构建预编译组件库。

### 入口与产物兼容性

| 入口 | 约定 |
| --- | --- |
| 包根 | 应用使用 `mount`、`keyed` 和 Hook。Wake 将 `useState`、`useContext`、`useSyncExternalStore` 分别转换为 `useCell`、`useContextReader`、`useExternalStoreReader`，后者返回显式读取器或包含读取器的元组。 |
| `/scheduler` | 需要分批更新时显式导入 `useProgressiveList`。普通挂载无需加载此入口。 |
| `/jsx-runtime` | `jsx`、`jsxs` 和生产辅助函数。模板保留双参数调用。仅在编译器证明槽位都是数据属性时，才可向 `jsxTemplate` 或 `jsxRecord` 传入第三个参数 `true`。动态属性可使用 getter，动态子节点使用读取器。 |
| `/jsx-dev-runtime` | 开发构建使用 `jsxDEV`，此入口不导出生产模板函数。 |
| `/static` | 编译器用于封闭子树的内部入口，应用通过 JSX 使用。 |
| `/package.json` | 工具读取包元数据。 |

辅助函数随编译器演进。新产物若导入旧运行包缺少的函数，将在模块加载时失败。
在 Wake 仓库中可运行 `node scripts/conformance/check-aot-dom-peers.mjs --scheduler <应用目录> <组件库目录>`
核对共享树的 Node ESM 解析结果。未使用分批更新时省略 `--scheduler`。

## 挂载与更新

### 不可变列表

`keyed` 用每项的稳定标识保留行。数组顺序变化时直接移动原有行。更新内容时，给变化的条目
创建新对象，其他条目沿用原引用。可以传入一个选中项读取器，让选中状态变化只刷新相关行。

```tsx
import { keyed, useCell, useList } from '@crab-dev/aot-dom'

function Tasks() {
  const [items, setItems, swap] = useList([{ id: 1, title: '整理笔记' }, { id: 2, title: '归档' }])
  const [selected, select] = useCell<number>()
  const rows = keyed(items, {
    key: task => task.id,
    selected,
    render: (task, active) => <li className={active ? 'active' : ''}>
      <button onClick={() => select(task.id)}>{task.title}</button>
    </li>,
  })
  return <section>
    <button onClick={() => swap(0, 1)}>交换前两项</button>
    <button onClick={() => setItems([])}>清空</button>
    <ul>{rows}</ul>
  </section>
}
```

只在 `render` 中读取条目与选中状态。需要局部状态、其他响应式读取或生命周期时，返回一个
组件并在该组件中使用 Hook。详见[分支与列表](./DOM.md#分支与列表)。

### 允许中途取消的大列表

当用户可以看到中间结果时，从 `@crab-dev/aot-dom/scheduler` 引入
[`useProgressiveList`](./DOM.md#可中断列表)。它可以在两批之间响应新操作，
也可以用 `finish()` 立即完成。分批可能延长总耗时。一次性显示最终结果时继续用 `useList` 或 `useCell`。
如需让后续批量随帧耗时调整，在列表或单次请求上传入 `frameBudgetMs`。它是毫秒目标，
实际批长仍受 `batchSize` 限制，浏览器渲染耗时没有硬上限。

### 单独更新一段文字

如果列表的顺序和条目都没变，只有状态文字频繁变化，可以在创建条目时用 `createTextCell` 保存这段文字。
把读取器直接放进 JSX 子节点。在事件里用 `status()` 读取当前值，用 `status.set(value)` 写入字符串。

```tsx
import { createTextCell, keyed } from '@crab-dev/aot-dom'

function Transfers() {
  const files = [{ id: 1, status: createTextCell('等待上传') }]
  const rows = keyed(() => files, {
    key: file => file.id,
    render: file => <li>{file.status}</li>,
  })
  return <section>
    <button onClick={() => files[0].status.set('上传中')}>开始</button>
    <ul>{rows}</ul>
  </section>
}
```

在组件中为每个实例分别创建数据。多处显示同一个读取器时，写入一次会更新所有仍挂载的文本节点。
每处绑定都需要一个订阅。对只在替换整行时变化的文字，直接使用字符串即可。

### 组件库的动态输入

Wake 为函数组件的单个参数保留动态读取。支持标识符、对象字段别名、简单默认值和
剩余属性。引号字段（例如 `'aria-label': label`）也保留读取位置。默认值仅在字段为 `undefined` 时生效。动态 JSX 展开按源码顺序合并，
事件及 ref 替换后解除旧绑定。回调工厂在初始化时求值一次。需要使用最新处理器时，
可在事件回调中调用 `props.onChange(value)`，也可以用 `onClick={readHandler()}` 订阅
`useCell` 返回的处理器读取函数。复杂、有副作用的默认值应在初始化阶段显式处理。
事件体和匿名渲染回调内的局部变量保留当次求值的快照，即使回调返回 JSX。
从参数或局部解构取得的回调以普通函数调用时保留原有接收者语义。`onSave()` 与
`onSave?.()` 不会隐式传入 props，对象方法 `props.onSave()` 保留对象作为接收者。
如果组件给解构参数重新赋值或修改剩余对象的字段，该解构保留 JavaScript 的局部绑定与快照。
同一解构里重复提取同名字段、默认值引用同组绑定时，保留原生解构的求值顺序和暂时性死区。顶层局部解构中，若代码直接写入、递增或删除剩余对象的属性，整条解构保留原生快照，后续读取同一个对象。

应用打包和 Wake 测试时，Wake 沿已解析的静态 ESM 转导出识别内置 Hook，包括多层重命名。
只有能追溯到 `@crab-dev/aot-dom` 对应公开导出的绑定才使用内置值语义。
第三方同名函数和局部遮蔽仍按原绑定处理。独立转译单个文件时没有跨模块来源信息，
请直接从包入口导入内置 Hook，或使用 `useCell` 等显式读取器。

发布库时，在调用 `useState`、`useContext`、`useSyncExternalStore` 的模块中直接从
`@crab-dev/aot-dom` 导入。库构建会在写出文件前拒绝已识别的本地转导出调用，
以免消费端再次打包时漏读或重复读取。只转导出公开 API 的文件可以保留。
如果一个模块既调用又转发同一个值 Hook，请用单独的
`export { useState } from '@crab-dev/aot-dom'` 转发，保留对外名称。

自定义 Hook 的对象及固定长度元组可转发动态字段。调用方在组件或 Hook 顶层
使用 `const` 解构，也可以先用 `const model = useCart()` 接收，再用 `const { total } = model` 解构。编译器保留字段读取位置，普通 JS 调用者看到正常的对象或数组。
直接返回 `{ info: { value } }`、`[{ value }, update]`，或先用只供返回的顶层 `const` 命名整个对象或元组，都会保留动态字段。纯复合字段按需缓存，同一实例中输入未变时重复读取保留引用。事件和更新函数仍可直接传递。
跨包返回单一动态值时可使用显式读取函数。传给自定义 Hook 的对象字面量的动态字段
同样按需读取。组件顶层也可直接解构派生的普通对象或固定数组。简单参数可直接传值，例如 `useCart(products, keyword)`，Hook 内部按需读取，`useState(initial)` 仍只初始化一次。纯转换 `Boolean(value)` 可以自动派生，局部同名函数不参与此优化。
组件顶层的 `const filtered = products.filter(p => p.name.includes(keyword))` 和
`const total = filtered.reduce((n, p) => n + p.price, 0)` 自动随输入变化，共享惰性计算。
直接在 JSX 中读取这些同步集合表达式与先提取到组件局部常量的结果一致。事件处理器和异步回调
中的延后读取不属于这次求值。通过局部别名执行状态写入仍在原语句位置执行，即使没有使用返回值。
使用标准数组和不可变数据。普通局部函数和导入函数也能参与派生，例如 `const label = format(total)`。
组件与自定义 Hook 顶层的响应式 `const` 在首次读取时求值。输入未变时共享结果，包含数组、对象和无 JSX 的 Hook 中声明的派生值。
失去最后一个订阅者时会断开上游订阅，后续读取再校验输入版本。结果按 `Object.is` 比较，相同结果跳过下游更新。
标准的 `new Intl.NumberFormat(locale).format(amount)` 支持随输入更新。派生函数须保持纯净，特别是编译器无法检查的外部实现。把副作用放进事件或 `useEffect`。事件中的局部常量可保存当次快照。
`useSyncExternalStore` 和 `useContext` 的结果也直接当值使用。
底层运行时的 `useCell` 和 `useContextReader` 提供显式读取函数，直接传递时保持其身份。

顶层 `const config = useContext(Context)` 读取最近的 Provider，替换整个配置对象
或标量后，现有实例中的绑定和事件读到新值。普通 JavaScript 可用 `useContextReader`
显式保留读取函数。组件末尾的提前返回链、三元表达式、完整的 if/else 和有 default 且每项直接返回的 switch 支持动态分支。条件须可安全重复求值，每个分支返回 JSX、空值或布尔值。每个分支按需创建惰性挂载操作，条件不变时不重建子树。包含其他语句或
副作用的分支请显式拆分成子组件，或使用返回 JSX 的零参读取函数。

- 当编译器确认整个入口只挂载无属性的静态 HTML 树，且子节点只有静态标签、文本和数字时，
  可以把 JSX 与挂载调用替换成来自独立 `/static` 入口的编译器内部函数。
  它们不引入状态调度、事件或列表更新代码。挂载会使用容器所属文档，保留现有内容。
  创建中途失败会移除本次插入的节点，释放函数可以重复调用。业务代码仍使用 `mount`。
- 在使用默认运行时并具名导入 `mount` 的生产入口，编译器按模块选择 JSX 工厂。
  只有生成固定宿主模板的模块才会导入模板工厂。普通计数器无需带上列表行的属性代理。
  只使用普通属性和事件的入口可以省去受控表单的输入法监听、样式和 SVG 属性别名处理。
  含属性展开的模块保留完整实现。不使用布局或副作用 Hook 时，可移除为这些 Hook 排队的代码。
  这些选择共用同一套组件、状态和清理逻辑，不需要应用修改导入。
- 状态按实例隔离，写入同步可见，`Object.is` 相同则跳过。没有订阅、提交回调或需要复查的绑定时，
  写入不会单独安排 DOM 提交。DOM 默认合并到微任务提交。
  `flushSync()` 可在测试中提交等待中的更新。在动态绑定或自动追踪的副作用中读取信号会建立订阅。
- 若子节点直接使用 `useCell` 返回的读取函数，例如 `<output>{read}</output>`，
  其他状态变化时会跳过这个读取函数。复合表达式如 `{() => read() * scale()}` 跟踪求值时读到的信号，
  结果相同则不写入 DOM。
- 手写运行时代码时，动态文本和子树使用零参 getter。原生属性可用 getter 或 `bind(read, deps?)`。
  函数组件接收的绑定属性按需读取，手工写法中请保留 `props.value` 的读取位置，解构产生快照。
  `children` 始终保留惰性子树，经过 Fragment、Provider 或其他组件转发后仍可更新。
  `bind` 的可选 `deps` 返回依赖数组，依赖不变则不重新计算。事件是原生事件。
  当依赖函数只读取状态、Context 或外部存储快照以及常量时，可用 `bind(read, deps, true)`，
  状态来源的版本不变时跳过依赖函数。包含可变对象或命令式读取的依赖函数沿用默认形式。
  默认形式在所属作用域更新时复查依赖，包括同一依赖函数读取状态和普通变量的情况。
  普通变量本身不会安排提交。
- `useBeforeUpdate` 在本轮更新写入 DOM 前运行。Context 和文本单元发生变化时，
  依赖它们的测量可以读取本轮输入和上一轮 DOM，布局回调读取更新后的 DOM。
  测量阶段只由使用该 Hook 的子树注册。生产入口没有使用测量时，打包器可以移除
  跨根测量、测量失败处理和提前准备列表输入的代码。
- 开发入口首次调用 `jsxDEV` 后，调度器按任务跟踪连续更新。一个任务在队列清空前执行超过
  100 次会抛出 `Repeated AOT DOM task`，包含任务、阶段和作用域编号。排查时先检查回调是否写回自身
  或其他回调正在读取的状态。这个次数限制也可能命中很长的有限反馈链，独立任务不共享次数。
  生产入口不加载计数器和诊断消息。
- 输入控件的动态 `value` 与 `checked` 在提交时和真实控件值对照。同一批次内输入后立即重置仍会恢复控件，
  内容未变时保留焦点与选区。一次性初始值可用 `defaultValue` 与 `defaultChecked`。
- `useEffect(fn)` 首次提交后执行，随后只跟踪回调同步读取的数据。没有响应式读取时只执行一次。
  `useEffect(fn, [])` 固定在挂载时执行一次。两种形式都可返回清理函数，在重跑前或卸载时释放上次资源。
  清理函数应捕获本次获取的资源，例如 `useEffect(() => { const socket = connect(roomId); return () => socket.close() })`。直接在清理里读取状态会得到当时的最新值。
  清理中卸载会取消下一次执行。执行中卸载会立即释放本次返回的资源。一个根的更新失败时，其他根仍会完成本轮提交。
  清理和异步续体中的读取不参与跟踪。未提交的挂载不会启动副作用。非空依赖列表和依赖读取函数会报错。
  `useLayoutEffect` 和 `useBeforeUpdate` 可单独指定依赖。`useRef` 保存非响应式引用。
- 动态列表的同类同 key 子项复用实例和 DOM，重复 key 会报错。分支移除时释放子作用域。
  条件分支持续成立时，动态 key 变化也会释放旧实例并挂载新实例。同类型且 key 不变时保留实例。
  `memo(Component, equal)` 可用于动态列表，比较两个子项输入快照。比较相等时保留子项的绑定，
  子项内的状态和 Context 仍可更新。比较器应覆盖来自父级的一切动态输入。getter 属性可以用独立的版本值比较。
  `createContext` 与 `useContext` 沿逻辑组件树查找值。`createPortal` 保留逻辑作用域。
  `ErrorBoundary` 的 `fallback(error)` 处理后代挂载与更新错误。事件错误按浏览器原生机制传播。
  测量、DOM 更新、句柄、布局和副作用回调抛错时，最近的错误边界释放失败分支并显示兜底内容。
  兜底本身抛错时由外层边界处理。释放分支会取消本轮剩余工作，其他根仍可提交。
  未被边界处理的错误会在提交结束时抛出。已执行的用户代码和写入不会自动回滚。
  仍挂载的绑定在其来源再次变化时可以继续更新，包括上次提交中尚未运行的派生绑定。
  回调在抛错前为下一轮安排的写入仍然有效。回调中卸载根会取消后续测量、兜底渲染和替换分支的挂载。
- `mount(container, child)` 只管理自己添加的节点，返回可重复调用的释放函数。释放会撤销监听、
  清空 ref、执行清理并取消未提交的更新。
  旧 ref 的清理若卸载组件，新的 ref 不再连接。在连接回调内卸载时，刚返回的清理函数立即执行一次。
  同一规则适用于合并 ref、命令式句柄和外部订阅。清理抛错时仍会释放其余资源，并保留首个抛出的值。

## 原生元素与组件类型

`ComponentProps<'button'>` 描述按钮可接收的值、事件和 `ref`，`ComponentProps<typeof Card>` 取得函数组件声明的参数。函数组件按需声明并转交 `ref`。只要公共 HTML 字段可以用 `HTMLAttributes<HTMLDivElement>`，输入框、按钮、链接、图片、文本域、选择框、表单和对话框另有各自的 `*HTMLAttributes`。`SVGAttributes<T>` 描述 SVG 属性，`SVGProps<T>` 还包含元素引用。原生 JSX 属性和 `DOMProps<T>` 支持直接值、读取函数与 `bind`。`data-*` 与 `aria-*` 可以放在转发的属性对象里。`aria-label`、`aria-labelledby`、`aria-describedby` 和 `aria-invalid` 也单独声明，方便属性枚举和文档生成工具识别。

```tsx
import type { ComponentProps, DOMEventHandler, SVGProps } from '@crab-dev/aot-dom'

type ActionProps = Omit<ComponentProps<'button'>, 'type'> & { busy?: boolean }
function Action({ busy, ...props }: ActionProps) {
  return <button {...props} type="button" disabled={busy || props.disabled} />
}

const inspect: DOMEventHandler<HTMLInputElement, Event> = event => {
  console.log(event.currentTarget.value)
}
const icon: SVGProps<SVGSVGElement> = {
  viewBox: '0 0 24 24', strokeWidth: 1.5, 'aria-hidden': true,
}
```

SVG 的展示属性可使用原生写法（如 `stroke-width`）或对应的驼峰写法（如 `strokeWidth`）。`viewBox`、`preserveAspectRatio` 等原生大小写保持不变，`xlinkHref` 和 `xmlSpace` 使用对应命名空间。

事件由浏览器直接派发。`DOMEvent<T, E>` 保留原生事件 `E`，将处理函数执行期间的 `currentTarget` 标为注册监听的元素 `T`。冒泡时 `target` 可能是后代节点。需要捕获阶段时可使用 `onClickCapture` 等属性。组件可通过 `DOMAttributes<T>` 复用事件和子节点声明。所有这些类型都可以用 `import type` 引入，构建后的脚本不会因此增加运行时代码。

## 仓库验证

`yarn workspace @crab-dev/aot-dom test` 在 Wake 的 DOM 环境中运行全部 `test/*.test.mjs` 行为用例。
`yarn workspace @crab-dev/aot-dom typecheck` 单独检查 `test/*.tsx`，类型反例不作为脚本执行。
`node npm/aot-dom/bench/reads.mjs` 通过 V8 Inspector 单独测量一次提交中的读取调用和文本写入，
只用于分析生成代码的执行成本，不参与运行时或发布产物。

在仓库根执行 `node npm/aot-dom/bench/production.mjs target/release/wake`（Windows 追加 `.exe`）。
脚本使用指定的 Wake 二进制执行生产构建，测量手写 DOM、静态 TSX、单个计数器、
32 处显式计数器调用、循环创建的 1,000 个实例、表格和待办列表。另用 `useCell`、
`count + 1`、动态 `data-count`、动态 `disabled` 和输入框回显分别检查单项功能的引入成本。每次运行将输入、
产物、构建日志和 `sizes.json` 保留在新的 `.tmp/aot-dom/production-*/` 目录。

报告分开列出显式指定源码入口的 `wake build src/entry.tsx` 和使用 HTML 配置的 `wake build`。
样例没有延迟加载的业务代码，因此 `js` 包含启动文件及其立即请求的所有 JS 分块，
`initial` 另计 HTML 和 CSS，单位为字节。Gzip 级别 9，Brotli 质量 11，
各文件独立压缩后求和。文件数不包括构建标记、manifest 和 source map。
比较时应使用相同的入口方式和 Node 版本，分块标识和文件名变化会让压缩结果小幅波动。
CI 和发布验证使用同一次 `npm:build` 生成的 CLI 和运行库，检查两种入口下全部 20 个样例。
其中 `defaults`、`layered` 和 `layeredCounter` 覆盖单段默认属性、多段静态展开和带交互的多段展开。
静态入口不应引入调度代码，计数器保留标量绑定和微任务更新。适用条件见[展开属性](DOM.md#展开属性)。
`bench/production-budget.mjs` 分别限制各样例的 JS 和首屏总原始字节、gzip 字节及请求数。
任一上限超出、样例遗漏或重复、轻量入口带入意外能力时，脚本保存结果后以失败状态退出。
报告将微任务调度标记与可中断列表的专用标记分开，以上样例都不应含有分批提交代码。
打包消费测试另检查普通入口可独立加载，以及预编译组件库与宿主共享列表作用域。没有匹配的片段也不能证明
某一功能已完全消除。调整预算前应对照同一输入的前后产物，说明多出的字节和对应收益。
这些测量描述浏览器需要加载的文件，不计网络协议头、执行耗时或内存。

### 列表与重复组件

保存前后两次生产构建的目录，在仓库根运行以下命令。将参数替换为本机的 Chrome 和两份报告路径。

```sh
node npm/aot-dom/bench/lists.mjs /path/to/chrome before/sizes.json after/sizes.json > samples.json
node npm/aot-dom/bench/lists.mjs /path/to/chrome after/sizes.json before/sizes.json > reversed.json
```

脚本从报告记录的原目录读取 HTML 入口的单分块产物，使用本机回环服务和临时 Chrome 配置。
每次挂载使用新页面框架和固定随机种子。表格按 1,000 和 10,000 行分别测试创建、每十行更新一行、
交换、选中、删除中间行及清空。另测 1,000 个独立计数器的挂载和第一个计数器的 400 次更新。
每一步检查内容或节点身份。任一断言失败时整个命令失败。

输出包含浏览器标识、脚本 SHA-256 和原始样本。按 `variant` 对应命令行报告顺序，
`size` 为 0 表示计数器。三组测量相互独立。

- `time` 在计时前回收上一次页面，预热 3 轮后交错采集 12 轮，单位毫秒。包含事件和微任务提交，不含绘制。
- `work` 统计显式构造的 Map、Set、Array、Proxy 和 Map 读写调用，并记录元素创建、克隆、插入、移除、属性与文本写入等 DOM 操作。
  一次深克隆可能产生多个节点，调用数不代表节点总数。对象与数组字面量等分配不在统计内。
- `heap` 记录 3 轮强制回收后的 JS 堆相对挂载前的变化，单位字节。该值随浏览器实现波动，不含完整原生 DOM 内存。

按场景和操作比较中位数，并核对交换顺序后的趋势。耗时和堆采样用于诊断。稳定的工作量约束由
`test/list-cost.test.mjs` 验证。

在 Chrome 路径后加 `--bindings` 可比较 `fixedInputs`、`switchingInputs` 和 `mixedInputs` 的生产产物。
固定依赖样例连续点击 100 次，每次同时写两个信号。切源样例分别更新活跃和非活跃信号，混合样例还检查固定文本和属性是否独立更新。
`unlink` 统计以函数为参数的 `Set.delete` 调用。详见[绑定工作量](test/README.md#标量绑定工作量)。

在 Chrome 路径后加 `--large` 可单独复测万行表格。每份报告预热 3 轮，计时 36 轮，
另测工作量和回收后的 JS 堆。交换报告顺序再跑一次，每个版本共获得 72 个计时样本。

如需区分首次创建与同一页面反复创建，在 Chrome 路径后加 `--cycles`，同样交换报告顺序复测。
该模式固定使用 1,000 行表格，分别测试直接清空和选中一行、删除另一行后清空。每组保留首次操作
（`round = -4`），再预热 3 轮，统计 `round >= 0` 的数据。计时与布局各 12 轮，堆采样 3 轮，
工作量计数 1 轮。此模式的 `work` 只统计 DOM 操作，不统计集合操作。
`layout` 单独计量提交后读取 `offsetHeight` 所触发的同步样式计算和布局，不含绘制。
`heap` 从应用挂载完成、尚未创建行时起算。每个场景保留同一个文档、模板缓存和应用实例。

### 全量订单页

[订单页基准](./bench/orders/README.md) 在生产构建中测量 1,000 和 10,000 行可编辑订单。
通过脚本、下一次动画帧和 Chrome 跟踪分别观察提交与渲染成本。页面保留全部列表项，
使用稳定键和原始订单对象，交给浏览器按文档顺序布局。列表重排不需要逐行写入位置属性。
当业务有稳定的分组键时，参考[订单页的分组实现](./bench/orders/README.md#浏览器布局与分组)。
它将节点移动和内容更新限制在相关组内，让浏览器自行决定何时渲染屏外内容。

### 开发时保留组件状态

JSX/TSX 模块中唯一导出的大写命名函数组件会自动注册。

```tsx
import { useState } from '@crab-dev/aot-dom'

export function Counter() {
  const [count, setCount] = useState(0)
  return <button onClick={() => setCount(count + 1)}>{count}</button>
}
```

需要显式注册时，可在模块末尾调用 `if (typeof module !== 'undefined' && module.hot) module.hot.acceptComponent(Counter)`。

仅适用开发 JSX 运行时。每个挂载实例按调用顺序恢复自己的状态，更新时重新执行组件并清理旧副作用。
状态与引用相对顺序改变、数量改变、导出不匹配或依赖图变化会触发整页刷新。交换同类状态槽后请手动刷新。
同步挂载的已注册子组件按类型和稳定键恢复状态，没有键时按类型和挂载顺序恢复。
组件外的节点保持不动。

热更新时，同一组件和父节点下的普通 HTML 表单按稳定键、静态 id、字段名或无标识位置匹配。
兼容的输入框保留原节点、非受控值和选区。受控属性按新绑定写入。
类型或字段身份改变时创建新节点。组件内的 `useRef` 按调用顺序恢复，同一节点上的同一回调引用不会重复解绑，变更或卸载时仍会清理。

开发服务器默认启用组件热更新，可用 `WAKE_DEV_MODULE_HOT=0` 关闭。动态列表应使用稳定键。
展开属性按实际生效的属性来源匹配。自定义元素复用时保留实例。
同一组件内，唯一键或静态 id 可以跨容器匹配，重复标识和跨表单移动不参与跨容器恢复。
旧浏览器移动节点可能触发失焦或自定义元素重新连接，提交时尽量恢复原焦点和文本选区。
