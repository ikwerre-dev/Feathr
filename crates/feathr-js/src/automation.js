// Feathr automation: what a user's click, typing or key press does beyond
// its events (following links, submitting forms, toggling checkboxes,
// typing that frameworks notice). Loaded into a page the first time it is
// needed, so pages nobody interacts with never pay for it.
__feathr_withInternals((I) => {
  "use strict";
  const { wrap, document, window, location, URL, Event, MouseEvent, KeyboardEvent, InputEvent, reportError, stripHash } = I;

  const fire = (el, type) => el.dispatchEvent(new Event(type, { bubbles: true }));
  const inputType = (el) => (el.localName === "input" ? (el.getAttribute("type") ?? "text").toLowerCase() : "");
  const isDisabled = (el) =>
    el.hasAttribute("disabled") && /^(button|input|select|textarea|option|optgroup|fieldset)$/.test(el.localName);
  function formOf(el) {
    const id = el.getAttribute("form");
    return id ? document.getElementById(id) : el.closest("form");
  }
  function setChecked(el, on) {
    el.checked = on;
    el.toggleAttribute("checked", on);
  }
  // Sets a control's value through the prototype setter, the way browsers
  // do, so frameworks that track `value` on the instance (React) see a
  // change. The attribute is updated too so screenshots show the text.
  function setValue(el, v) {
    let proto = Object.getPrototypeOf(el);
    let d;
    while (proto && !(d = Object.getOwnPropertyDescriptor(proto, "value"))) proto = Object.getPrototypeOf(proto);
    if (d?.set) d.set.call(el, v);
    else el.value = v;
    if (el.localName === "textarea") el.textContent = v;
    else if (el.localName === "input") el.setAttribute("value", v);
  }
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
    I.setNav({ url: target, body: null });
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
    const action = new URL(attr("action") || location.href, location.href);
    const body = formFields(form, submitter);
    if ((attr("method") ?? "").toLowerCase() === "post") I.setNav({ url: action.href, body });
    else {
      action.search = body;
      action.hash = "";
      I.setNav({ url: action.href, body: null });
    }
  }
  function activate(el) {
    if (isDisabled(el)) return;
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
    const click = new MouseEvent("click", { bubbles: true, cancelable: true });
    click.button = 0;
    click.detail = 1;
    if (!el.dispatchEvent(click)) {
      undo?.();
      return;
    }
    if (undo) {
      fire(el, "input");
      fire(el, "change");
      return;
    }
    const link = el.closest("a[href], area[href]");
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
      const control = id ? document.getElementById(id) : label.querySelector("input,select,textarea,button");
      if (control && control !== el && !control.contains(el)) activate(control);
    }
  }
  function implicitSubmit(input) {
    const form = formOf(input);
    if (!form) return;
    const button = [...form.querySelectorAll("button, input")].find((b) =>
      b.localName === "button" ? (b.getAttribute("type") ?? "submit").toLowerCase() === "submit" : /^(submit|image)$/.test(inputType(b)),
    );
    if (button) activate(button);
    else submitForm(form, null, true);
  }
  const editable = (el) => {
    const v = el.getAttribute("contenteditable");
    return v !== null && v !== "false";
  };
  function typeInto(el, text, clear) {
    el.focus();
    if (clear) {
      if (editable(el)) el.textContent = "";
      else setValue(el, "");
      el.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "deleteContentBackward" }));
    }
    for (const ch of text) {
      const key = ch === "\n" ? "Enter" : ch;
      const init = { key, bubbles: true, cancelable: true };
      if (el.dispatchEvent(new KeyboardEvent("keydown", init)) && el.dispatchEvent(new KeyboardEvent("keypress", init))) {
        if (key === "Enter" && el.localName === "input") implicitSubmit(el);
        else if (el.dispatchEvent(new InputEvent("beforeinput", { bubbles: true, cancelable: true, data: ch, inputType: "insertText" }))) {
          if (editable(el)) el.appendChild(document.createTextNode(ch));
          else setValue(el, el.value + ch);
          el.dispatchEvent(new InputEvent("input", { bubbles: true, data: ch, inputType: "insertText" }));
        }
      }
      el.dispatchEvent(new KeyboardEvent("keyup", init));
    }
    fire(el, "change");
  }
  function press(el, key) {
    const init = { key, code: key, bubbles: true, cancelable: true };
    const ok = el.dispatchEvent(new KeyboardEvent("keydown", init));
    if (ok && key.length === 1) el.dispatchEvent(new KeyboardEvent("keypress", init));
    if (ok && key === "Enter") {
      if (el.localName === "input") implicitSubmit(el);
      else if (el.localName === "a" || el.localName === "button" || el.getAttribute("role") === "button") activate(el);
    }
    el.dispatchEvent(new KeyboardEvent("keyup", init));
  }
  function selectOption(el, wanted) {
    const options = [...el.options];
    const option = options.find((o) => o.value === wanted) ?? options.find((o) => o.text.trim() === wanted.trim());
    if (!option) throw new Error(`no option with value or text "${wanted}"`);
    el.focus();
    options.forEach((o) => (o.selected = o === option));
    fire(el, "input");
    fire(el, "change");
  }
  const mouse = (el, type, bubbles) => el.dispatchEvent(new MouseEvent(type, { bubbles, cancelable: bubbles }));

  // A label stands for its control when typing, choosing or checking.
  function controlOf(el) {
    if (el.localName !== "label") return el;
    const id = el.getAttribute("for");
    return (id ? document.getElementById(id) : el.querySelector("input,select,textarea")) ?? el;
  }

  function act(kind, h, arg) {
    let el = h ? wrap(h) : (I.activeElement() ?? document.body ?? document.documentElement);
    if (/^(focus|type|fill|select|check|uncheck)$/.test(kind)) el = controlOf(el);
    switch (kind) {
      case "click":
        mouse(el, "mousedown", true);
        el.focus();
        mouse(el, "mouseup", true);
        activate(el);
        break;
      case "hover":
        mouse(el, "mouseover", true);
        mouse(el, "mouseenter", false);
        mouse(el, "mousemove", true);
        break;
      case "focus":
        el.focus();
        break;
      case "type":
        typeInto(el, arg, false);
        break;
      case "fill":
        typeInto(el, arg, true);
        break;
      case "select":
        selectOption(el, arg);
        break;
      case "check":
      case "uncheck":
        if (el.checked !== (kind === "check")) activate(el);
        break;
      case "press":
        press(el, arg);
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

  I.provide("automation", { activate, submitForm, formFields, act });
});
