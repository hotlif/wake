// Old Blink needs an unqualified scrollbar pseudo-element to hide the
// inactive track. Release it when overflowing, so the native or authored
// thumb remains in charge even if a theme arrives in a different chunk.
export default function installGutter(rules, watch) {
  if (typeof window === "undefined" || !window.document ||
      window.CSS.supports("scrollbar-gutter", "stable")) return;
  watch(rules, function (el, rule, resize) {
    if (resize) {
      resize.observe(el);
      // Do not subscribe to every row in a large list.
      if (el.childElementCount <= 16) {
        for (var child = el.firstElementChild; child; child = child.nextElementSibling) {
          resize.observe(child);
        }
      }
    }
    var empty = el.scrollHeight <= el.clientHeight && el.scrollWidth <= el.clientWidth &&
      window.getComputedStyle(el).overflowY === "scroll";
    if (empty !== el.hasAttribute(rule[0])) el.toggleAttribute(rule[0], empty);
  }, true, true);
}
