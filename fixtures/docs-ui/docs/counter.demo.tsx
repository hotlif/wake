import { useState } from '@crab-dev/aot-dom';
export const meta = { title: 'Counter' };
export default function Counter() {
  const [count, setCount] = useState(0);
  return <button onClick={() => setCount(count + 1)}>Count {count}</button>;
}
