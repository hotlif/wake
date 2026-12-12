import { useState } from "@crab-dev/aot-dom";

export function Counter() {
  const [count, setCount] = useState(0);
  return <button onClick={() => setCount(value => value + 1)}>点击次数：{count}</button>;
}
