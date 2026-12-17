// The two highlighted MDX snippets are the only source of code. Intermediate
// frames illustrate correspondences, not executable compiler output.
type Lines = NodeListOf<HTMLElement>;

// Use the same row key for corresponding lines before and after moving the tag.
// The closing tag (0) disappears, while the final ");" and "}" move up.
const sourceRows = [1, 2, 3, 4, 5, 6, 7, 0, 8, 9];
const outputRows = [3, 4, 5, 6, 7, 8, 9];

function frame(source: Lines, output: Lines, phase: number) {
  const lines = phase < 0 ? Array.from(source) : phase === 3 ? Array.from(output) : [
    source[0], source[1], source[2], source[3], output[2],
    phase >= 1 ? output[3] : source[5],
    phase >= 2 ? output[4] : source[6],
    output[5], output[6],
  ];
  const fragment = document.createDocumentFragment();
  const tokens = new Map<string, HTMLElement>();
  for (const [index, original] of lines.entries()) {
    const line = original.cloneNode(false) as HTMLElement;
    const row = phase < 0 ? sourceRows[index] : phase === 3 ? outputRows[index] : index + 1;
    line.dataset.line = String(index + 1);
    const walker = document.createTreeWalker(original, NodeFilter.SHOW_TEXT);
    // After lifting the tag name, keep the original event expression on its own line.
    const eventOnly = phase === 0 && row === 6;
    const start = eventOnly ? original.textContent!.indexOf("onClick") : 0;
    const end = eventOnly ? original.textContent!.lastIndexOf(">") : Infinity;
    if (eventOnly) line.append("    ");
    let offset = 0;
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      const text = node.textContent!;
      const part = text.slice(Math.max(0, start - offset), Math.max(0, end - offset));
      offset += text.length;
      for (const word of part.match(/[\w$]+|[\u4e00-\u9fff]+：?|=>|\s+|./gu) ?? []) {
        if (!word.trim()) {
          line.append(word);
          continue;
        }
        const token = document.createElement("span");
        token.textContent = word;
        token.className = node.parentElement === original ? "" : node.parentElement!.className;
        // Match repeated punctuation within a line. The opening button moves up into return.
        let id = (row === 6 && word === "button" ? 5 : row) + ":" + word;
        if (row === 5 && word === "(" && phase >= 0) id += "jsxs";
        // Keep the outer setCount parentheses in place while inserting the inner pair.
        if (row === 6 && (word === "(" || word === ")") && /\bcount\(?$/.test(line.textContent!)) id += "read";
        while (tokens.has(id)) id += "'";
        tokens.set(id, token);
        line.append(token);
      }
    }
    fragment.append(line);
  }
  return { fragment, tokens };
}

export function transformCode(editor: HTMLElement, phase: number, previous: number) {
  const source = editor.querySelectorAll<HTMLElement>(".compile-code .code-line");
  const output = editor.querySelectorAll<HTMLElement>(".compile-generated .code-line");
  const code = editor.querySelector<HTMLElement>(".compile-morph code");
  if (!code) return;
  if (source.length !== sourceRows.length || output.length !== outputRows.length) {
    code.textContent = editor.querySelector(".compile-generated code")?.textContent ?? "";
    return;
  }

  // Measure both layouts at the current font size and width, including wrapped lines.
  const from = frame(source, output, previous);
  code.replaceChildren(from.fragment);
  const origins = new Map<string, DOMRect>();
  const origin = code.getBoundingClientRect();
  for (const [id, token] of from.tokens) origins.set(id, token.getBoundingClientRect());
  const to = frame(source, output, phase);
  code.replaceChildren(to.fragment);
  const positions = Array.from(to.tokens, ([id, token]) => ({
    token, before: origins.get(id), after: token.getBoundingClientRect(),
  }));
  for (const { token, before, after } of positions) {
    if (!before) {
      token.classList.add("compile-insert");
    } else if (before.x !== after.x || before.y !== after.y) {
      token.style.setProperty("--dx", before.x - after.x + "px");
      token.style.setProperty("--dy", before.y - after.y + "px");
      token.classList.add("compile-move");
    }
  }
  // Keep the discarded punctuation at its old position just long enough to fade.
  for (const [id, token] of from.tokens) {
    if (to.tokens.has(id)) continue;
    const rect = origins.get(id)!;
    token.classList.add("compile-remove");
    token.setAttribute("aria-hidden", "true");
    token.style.left = rect.x - origin.x + "px";
    token.style.top = rect.y - origin.y + "px";
    code.append(token);
  }
}
