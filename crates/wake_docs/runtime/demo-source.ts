import { useCell, useEffect, type DOMChild } from '@crab-dev/aot-dom';

type Source = { default: string; highlighted?: DOMChild; language?: string };

// The preview, source panel and fullscreen view share a card lifetime. Closing a
// panel must not cancel its request or discard an already highlighted module.
export function useDemoSource(load: () => Promise<Source>, wanted: () => boolean) {
  const [data, setData] = useCell<Source | null>(null);
  const [error, setError] = useCell('');
  let pending: Promise<Source | undefined> | undefined;
  let active = true;
  useEffect(() => () => { active = false; }, []);
  function read() {
    if (!pending) {
      setError('');
      pending = load().then(value => {
        if (!active) return;
        setData(value);
        return value;
      }, reason => {
        pending = undefined;
        if (active) setError(String(reason));
        return undefined;
      });
    }
    return pending;
  }
  useEffect(() => { if (wanted()) void read(); });
  return { data, error, read };
}
