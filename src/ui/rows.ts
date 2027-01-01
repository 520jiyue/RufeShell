// Fixed-height rows. Keep the overlap mounted while scrolling so active buttons
// and pending clicks keep their DOM identity. Short lists use ordinary markup.
const cleanups = new WeakMap<HTMLElement, () => void>();

export function clearRows(list: HTMLElement): void {
  cleanups.get(list)?.();
  cleanups.delete(list);
  list.replaceChildren();
}

export function renderRows<T>(
  list: HTMLElement,
  items: T[],
  height: number,
  row: (item: T, index: number) => string,
  empty: string,
  reset = false,
): void {
  const scroll = reset ? 0 : list.scrollTop;
  const focused = list.contains(document.activeElement) ? document.activeElement as HTMLElement : null;
  const previousKey = focused?.closest<HTMLElement>("[data-row-key]")?.dataset.rowKey;
  clearRows(list);
  if (!items.length) {
    list.innerHTML = empty;
    return;
  }

  const virtual = items.length > 100;
  const page = () => Math.max(1, Math.ceil(list.clientHeight / height));
  let start = 0;
  let end = 0;
  const top = document.createElement("div");
  const bottom = document.createElement("div");
  const markup = (from: number, to: number) => {
    let html = "";
    for (let i = from; i < to; i++) html += row(items[i], i).trim();
    return html;
  };
  function draw(offset: number): void {
    const first = Math.min(items.length - 1, Math.max(0, Math.floor(offset / height)));
    const nextStart = Math.max(0, first - 12);
    const nextEnd = Math.min(items.length, first + page() + 12);
    if (nextStart === start && nextEnd === end) return;
    if (nextStart >= end || nextEnd <= start) {
      list.replaceChildren(top, bottom);
      bottom.insertAdjacentHTML("beforebegin", markup(nextStart, nextEnd));
    } else {
      for (let i = start; i < nextStart; ++i) top.nextElementSibling!.remove();
      for (let i = end; i > nextEnd; --i) bottom.previousElementSibling!.remove();
      if (nextStart < start) top.insertAdjacentHTML("afterend", markup(nextStart, start));
      if (nextEnd > end) bottom.insertAdjacentHTML("beforebegin", markup(end, nextEnd));
    }
    start = nextStart;
    end = nextEnd;
    top.style.height = (start * height) + "px";
    bottom.style.height = ((items.length - end) * height) + "px";
  }

  const update = () => draw(list.scrollTop);
  const resize = virtual ? new ResizeObserver(update) : null;
  if (virtual) {
    top.setAttribute("aria-hidden", "true");
    bottom.setAttribute("aria-hidden", "true");
    list.style.overflowAnchor = "none";
    draw(Math.min(scroll, Math.max(0, items.length * height - list.clientHeight)));
    list.addEventListener("scroll", update, { passive: true });
    resize!.observe(list);
  } else {
    list.innerHTML = markup(0, items.length);
    end = items.length;
  }
  list.scrollTop = scroll;

  function navigate(event: KeyboardEvent): void {
    if (event.altKey || event.ctrlKey || event.metaKey || event.isComposing) return;
    const button = (event.target as Element).closest("button");
    const current = button?.closest<HTMLElement>("[data-row-key]");
    if (!button || !current) return;
    const index = start + Array.prototype.indexOf.call(list.children, current) - Number(virtual);
    const buttons = Array.from(current.querySelectorAll("button"));
    const column = buttons.indexOf(button);
    let next = index;
    let nextColumn = column;
    switch (event.key) {
      case "ArrowDown": next++; break;
      case "ArrowUp": next--; break;
      case "Home": next = 0; break;
      case "End": next = items.length - 1; break;
      case "PageDown": next += page() - 1; break;
      case "PageUp": next -= page() - 1; break;
      case "Tab":
        if (!virtual) return;
        if (event.shiftKey && !column && index === start && start > 0) {
          next--;
          nextColumn = Infinity;
        } else if (!event.shiftKey && column === buttons.length - 1 && index === end - 1 && end < items.length) {
          next++;
          nextColumn = 0;
        } else return;
        break;
      default: return;
    }
    event.preventDefault();
    next = Math.max(0, Math.min(items.length - 1, next));
    if (virtual && (next < start || next >= end)) {
      list.scrollTop = next * height;
      update();
    }
    const target = list.children[next - start + Number(virtual)];
    const actions = target?.querySelectorAll("button");
    if (actions?.length) {
      const action = actions[Math.min(nextColumn, actions.length - 1)];
      action.focus({ preventScroll: true });
      action.scrollIntoView({ block: "nearest", inline: "nearest" });
    }
  }
  list.addEventListener("keydown", navigate);
  cleanups.set(list, () => {
    resize?.disconnect();
    list.style.overflowAnchor = "";
    list.removeEventListener("scroll", update);
    list.removeEventListener("keydown", navigate);
  });
  if (previousKey && focused) {
    const current = list.querySelector<HTMLElement>(`[data-row-key="${CSS.escape(previousKey)}"]`);
    const column = Array.from(focused.parentElement?.querySelectorAll("button") ?? []).indexOf(focused as HTMLButtonElement);
    current?.querySelectorAll("button")[Math.max(0, column)]?.focus({ preventScroll: true });
  }
}
