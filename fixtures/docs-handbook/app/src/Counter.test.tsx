import { expect, test } from "@crab-dev/wake/test";
import { render } from "@crab-dev/wake/test/browser";
import { Counter } from "./Counter";

function named(selector: string, name: string) {
  const match = Array.from(document.querySelectorAll(selector)).find(node =>
    (node.getAttribute("aria-label") ?? node.textContent?.trim()) === name);
  if (!match) throw new Error("Missing " + selector + " " + name);
  return match;
}

test("点击后显示新计数", async () => {
  const { mouse } = await render(<Counter />);
  await mouse.click(named("button", "点击次数：0"));
  expect(named("button", "点击次数：1")).toBeInTheDocument();
});
