const candidates = "button,input,select,textarea,a[href],audio[controls],video[controls],summary,[tabindex],[contenteditable=true]";

function available(element: HTMLElement) {
  if (!element.isConnected || element.matches(":disabled,input[type=hidden]") ||
      element.closest('[hidden],[inert],[aria-hidden="true"],[aria-disabled="true"]')) return false;
  for (let node: HTMLElement | null = element; node; node = node.parentElement) {
    const style = getComputedStyle(node);
    if (style.display === "none" || style.visibility === "hidden" || style.visibility === "collapse") return false;
  }
  return true;
}

function controls(root: HTMLElement) {
  const items = new Set(root.querySelectorAll<HTMLElement>(candidates));
  for (const anchor of root.querySelectorAll<HTMLElement>("[aria-controls],[aria-owns],[aria-describedby]")) {
    if (!available(anchor)) continue;
    for (const attr of ["aria-controls", "aria-owns", "aria-describedby"]) {
      const ids = anchor.getAttribute(attr);
      if (!ids) continue;
      for (const id of ids.split(/\s+/)) {
        const portal = document.getElementById(id);
        if (!portal || root.contains(portal) || !available(portal)) continue;
        items.add(portal);
        for (const child of portal.querySelectorAll<HTMLElement>(candidates)) items.add(child);
      }
    }
  }
  return [...items].filter(item => item.tabIndex >= 0 && available(item));
}

export function tabInDialog(root: HTMLElement, backwards: boolean) {
  const items = controls(root);
  if (!items.length) return root.focus();
  const index = items.findIndex(item => item === document.activeElement);
  const next = backwards ? (index <= 0 ? items.length - 1 : index - 1) : (index + 1) % items.length;
  items[next].focus();
}

export function rememberDialogSource(top?: () => HTMLElement | null | undefined) {
  const source = document.activeElement;
  const prior = source instanceof HTMLElement && source !== document.body ? source : null;
  const parent = prior?.closest<HTMLElement>('[role="dialog"],[role="alertdialog"]');
  return () => queueMicrotask(() => {
    // React may remove inert or focus a replacement dialog later in the same commit.
    if (document.activeElement !== document.body) return;
    const current = top?.();
    if (current && available(current)) {
      if (prior && prior !== current && current.contains(prior) && available(prior)) prior.focus();
      else (controls(current)[0] ?? current).focus();
    } else if (prior && available(prior)) prior.focus();
    else if (parent && available(parent)) (controls(parent)[0] ?? parent).focus();
  });
}
