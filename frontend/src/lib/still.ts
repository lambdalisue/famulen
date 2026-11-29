/**
 * Keeps what waits where it is while the owner reads it: what is newly said
 * comes in above it, and the browser does not see to it, as Safari cannot.
 */
export function createStill() {
  let still: { waiting: Element; at: number; top: number } | undefined;
  const offset = (waiting: Element, list: Element) => waiting.getBoundingClientRect().top - list.getBoundingClientRect().top;
  return {
    mark(list: HTMLElement) {
      // It is what is read once it begins in the upper half of what is seen.
      const waiting = [...list.querySelectorAll(".approval:not([hidden])")].find(
        (el) => offset(el, list) < list.clientHeight / 2 && el.getBoundingClientRect().bottom > list.getBoundingClientRect().top,
      );
      still = waiting && { waiting, at: offset(waiting, list), top: list.scrollTop };
    },
    /** Whether what waits is what is read, and so was seen to. */
    hold(list: HTMLElement): boolean {
      if (!still || !list.contains(still.waiting)) return false;
      // Further than the owner scrolled since.
      const by = offset(still.waiting, list) - (still.at - (list.scrollTop - still.top));
      if (Math.abs(by) >= 1) list.scrollTop += by;
      return true;
    },
  };
}
