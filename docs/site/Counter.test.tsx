import { expect, test } from "@crab-dev/wake/test";
import { render, waitFor } from "@crab-dev/wake/test/browser";
import { Counter } from "./Counter";
import { CompileDemo } from "./CompileDemo";

function named(selector: "button", name: string) {
  const match = Array.from(document.querySelectorAll(selector)).find(node =>
    (node.getAttribute("aria-label") ?? node.textContent?.trim()) === name);
  if (!match) throw new Error("Missing " + selector + " " + name);
  return match;
}

test("点击一次，更新原按钮上的计数", async () => {
  const { mouse } = await render(<Counter />);
  const button = named("button", "点击次数：0");
  await mouse.click(button);
  const updated = named("button", "点击次数：1");
  expect(updated).toBe(button);
});

test("Wake 计数器多次更新只在挂载时执行一次组件函数", async () => {
  let executions = 0;
  const TracedCounter = new Proxy(Counter, {
    apply(target, receiver, args) {
      executions++;
      return Reflect.apply(target, receiver, args);
    },
  });
  const { mouse } = await render(<TracedCounter />);
  const button = named("button", "点击次数：0");
  await mouse.click(button);
  await mouse.click(button);
  expect(button.textContent).toBe("点击次数：2");
  expect(executions).toBe(1);
});

test("生成代码可以逐项回看，运行时沿用编译结果", async () => {
  const { mouse } = await render(<CompileDemo><div>Counter.tsx</div><div>Counter.js</div></CompileDemo>);
  const button = (name: string) => named("button", name);
  const demo = document.querySelector(`[aria-label="${"AOT DOM 编译与更新"}"]`)!;
  await mouse.click(button("生成代码"));
  expect(button("标签").getAttribute("aria-current")).toBe("step");
  for (const [name, text] of [["事件", "count()"], ["子节点", "children"], ["产物", "Counter.js"], ["标签", "jsxs"]]) {
    await mouse.click(button(name));
    expect(button(name).getAttribute("aria-current")).toBe("step");
    expect(demo.textContent).toContain(text);
  }
  await mouse.click(button("首次挂载"));
  expect(demo.getAttribute("data-code")).toBe("js");
  await mouse.click(button("解析 TSX"));
  expect(demo.getAttribute("data-code")).toBe("tsx");
});

test("切换讲解和重播时，绑定值仍与真实计数器一致", async () => {
  const { mouse } = await render(<CompileDemo><div>Counter.tsx</div><div>Counter.js</div></CompileDemo>);
  const button = (name: string) => named("button", name);
  const counter = button("点击次数：0");
  await mouse.click(counter);
  await mouse.click(counter);
  const binding = document.querySelector(`[aria-label="${"当前绑定值"}"]`)!;
  for (const name of ["重播演示", "解析 TSX", "生成代码", "首次挂载", "更新文本"]) {
    await mouse.click(button(name));
    expect(binding.textContent).toBe("count = 2");
    expect(button("点击次数：2")).toBe(counter);
  }
  await mouse.click(button("写入状态"));
  expect(binding.textContent).toBe("count = 1 → 2");
  await mouse.click(button("重置示例"));
  expect(binding.textContent).toBe("count = 0");
});

test("组件演示可逐步查看编译和运行，回放保留计数器，重置才重新挂载", async () => {
  const { mouse } = await render(<CompileDemo><div>Counter.tsx</div><div>Counter.js</div></CompileDemo>);
  const button = (name: string) => named("button", name);
  const demo = document.querySelector(`[aria-label="${"AOT DOM 编译与更新"}"]`)!;
  const counter = button("点击次数：0");
  const label = counter.firstChild;
  const number = counter.lastChild;
  for (const [i, title] of ["解析 TSX", "生成代码", "首次挂载", "写入状态", "更新文本"].entries()) {
    const step = button(title);
    await mouse.click(step);
    expect(step.getAttribute("aria-current")).toBe("step");
    expect(demo.getAttribute("data-step")).toBe(String(i));
    expect(button("点击次数：0")).toBe(counter);
  }
  await mouse.click(button("生成代码"));
  await mouse.click(button("产物"));
  expect(demo.textContent).toContain("count()");
  expect(demo.textContent).toContain("Counter.js");
  await mouse.click(counter);
  expect(button("点击次数：1")).toBe(counter);
  expect(demo.textContent).toContain("微任务");
  expect(demo.textContent).toContain("组件执行 1 次");
  expect(demo.textContent).toContain("已复用");
  await mouse.click(button("重播演示"));
  await mouse.click(button("暂停演示"));
  expect(button("继续演示")).toBeDefined();
  expect(button("点击次数：1")).toBe(counter);
  counter.click();
  counter.click();
  await waitFor(() => expect(button("点击次数：3")).toBe(counter));
  expect(label!.textContent).toBe("点击次数：");
  expect(counter.firstChild).toBe(label);
  expect(counter.lastChild).toBe(number);
  expect(number!.textContent).toBe("3");
  expect(demo.textContent).toContain("组件执行 1 次");
  expect(demo.textContent).toContain("已复用");
  await mouse.click(button("重置示例"));
  expect(button("点击次数：0")).not.toBe(counter);
  expect(demo.textContent).toContain("组件执行 1 次");
  expect(demo.textContent).not.toContain("已复用");
});
