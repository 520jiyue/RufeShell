import { icon } from "../icons.ts";
import { getLanguage, onLanguageChange } from "../i18n/index.ts";
import { escapeHtml } from "../utils.ts";

let activeMenu: {
  menu: HTMLElement;
  trigger: HTMLButtonElement;
  select: HTMLSelectElement;
  cleanup: () => void;
} | null = null;
let menuSequence = 0;

function selectedOptionLabel(select: HTMLSelectElement): string {
  const option =
    select.selectedOptions[0] ??
    select.options[select.selectedIndex] ??
    select.options[0];
  return option?.textContent?.trim() || (getLanguage() === "en" ? "Select" : "请选择");
}

function wrapperClasses(select: HTMLSelectElement, wrapper: HTMLElement): void {
  const flags: Array<[string, boolean]> = [
    ["is-dual-quick", select.classList.contains("dual-quick-select")],
    ["is-compact", Boolean(select.closest(".alert-rule-row"))],
    ["is-fwd-kind", Boolean(select.closest(".fwd-form"))],
  ];
  for (const [name, enabled] of flags) {
    if (wrapper.classList.contains(name) !== enabled) wrapper.classList.toggle(name, enabled);
  }
}

function ensureTrigger(
  select: HTMLSelectElement,
  wrapper: HTMLElement,
): HTMLButtonElement | null {
  let trigger = wrapper.querySelector<HTMLButtonElement>(":scope > .ui-select-trigger");
  if (trigger) return trigger;
  if (wrapper.querySelectorAll(":scope > select").length !== 1) return null;

  trigger = document.createElement("button");
  trigger.type = "button";
  trigger.className = "ui-select-trigger";
  trigger.setAttribute("aria-haspopup", "listbox");
  trigger.setAttribute("aria-expanded", "false");
  trigger.innerHTML = `<span class="ui-select-value"></span>${icon("chevronDown")}`;
  wrapper.append(trigger);

  trigger.addEventListener("click", event => {
    event.preventDefault();
    openSelectMenu(select, trigger);
  });
  trigger.addEventListener("keydown", event => {
    if (
      event.key === "ArrowDown" ||
      event.key === "ArrowUp" ||
      event.key === "Enter" ||
      event.key === " "
    ) {
      event.preventDefault();
      openSelectMenu(select, trigger);
    }
  });
  return trigger;
}

export function syncSelectUI(select: HTMLSelectElement): void {
  if (!select.isConnected) return;
  let wrapper = select.parentElement;
  if (!wrapper?.classList.contains("ui-select")) {
    select.dataset.uiEnhanced = "";
    select.classList.remove("ui-select-native");
    enhanceSelect(select);
    return;
  }

  wrapperClasses(select, wrapper);
  const trigger = ensureTrigger(select, wrapper);
  if (!trigger) return;
  const labelEl = trigger.querySelector<HTMLElement>(".ui-select-value");
  const nextLabel = selectedOptionLabel(select);
  if (labelEl && labelEl.textContent !== nextLabel) labelEl.textContent = nextLabel;
  if (trigger.disabled !== select.disabled) trigger.disabled = select.disabled;

  const ariaLabel = select.getAttribute("aria-label") || select.getAttribute("title");
  if (ariaLabel) {
    if (trigger.getAttribute("aria-label") !== ariaLabel) {
      trigger.setAttribute("aria-label", ariaLabel);
    }
  } else if (trigger.hasAttribute("aria-label")) {
    trigger.removeAttribute("aria-label");
  }

  select.dataset.uiEnhanced = "1";
  if (!select.classList.contains("ui-select-native")) select.classList.add("ui-select-native");
  if (select.tabIndex !== -1) select.tabIndex = -1;
  if (select.getAttribute("aria-hidden") !== "true") select.setAttribute("aria-hidden", "true");
}

export function setSelectValue(select: HTMLSelectElement, value: string): void {
  select.value = value;
  syncSelectUI(select);
}

export function setSelectDisabled(select: HTMLSelectElement, disabled: boolean): void {
  select.disabled = disabled;
  syncSelectUI(select);
}

export function closeActiveSelectMenu(): void {
  if (!activeMenu) return;
  const { menu, trigger, cleanup } = activeMenu;
  cleanup();
  trigger.setAttribute("aria-expanded", "false");
  trigger.classList.remove("is-open");
  trigger.removeAttribute("aria-controls");
  menu.remove();
  activeMenu = null;
}

function openSelectMenu(select: HTMLSelectElement, trigger: HTMLButtonElement): void {
  const wasSame = activeMenu?.select === select;
  closeActiveSelectMenu();
  if (wasSame || select.disabled || select.options.length === 0) return;

  const menu = document.createElement("div");
  menu.id = `ui-select-menu-${++menuSequence}`;
  menu.className = "ui-select-menu";
  menu.setAttribute("role", "listbox");
  menu.setAttribute("aria-label", trigger.getAttribute("aria-label") || selectedOptionLabel(select));

  const options = [...select.options];
  menu.innerHTML = options
    .map((option, index) => {
      const isSelected = option.value === select.value;
      return `
        <button
          id="${menu.id}-option-${index}"
          type="button"
          class="ui-select-option ${isSelected ? "is-selected" : ""}"
          role="option"
          aria-selected="${isSelected ? "true" : "false"}"
          data-value="${escapeHtml(option.value)}"
          ${option.disabled ? "disabled" : ""}
        >
          <span class="ui-select-opt-text">${escapeHtml(option.textContent?.trim() ?? "")}</span>
          ${isSelected ? '<span class="ui-select-check" aria-hidden="true">✓</span>' : ""}
        </button>
      `;
    })
    .join("");

  const dialogHost = trigger.closest("dialog[open]");
  (dialogHost ?? document.body).append(menu);
  trigger.setAttribute("aria-controls", menu.id);

  const rect = trigger.getBoundingClientRect();
  const minWidth = Math.max(rect.width, 136);
  menu.style.minWidth = `${minWidth}px`;
  menu.style.maxWidth = `${Math.min(window.innerWidth - 16, Math.max(minWidth, 320))}px`;

  const menuHeight = Math.min(260, menu.scrollHeight + 4);
  const spaceBelow = window.innerHeight - rect.bottom - 10;
  const spaceAbove = rect.top - 10;
  const openUpward = spaceBelow < menuHeight && spaceAbove > spaceBelow;

  if (openUpward) {
    menu.style.bottom = `${window.innerHeight - rect.top + 5}px`;
    menu.style.top = "auto";
    menu.style.maxHeight = `${Math.max(120, Math.min(260, spaceAbove))}px`;
  } else {
    menu.style.top = `${rect.bottom + 5}px`;
    menu.style.bottom = "auto";
    menu.style.maxHeight = `${Math.max(120, Math.min(260, spaceBelow))}px`;
  }

  const menuWidth = menu.offsetWidth || minWidth;
  const clampedLeft = Math.max(8, Math.min(rect.left, window.innerWidth - menuWidth - 8));
  menu.style.left = `${clampedLeft}px`;

  trigger.setAttribute("aria-expanded", "true");
  trigger.classList.add("is-open");

  const chooseValue = (value: string) => {
    const changed = select.value !== value;
    select.value = value;
    syncSelectUI(select);
    closeActiveSelectMenu();
    trigger.focus();
    if (changed) {
      select.dispatchEvent(new Event("change", { bubbles: true }));
    }
  };

  let ignoreOpeningScroll = true;
  const openingScrollTimer = window.setTimeout(() => {
    ignoreOpeningScroll = false;
  }, 100);

  menu.addEventListener("click", event => {
    const option = (event.target as HTMLElement).closest<HTMLButtonElement>(".ui-select-option");
    if (!option || option.disabled) return;
    chooseValue(option.dataset.value ?? "");
  });

  const onDocumentPointerDown = (event: PointerEvent) => {
    const target = event.target as Node;
    if (menu.contains(target) || trigger.contains(target)) return;
    closeActiveSelectMenu();
  };

  const onDocumentClose = (event: Event) => {
    const host = event.target;
    if (host instanceof HTMLElement && host.contains(trigger)) {
      closeActiveSelectMenu();
    }
  };

  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key === "Escape" || event.key === "Tab") {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
      }
      closeActiveSelectMenu();
      trigger.focus();
      return;
    }
    const items = [
      ...menu.querySelectorAll<HTMLButtonElement>(".ui-select-option:not(:disabled)"),
    ];
    if (!items.length) return;
    const focusedIndex = items.indexOf(document.activeElement as HTMLButtonElement);

    if (event.key === "ArrowDown") {
      event.preventDefault();
      items[(focusedIndex + 1 + items.length) % items.length]?.focus();
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      items[(focusedIndex - 1 + items.length) % items.length]?.focus();
    } else if (event.key === "Home") {
      event.preventDefault();
      items[0]?.focus();
    } else if (event.key === "End") {
      event.preventDefault();
      items[items.length - 1]?.focus();
    } else if (event.key === "Enter" && focusedIndex >= 0) {
      event.preventDefault();
      chooseValue(items[focusedIndex].dataset.value ?? "");
    }
  };

  const onResizeOrScroll = (event: Event) => {
    if (event.type === "scroll" && ignoreOpeningScroll) return;
    if (event.type === "scroll" && menu.contains(event.target as Node)) return;
    closeActiveSelectMenu();
  };

  const activeOption = menu.querySelector<HTMLElement>(".ui-select-option.is-selected");
  activeOption?.scrollIntoView({ block: "nearest" });
  activeOption?.focus({ preventScroll: true });

  document.addEventListener("pointerdown", onDocumentPointerDown, true);
  document.addEventListener("keydown", onKeyDown, true);
  document.addEventListener("close", onDocumentClose, true);
  window.addEventListener("resize", onResizeOrScroll);
  window.addEventListener("scroll", onResizeOrScroll, true);

  activeMenu = {
    menu,
    trigger,
    select,
    cleanup: () => {
      window.clearTimeout(openingScrollTimer);
      document.removeEventListener("pointerdown", onDocumentPointerDown, true);
      document.removeEventListener("keydown", onKeyDown, true);
      document.removeEventListener("close", onDocumentClose, true);
      window.removeEventListener("resize", onResizeOrScroll);
      window.removeEventListener("scroll", onResizeOrScroll, true);
    },
  };

}

function enhanceSelect(select: HTMLSelectElement): void {
  if (!select.isConnected) return;
  let wrapper = select.parentElement;
  if (!wrapper?.classList.contains("ui-select")) {
    wrapper = document.createElement("div");
    wrapper.className = "ui-select";
    select.parentNode?.insertBefore(wrapper, select);
    wrapper.append(select);
  }
  wrapperClasses(select, wrapper);
  ensureTrigger(select, wrapper);
  syncSelectUI(select);
}

function reconcileSelect(select: HTMLSelectElement): void {
  syncSelectUI(select);
}

function reconcileRoot(root: ParentNode): void {
  const selects: HTMLSelectElement[] = [];
  if (root instanceof HTMLSelectElement) selects.push(root);
  else if (root instanceof HTMLOptionElement && root.parentElement instanceof HTMLSelectElement) {
    selects.push(root.parentElement);
  } else {
    selects.push(...root.querySelectorAll<HTMLSelectElement>("select"));
  }
  selects.forEach(enhanceSelect);
}

export function enhanceAllSelects(root: ParentNode = document): void {
  reconcileRoot(root);
}

let selectsInitialized = false;

export function initCustomSelects(): void {
  if (selectsInitialized) return;
  selectsInitialized = true;

  enhanceAllSelects(document);

  document.addEventListener("change", event => {
    const select = (event.target as Element | null)?.closest?.("select");
    if (select instanceof HTMLSelectElement) reconcileSelect(select);
  });
  document.addEventListener(
    "reset",
    event => {
      const form = event.target;
      window.setTimeout(() => {
        if (form instanceof HTMLFormElement) reconcileRoot(form);
      }, 0);
    },
    true,
  );

  const observer = new MutationObserver(mutations => {
    if (activeMenu && !activeMenu.trigger.isConnected) closeActiveSelectMenu();
    for (const mutation of mutations) {
      const target = mutation.target;
      // These high-frequency renderers never create select controls.
      if (target instanceof Element && target.closest(".xterm, .file-list, .dual-list, .dual-diff-list, .ops-table-list, .connection-list")) continue;
      if (target instanceof HTMLSelectElement) {
        if (
          activeMenu?.select === target &&
          (mutation.type === "childList" || mutation.attributeName === "disabled")
        ) {
          closeActiveSelectMenu();
        }
        reconcileSelect(target);
        continue;
      }
      if (target instanceof HTMLOptionElement && target.parentElement instanceof HTMLSelectElement) {
        if (activeMenu?.select === target.parentElement) closeActiveSelectMenu();
        reconcileSelect(target.parentElement);
        continue;
      }
      if (target instanceof Element) {
        const wrapper = target.closest(".ui-select");
        if (wrapper) {
          const select = wrapper.querySelector<HTMLSelectElement>(":scope > select");
          if (select) reconcileSelect(select);
        }
      }

      for (const node of mutation.addedNodes) {
        if (!(node instanceof Element)) continue;
        if (node.matches(".ui-select")) {
          const select = node.querySelector<HTMLSelectElement>(":scope > select");
          if (select) reconcileSelect(select);
        } else {
          reconcileRoot(node);
        }
      }
      for (const node of mutation.removedNodes) {
        if (!(node instanceof Element)) continue;
        if (node instanceof HTMLSelectElement && activeMenu?.select === node) {
          closeActiveSelectMenu();
        } else if (
          node.matches(".ui-select-trigger") &&
          activeMenu?.trigger === node
        ) {
          closeActiveSelectMenu();
        }
      }
    }
  });

  observer.observe(document.body, {
    childList: true,
    subtree: true,
    characterData: true,
    attributes: true,
    attributeFilter: ["disabled", "multiple", "aria-label", "title", "class"],
  });

  onLanguageChange(() => {
    document
      .querySelectorAll<HTMLSelectElement>("select")
      .forEach(select => reconcileSelect(select));
  });
}
