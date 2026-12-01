/** Класичний вибір у списку: клік, Ctrl/Cmd+клік (перемикання), Shift+клік (діапазон від якоря). */
export function nextSelection<T>(
  order: T[],
  selected: T[],
  anchor: T | null,
  clicked: T,
  e: { ctrlKey: boolean; metaKey: boolean; shiftKey: boolean },
): { selected: T[]; anchor: T | null } {
  if (e.shiftKey && anchor != null) {
    const a = order.indexOf(anchor);
    const b = order.indexOf(clicked);
    if (a >= 0 && b >= 0) {
      const [lo, hi] = a < b ? [a, b] : [b, a];
      const range = order.slice(lo, hi + 1);
      const base = e.ctrlKey || e.metaKey ? selected.filter((x) => !range.includes(x)) : [];
      return { selected: [...base, ...range], anchor };
    }
  }
  if (e.ctrlKey || e.metaKey) {
    return selected.includes(clicked)
      ? { selected: selected.filter((x) => x !== clicked), anchor: clicked }
      : { selected: [...selected, clicked], anchor: clicked };
  }
  return { selected: [clicked], anchor: clicked };
}
