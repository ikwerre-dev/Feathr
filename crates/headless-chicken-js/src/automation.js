// Headless Chicken automation: what a user's click, typing or key press does beyond
// its events (following links, submitting forms, toggling checkboxes,
// typing that frameworks notice). Loaded into a page the first time it is
// needed, so pages nobody interacts with never pay for it.
__headless_chicken_withInternals((I) => {
  "use strict";
  const { chunk, wrap, document, window, location, URL, Event, MouseEvent, PointerEvent, KeyboardEvent, InputEvent, reportError, stripHash } = I;

  const fire = (el, type) => el.dispatchEvent(new Event(type, { bubbles: true }));
  const inputType = (el) => (el.localName === "input" ? (el.getAttribute("type") ?? "text").toLowerCase() : "");
  const isDisabled = (el) =>
    /^(button|input|select|textarea|option|optgroup|fieldset)$/.test(el.localName) &&
    (el.hasAttribute("disabled") || !!el.closest("fieldset[disabled]"));
  function formOf(el) {
    const id = el.getAttribute("form");
    return id ? document.getElementById(id) : el.closest("form");
  }
  // Sets `value` or `checked` through the prototype setter, the way browsers
  // do, so frameworks that track them on the instance (React) see a change.
  function setNative(el, prop, v) {
    let proto = Object.getPrototypeOf(el);
    let d;
    while (proto && !(d = Object.getOwnPropertyDescriptor(proto, prop))) proto = Object.getPrototypeOf(proto);
    if (d?.set) d.set.call(el, v);
    else el[prop] = v;
  }
  const setChecked = (el, on) => setNative(el, "checked", on);
  const setValue = (el, v) => setNative(el, "value", v);
  function followLink(a) {
    const raw = (a.getAttribute("href") ?? "").trim();
    if (/^javascript:/i.test(raw)) {
      try {
        (0, eval)(decodeURIComponent(raw.slice(11)));
      } catch (e) {
        reportError(e);
      }
      return;
    }
    const target = new URL(raw, location.href).href;
    if (raw.startsWith("#") || (target.includes("#") && stripHash(target) === stripHash(location.href))) {
      location.href = target;
      I.setDocHref(target);
      window.dispatchEvent(new Event("hashchange"));
      return;
    }
    I.setNav({ url: target, body: null, target: a.getAttribute("target") });
  }
  const encodeField = (s) => encodeURIComponent(String(s).replace(/\r?\n/g, "\r\n")).replace(/%20/g, "+");
  function formFields(form, submitter) {
    const out = [];
    for (const c of form.querySelectorAll("input,select,textarea,button")) {
      const name = c.getAttribute("name");
      if (!name || isDisabled(c)) continue;
      const type = inputType(c);
      if (c.localName === "button" || /^(submit|image|button|reset)$/.test(type)) {
        if (c === submitter) out.push([name, c.getAttribute("value") ?? ""]);
      } else if (type === "checkbox" || type === "radio") {
        if (c.checked) out.push([name, c.getAttribute("value") ?? "on"]);
      } else if (c.localName === "select") {
        if (c.hasAttribute("multiple")) [...c.options].filter((o) => o.selected).forEach((o) => out.push([name, o.value]));
        else if (c.selectedIndex >= 0) out.push([name, c.value]);
      } else if (type !== "file") out.push([name, c.value]);
    }
    return out.map(([k, v]) => encodeField(k) + "=" + encodeField(v)).join("&");
  }
  function submitForm(form, submitter, withEvent) {
    if (withEvent) {
      const ev = new Event("submit", { bubbles: true, cancelable: true });
      ev.submitter = submitter;
      if (!form.dispatchEvent(ev)) return;
    }
    const attr = (n) => submitter?.getAttribute("form" + n) ?? form.getAttribute(n);
    if ((attr("method") ?? "").toLowerCase() === "dialog") {
      form.closest("dialog")?.close(submitter?.getAttribute("value") ?? undefined);
      return;
    }
    const action = new URL(attr("action") || location.href, location.href);
    const body = formFields(form, submitter);
    const target = attr("target");
    if ((attr("method") ?? "").toLowerCase() === "post") I.setNav({ url: action.href, body, target });
    else {
      action.search = body;
      action.hash = "";
      I.setNav({ url: action.href, body: null, target });
    }
  }
  // Generators below yield where a browser runs promise jobs, after each
  // event, and TURN between the presses of a user, when timers run as well.
  // Frameworks update their state there, so the next event must see it.
  const TURN = 2;
  function* activating(el, event = new PointerEvent("click", { ...POINTER, detail: 1 })) {
    const control = el.closest("button, input, select, textarea");
    if (isDisabled(control ?? el)) return;
    const type = inputType(el);
    let undo = null;
    if (type === "checkbox" || type === "radio") {
      const before = el.checked;
      const name = el.getAttribute("name");
      const others =
        type === "radio" && name
          ? [...(formOf(el) ?? document).querySelectorAll("input[type=radio]")].filter(
              (r) => r !== el && r.checked && r.getAttribute("name") === name,
            )
          : [];
      setChecked(el, type === "checkbox" ? !before : true);
      others.forEach((r) => setChecked(r, false));
      undo = () => {
        setChecked(el, before);
        others.forEach((r) => setChecked(r, true));
      };
    }
    if (!el.dispatchEvent(event)) {
      undo?.();
      return;
    }
    if (undo) {
      fire(el, "input");
      fire(el, "change");
      return;
    }
    yield;
    const path = event.composedPath();
    if (I.needsElements() || path.some((n) => n.localName === "summary" || (n.localName === "button" && (n.hasAttribute("popovertarget") || n.hasAttribute("commandfor"))))) {
      chunk("elements").clicked(path);
    }
    // Through slots and out of shadow trees.
    const link = path.find((n) => n.nodeType === 1 && n.matches("a[href], area[href]"));
    if (link) return followLink(link);
    const button = el.closest("button, input");
    if (button && !isDisabled(button)) {
      const kind = button.localName === "button" ? (button.getAttribute("type") ?? "submit").toLowerCase() : inputType(button);
      const form = formOf(button);
      if (form && (kind === "submit" || kind === "image")) return submitForm(form, button, true);
    }
    const label = el.closest("label");
    if (label) {
      const id = label.getAttribute("for");
      const target = id ? document.getElementById(id) : label.querySelector("input,select,textarea,button");
      if (target && target !== el && !target.contains(el)) {
        target.focus();
        yield* activating(target);
      }
    }
  }
  // `element.click()`: page code is running, so no promise job can.
  function activate(el) {
    for (const _ of activating(el));
  }
  function* implicitSubmit(input) {
    const form = formOf(input);
    if (!form) return;
    const button = [...form.querySelectorAll("button, input")].find((b) =>
      b.localName === "button" ? (b.getAttribute("type") ?? "submit").toLowerCase() === "submit" : /^(submit|image)$/.test(inputType(b)),
    );
    if (button) yield* activating(button);
    else submitForm(form, null, true);
  }
  const editable = (el) => {
    const v = el.getAttribute("contenteditable");
    return v !== null && v !== "false";
  };
  function* typeInto(el, text, clear) {
    el.focus();
    yield TURN;
    if (clear) {
      if (editable(el)) el.textContent = "";
      else setValue(el, "");
      el.dispatchEvent(new InputEvent("input", { bubbles: true, composed: true, inputType: "deleteContentBackward" }));
      yield TURN;
    }
    for (const ch of text) {
      const key = ch === "\n" ? "Enter" : ch;
      const init = { key, bubbles: true, composed: true, cancelable: true };
      if (el.dispatchEvent(new KeyboardEvent("keydown", init)) && el.dispatchEvent(new KeyboardEvent("keypress", init))) {
        if (key === "Enter" && el.localName === "input") yield* implicitSubmit(el);
        else if (el.dispatchEvent(new InputEvent("beforeinput", { bubbles: true, composed: true, cancelable: true, data: ch, inputType: "insertText" }))) {
          if (editable(el)) el.appendChild(document.createTextNode(ch));
          else setValue(el, el.value + ch);
          el.dispatchEvent(new InputEvent("input", { bubbles: true, composed: true, data: ch, inputType: "insertText" }));
        }
      }
      el.dispatchEvent(new KeyboardEvent("keyup", init));
      yield TURN;
    }
    fire(el, "change");
  }
  function* press(el, key) {
    const init = { key, code: key, bubbles: true, composed: true, cancelable: true };
    const ok = el.dispatchEvent(new KeyboardEvent("keydown", init));
    if (ok && key.length === 1) el.dispatchEvent(new KeyboardEvent("keypress", init));
    yield;
    if (ok && key === "Enter") {
      if (el.localName === "input") yield* implicitSubmit(el);
      else if (el.localName === "a" || el.localName === "button" || el.getAttribute("role") === "button") yield* activating(el);
    }
    if (ok && key === "Escape" && I.needsElements()) chunk("elements").escape();
    el.dispatchEvent(new KeyboardEvent("keyup", init));
  }
  function selectOption(el, wanted) {
    const options = [...el.options];
    const option = options.find((o) => o.value === wanted) ?? options.find((o) => o.text.trim() === wanted.trim());
    if (!option) throw new Error(`no option with value or text "${wanted}"`);
    options.forEach((o) => (o.selected = o === option));
    fire(el, "input");
    fire(el, "change");
  }
  const POINTER = { bubbles: true, composed: true, cancelable: true, pointerId: 1, pointerType: "mouse", isPrimary: true };
  const mouse = (el, type, bubbles, buttons = 0) => el.dispatchEvent(new MouseEvent(type, { bubbles, composed: bubbles, cancelable: bubbles, buttons, detail: buttons }));
  const pointer = (el, type, buttons = 0) => el.dispatchEvent(new PointerEvent(type, { ...POINTER, buttons }));

  // A press moves the focus to the nearest thing that takes it, or away from
  // the field that had it, which is when forms mark that field as visited.
  function focusByMouse(el) {
    for (let n = el; n?.focus; n = n.parentNode) {
      n.focus();
      if (I.activeElement() === n) return;
    }
    I.activeElement()?.blur();
  }
  function* click(el) {
    if (isDisabled(el.closest("button, input, select, textarea") ?? el)) return;
    pointer(el, "pointerdown", 1);
    const focus = mouse(el, "mousedown", true, 1);
    yield;
    if (focus) focusByMouse(el);
    yield TURN;
    pointer(el, "pointerup");
    mouse(el, "mouseup", true);
    yield;
    yield* activating(el);
  }

  // A label stands for its control when typing, choosing or checking.
  function controlOf(el) {
    if (el.localName !== "label") return el;
    const id = el.getAttribute("for");
    return (id ? document.getElementById(id) : el.querySelector("input,select,textarea")) ?? el;
  }

  function* act(kind, h, arg) {
    let el = h ? wrap(h) : (I.activeElement() ?? document.body ?? document.documentElement);
    if (/^(focus|type|fill|select|check|uncheck)$/.test(kind)) el = controlOf(el);
    switch (kind) {
      case "click":
        yield* click(el);
        break;
      case "hover":
        pointer(el, "pointerover");
        el.dispatchEvent(new PointerEvent("pointerenter", { ...POINTER, bubbles: false, cancelable: false }));
        mouse(el, "mouseover", true);
        mouse(el, "mouseenter", false);
        mouse(el, "mousemove", true);
        break;
      case "focus":
        el.focus();
        break;
      case "type":
        yield* typeInto(el, arg, false);
        break;
      case "fill":
        yield* typeInto(el, arg, true);
        break;
      case "select":
        el.focus();
        yield;
        selectOption(el, arg);
        break;
      case "check":
      case "uncheck":
        if (el.checked !== (kind === "check")) yield* click(el);
        break;
      case "press":
        yield* press(el, arg);
        break;
      case "submit": {
        const form = el.localName === "form" ? el : formOf(el);
        if (!form) throw new Error("the element is not in a form");
        submitForm(form, null, true);
        break;
      }
      case "scroll":
        window.dispatchEvent(new Event("scroll"));
        document.dispatchEvent(new Event("scroll"));
        break;
      default:
        throw new Error(`unknown action "${kind}"`);
    }
  }

  I.provide("automation", { activate, submitForm, formFields, act, activating, focusByMouse, implicitSubmit, isDisabled, setValue, editable });
});
