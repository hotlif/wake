import type { Child, Component } from '@crab-dev/aot-dom'

export interface RenderOptions {
  /** A container in the current page. A supplied container survives unmount. */
  container?: HTMLElement
  wrapper?: Component<{ children: Child }>
}

export interface RenderResult {
  /** The whole test page, including content mounted outside this component. */
  readonly document: Document
  readonly window: Window & typeof globalThis
  readonly keyboard: Keyboard
  readonly mouse: Mouse
  readonly container: HTMLElement
  selectOptions(element: HTMLSelectElement, values: string | Element | readonly (string | Element)[]): Promise<void>
  upload(element: HTMLInputElement, files: File | readonly File[]): Promise<void>
  /** Remount the new UI in the same container. */
  rerender(ui: Child): Promise<void>
  unmount(): Promise<void>
}

export function render(ui: Child, options?: RenderOptions): Promise<RenderResult>
export function cleanup(): Promise<void>
export function waitFor<T>(
  callback: () => T | PromiseLike<T>,
  options?: { timeout?: number; interval?: number },
): Promise<T>

type Letter =
  | 'a' | 'b' | 'c' | 'd' | 'e' | 'f' | 'g' | 'h' | 'i' | 'j' | 'k' | 'l' | 'm'
  | 'n' | 'o' | 'p' | 'q' | 'r' | 's' | 't' | 'u' | 'v' | 'w' | 'x' | 'y' | 'z'
export type KeyboardKey =
  | Letter | Uppercase<Letter> | `${0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9}`
  | `F${1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | 11 | 12}`
  | 'Shift' | 'Control' | 'Alt' | 'Meta' | 'PageUp' | 'PageDown' | 'Insert'
  | 'Tab' | 'Enter' | 'Backspace' | 'Escape' | 'Delete' | 'Home' | 'End'
  | 'ArrowLeft' | 'ArrowUp' | 'ArrowRight' | 'ArrowDown' | 'Space' | ' '
  | ';' | ':' | '=' | '+' | ',' | '<' | '-' | '_' | '.' | '>' | '/' | '?' | '`' | '~'
  | '[' | '{' | '\\' | '|' | ']' | '}' | "'" | '"'

/** Modifiers apply only to the next press. */
export interface KeyboardModifiers {
  readonly ctrl: KeyboardModifiers
  readonly alt: KeyboardModifiers
  readonly shift: KeyboardModifiers
  readonly meta: KeyboardModifiers
  press(key: KeyboardKey): KeyboardChain
}

export interface Keyboard extends KeyboardModifiers {
  /** Enter literal text into the currently focused element. */
  input(text: string): KeyboardChain
  /** Write text to the browser clipboard and invoke Chromium's native paste command. */
  paste(text: string): KeyboardChain
  /** Press and release the key count times (1–65535). */
  repeat(key: KeyboardKey, count: number): KeyboardChain
  down(key: KeyboardKey): KeyboardChain
  up(key: KeyboardKey): KeyboardChain
}

/** Await the final action to send the whole sequence in order. */
export type KeyboardChain = Keyboard & PromiseLike<void>
export type MouseChain = Mouse & PromiseLike<void>

export type MouseButton = 'left' | 'middle' | 'right'
export interface MouseOptions {
  button?: MouseButton
}

export interface ClickOptions extends MouseOptions {
  /** Number of consecutive clicks (1–65535). Defaults to one. */
  count?: number
}

/** Coordinates and scroll deltas are in CSS pixels relative to the viewport. */
export interface Mouse {
  click(element: Element, options?: ClickOptions): MouseChain
  click(x: number, y: number, options?: ClickOptions): MouseChain
  middleClick(element: Element): MouseChain
  middleClick(x: number, y: number): MouseChain
  rightClick(element: Element): MouseChain
  rightClick(x: number, y: number): MouseChain
  dblClick(element: Element, options?: MouseOptions): MouseChain
  dblClick(x: number, y: number, options?: MouseOptions): MouseChain
  move(x: number, y: number): MouseChain
  down(button?: MouseButton): MouseChain
  up(button?: MouseButton): MouseChain
  hover(element: Element): MouseChain
  unhover(): MouseChain
  drag(source: Element, destination: Element): MouseChain
  scroll(deltaX: number, deltaY: number): MouseChain
}
