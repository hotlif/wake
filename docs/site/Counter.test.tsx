import { expect, test } from "@crab-dev/wake/test";
import { render, screen, userEvent } from "@crab-dev/wake/test/dom";
import { Counter } from "./Counter";

test("点击一次，更新原按钮上的计数", async () => {
  await render(<Counter />);
  const button = screen.getByRole("button", { name: "点击次数：0" });
  await userEvent.setup().click(button);
  const updated = screen.getByRole("button", { name: "点击次数：1" });
  expect(updated).toBe(button);
});
