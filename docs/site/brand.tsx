import type { SpaceId } from "./spaces";

export function ArrowRight() {
  return <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" width="19" height="19" aria-hidden="true">
    <path d="M4 12h16m-7-7 7 7-7 7" />
  </svg>;
}

type ProductId = SpaceId | "ui";

// Outlined letters keep the menu, tab and landing page independent of web fonts.
// The 20-unit capitals sit above a single wave in the product colours.
const letterW = "M14 17h5l2.7 13L25 17h4l3.3 13L35 17h5l-5 20h-5l-3-12-3 12h-5Z";
const letterD = "M34 17h7c6.4 0 10 3.7 10 10s-3.6 10-10 10h-7Zm5 4.3v11.4h2c3.2 0 5-1.9 5-5.7s-1.8-5.7-5-5.7Z";
const letterS = "M11.6 2.3 9.5 5.7Q8 4 5.9 4 4 4 4 5.6c0 2.9 7.8 1.2 7.8 8.3 0 4.1-2.8 6.4-6.2 6.4q-3.5 0-5.9-2.7l2.2-3.5q1.8 2.1 3.9 2.1 2 0 2-1.8C7.8 11.3 0 12.8 0 6 0 2 2.4-.3 5.9-.3q3.3 0 5.7 2.6Z";

const narrowW = `<path transform="translate(3 0) scale(.73 1)" d="${letterW}"/>`;

function icon(start: string, middle: string, end: string, letters: string) {
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" fill="white" fill-rule="evenodd">
    <defs>
      <linearGradient id="band" x1="0" y1="1" x2="1" y2="0">
        <stop stop-color="${start}"/><stop offset=".52" stop-color="${middle}"/><stop offset="1" stop-color="${end}"/>
      </linearGradient>
    </defs>
    <path fill="url(#band)" d="M0 22Q0 18 4 16L42 1Q45 0 48 2L62 14Q64 16 64 19V42Q64 46 60 48L22 63Q19 64 16 62L2 50Q0 48 0 45Z"/>
    <path fill="${start}" d="M0 22Q0 18 4 16L21 9 8 32 0 38Z"/>
    <path fill="${end}" d="M64 42Q64 46 60 48L43 55 56 32 64 26Z"/>
    <path d="M21 8H50Q56 8 56 14V43Q56 56 43 56H14Q8 56 8 50V21Q8 8 21 8Z" fill="#101422" stroke="white" stroke-opacity=".14"/>
    ${letters}
    <path d="M20 47C28 38 36 53 44 44" fill="none" stroke="url(#band)" stroke-width="4" stroke-linecap="round"/>
  </svg>`;
  return "data:image/svg+xml," + encodeURIComponent(svg);
}

export const productIcons: Record<ProductId, string> = {
  wake: icon("#00b5ae", "#00dc88", "#b8f34c", `<path transform="translate(5 0)" d="${letterW}"/>`),
  dom: icon("#5856ff", "#a256ff", "#f573ef", `
    <path d="M13 37 20 17h5l7 20h-5l-1.2-4H19l-1.2 4Zm7.4-8h4.2l-2.1-7Z${letterD}"/>`),
  css: icon("#215cff", "#229fff", "#4ce6ff", `
    <path transform="translate(.4 0) scale(.94 1)" d="M25.5 19.5 23 23Q22 21 20.5 21 18 21 18 27t2.5 6Q22 33 23 31l2.5 3.5q-1.8 2.8-5.1 2.8-6.7 0-6.7-10.3t6.7-10.3q3.3 0 5.1 2.8Z"/>
    <path transform="translate(26.7 17) scale(.91 1)" d="${letterS}"/>
    <path transform="translate(40 17) scale(.91 1)" d="${letterS}"/>`),
  ui: icon("#0b95ac", "#15dbc7", "#63f3c4", `
    <path d="M15 17h5v12q0 4 3.7 4t3.7-4V17h5v12q0 8.4-8.7 8.4T15 29ZM36 17h12v4h-3.5v12H48v4H36v-4h3.5V21H36Z"/>`),
  test: icon("#ff6428", "#ff972d", "#ffdd4d", `
    ${narrowW}
    <path d="M34 17h17v4.5h-6V37h-5V21.5H34Z"/>`),
  docs: icon("#ef356a", "#ff517b", "#ffa879", `
    ${narrowW}<path d="${letterD}"/>`),
};

export function ProductMark({ id }: { id: ProductId }) {
  return <img className="wake-mark" data-product={id} src={productIcons[id]} alt="" width="40" />;
}
