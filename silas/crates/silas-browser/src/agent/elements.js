const clean = text => String(text ?? '').replace(/\s+/g, ' ').trim();
const clip = (text, max) => text.length > max ? text.slice(0, max - 1) + '…' : text;

// The registry is a non-enumerable property of this document's window, so it is gone after a
// navigation and is reset when the address (without its fragment) changes.
function refRegistry() {
    const page = location.origin + location.pathname + location.search;
    let registry = window.__silasRefs;
    if (!registry || registry.page !== page) {
        registry = {page, next: 1, byRef: new Map(), byElement: new WeakMap()};
        Object.defineProperty(window, '__silasRefs', {value: registry, configurable: true, enumerable: false, writable: false});
    }
    return registry;
}

function refOf(el) {
    const registry = refRegistry();
    let ref = registry.byElement.get(el);
    if (!ref) {
        ref = 'e' + registry.next++;
        registry.byElement.set(el, ref);
        registry.byRef.set(ref, new WeakRef(el));
    }
    return ref;
}

function elementFor(ref) {
    const id = clean(ref).replace(/^\[|\]$/g, '');
    const el = refRegistry().byRef.get(id)?.deref();
    if (!el || !el.isConnected)
        throw Error('Element ' + id + ' is not on the page any more. Take a new browser_snapshot.');
    return el;
}

function shown(el) {
    if (!el.getClientRects().length) return false;
    const visibility = getComputedStyle(el).visibility;
    return visibility !== 'hidden' && visibility !== 'collapse';
}

const ROLES = ['button', 'link', 'checkbox', 'radio', 'tab', 'menuitem', 'menuitemcheckbox', 'menuitemradio', 'option',
    'switch', 'combobox', 'textbox', 'searchbox', 'slider', 'treeitem'];
const INTERACTIVE = 'a[href],button,input,select,textarea,summary,[contenteditable=""],[contenteditable=true],' +
    ROLES.map(role => '[role=' + role + ']').join(',');

// Every element that matches, also inside open shadow roots.
function everywhere(selector, root = document) {
    const found = [];
    for (const el of root.querySelectorAll('*')) {
        if (el.matches(selector)) found.push(el);
        if (el.shadowRoot) found.push(...everywhere(selector, el.shadowRoot));
    }
    return found;
}

function holds(outer, inner) {
    for (let node = inner; node; node = node.parentNode || node.host) if (node === outer) return true;
    return false;
}

function focusedElement() {
    let el = document.activeElement;
    while (el?.shadowRoot?.activeElement) el = el.shadowRoot.activeElement;
    return el;
}

// A checkbox, radio or file field that the page hides and shows only as its label.
function hiddenControl(el) {
    const control = el instanceof HTMLLabelElement ? el.control : null;
    return control instanceof HTMLInputElement && ['checkbox', 'radio', 'file'].includes(control.type) && !shown(control) ? control : null;
}

function isPassword(el) {
    return el instanceof HTMLInputElement && (el.type === 'password' || /password/i.test(el.autocomplete || ''));
}

function isField(el) {
    return el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement || el instanceof HTMLSelectElement;
}

function kindOf(el) {
    const tag = el.tagName.toLowerCase();
    if (tag === 'label') return hiddenControl(el)?.type ?? null;
    if (tag === 'a' && el.hasAttribute('href')) return 'link';
    if (tag === 'button' || tag === 'summary') return 'button';
    if (tag === 'select') return 'select';
    if (tag === 'textarea') return 'textbox';
    if (tag === 'input') {
        const type = el.type;
        if (type === 'hidden') return null;
        if (isPassword(el)) return 'password';
        if (['submit', 'button', 'reset', 'image'].includes(type)) return 'button';
        if (['checkbox', 'radio', 'file', 'range', 'color', 'date', 'datetime-local', 'month', 'week', 'time'].includes(type)) return type;
        if (type === 'search') return 'searchbox';
        return 'textbox';
    }
    if (el.isContentEditable && !el.parentElement?.isContentEditable) return 'textbox';
    const role = el.getAttribute('role');
    return ROLES.includes(role) ? role : null;
}

function nameOf(el) {
    const labelledBy = el.getAttribute('aria-labelledby');
    if (labelledBy) {
        const text = clean(labelledBy.split(/\s+/).map(id => document.getElementById(id)?.innerText || '').join(' '));
        if (text) return text;
    }
    const aria = clean(el.getAttribute('aria-label'));
    if (aria) return aria;
    if (el.labels?.length) {
        const text = clean([...el.labels].map(label => labelText(label, el)).join(' '));
        if (text) return text;
    }
    if (el instanceof HTMLInputElement && ['submit', 'button', 'reset'].includes(el.type)) return clean(el.value) || el.type;
    if (el instanceof HTMLInputElement && el.type === 'image') return clean(el.alt) || 'image';
    if (!isField(el)) {
        const text = clean(el.innerText);
        if (text) return text;
        const image = el.querySelector?.('img[alt]');
        if (image && clean(image.alt)) return clean(image.alt);
    }
    return clean(el.getAttribute('title')) || (isField(el) ? '' : clean(el.getAttribute('name')));
}

function labelText(label, control) {
    let text = '';
    const walker = document.createTreeWalker(label, NodeFilter.SHOW_TEXT);
    for (let node = walker.nextNode(); node; node = walker.nextNode())
        if (!control.contains(node) && node.parentElement?.closest('label') === label) text += ' ' + node.textContent;
    return text;
}

function labelsAControl(el) {
    return el instanceof HTMLLabelElement && el.control && kindOf(el.control) !== null && shown(el.control);
}

function shortHref(el) {
    const href = el.getAttribute('href') || '';
    if (/^\s*javascript:/i.test(href)) return '';
    try {
        const url = new URL(el.href);
        return clip(url.origin === location.origin ? url.pathname + url.search + url.hash : url.href, 120);
    } catch {
        return clip(href, 120);
    }
}

function describe(el, kind = kindOf(el) || 'element') {
    let line = '[' + refOf(el) + '] ' + kind;
    const box = hiddenControl(el) || el;
    const name = clip(nameOf(el), 80);
    if (name) line += ' "' + name + '"';
    if (kind === 'link') {
        const href = shortHref(el);
        if (href) line += ' -> ' + href;
    }
    if (el instanceof HTMLInputElement && kind === 'textbox' && el.type !== 'text') line += ' (' + el.type + ')';
    const placeholder = clean(el.getAttribute('placeholder'));
    if (placeholder && placeholder !== name) line += ' placeholder "' + clip(placeholder, 60) + '"';
    if (kind === 'password') {
        line += el.value ? ' (filled)' : ' (empty)';
    } else if (box instanceof HTMLInputElement && ['checkbox', 'radio'].includes(box.type)) {
        line += box.checked ? ' checked' : ' unchecked';
    } else if (el instanceof HTMLSelectElement) {
        const chosen = [...el.selectedOptions].map(o => clean(o.text)).join(', ');
        if (chosen) line += ' = "' + clip(chosen, 60) + '"';
        const options = [...el.options].slice(0, 20).map(o => '"' + clip(clean(o.text), 40) + '"');
        line += ' options: ' + options.join(', ') + (el.options.length > 20 ? ', … (' + el.options.length + ' in all)' : '');
    } else if ((el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement) && kind !== 'button' && el.value) {
        line += ' = "' + clip(clean(el.value), 80) + '"';
    } else if (kind === 'textbox' && el.isContentEditable && clean(el.innerText)) {
        line += ' = "' + clip(clean(el.innerText), 80) + '"';
    }
    for (const state of ['checked', 'expanded', 'selected', 'pressed']) {
        const value = el.getAttribute('aria-' + state);
        if (value === 'true' || value === 'false') line += ' ' + state + '=' + value;
    }
    if (box.disabled || el.getAttribute('aria-disabled') === 'true') line += ' disabled';
    if (el.required) line += ' required';
    return line;
}

const SENSITIVE = /\b(submit|apply|pay|buy|checkout|check out|order|purchase|send|delete|remove|sign out|log out|logout|signout|confirm)\b/i;
const SENSITIVE_PATH = /(log-?out|sign-?out|delete|remove|checkout|unsubscribe)/i;

function submittedForm(el) {
    if (el instanceof HTMLButtonElement && el.type === 'submit') return el.form;
    if (el instanceof HTMLInputElement && ['submit', 'image'].includes(el.type)) return el.form;
    return null;
}

function formReason(form) {
    const label = [form.getAttribute('action'), form.id, form.getAttribute('name'), form.getAttribute('aria-label'), form.className].join(' ');
    const found = SENSITIVE.exec(label) || SENSITIVE_PATH.exec(form.getAttribute('action') || '');
    return found ? 'its form looks like "' + found[0].toLowerCase() + '"' : null;
}

// Why pressing this element may submit, pay, send or delete something, or null.
function sensitiveReason(el) {
    const label = [nameOf(el), el.getAttribute('title'), el instanceof HTMLInputElement ? el.value : ''].join(' ');
    const found = SENSITIVE.exec(label);
    if (found) return 'its label looks like "' + found[0].toLowerCase() + '"';
    if (el instanceof HTMLAnchorElement && el.href && SENSITIVE_PATH.test(el.pathname)) return 'its link looks like "' + SENSITIVE_PATH.exec(el.pathname)[0].toLowerCase() + '"';
    const form = submittedForm(el);
    return form ? formReason(form) : null;
}

function defaultButton(form) {
    return [...form.elements].find(el => submittedForm(el) === form) || null;
}

// Why submitting this form with Enter may be a sensitive step, or null.
function formSubmitReason(form) {
    const button = defaultButton(form);
    return (button && sensitiveReason(button)) || formReason(form);
}
