import type { DOMChild } from "@crab-dev/aot-dom";
export default function Preview({ children }: { children: DOMChild }) {
  return <div data-testid="legacy-preview" style={{ padding: "16px", background: 'white', color: 'black' }}>{children}</div>;
}
