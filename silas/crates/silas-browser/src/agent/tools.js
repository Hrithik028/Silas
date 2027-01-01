const SKIPPED = new Set(['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE', 'HEAD', 'META', 'LINK']);
const LINE_LIMIT = 4000;

function outline() {
    const lines = [];
    let text = '';
    const flush = () => {
        const line = clean(text);
        if (line && line !== '-') lines.push(clip(line, 400));
        text = '';
    };
    const walk = (node, quiet = false) => {
        for (const child of node.childNodes) {
            if (lines.length >= LINE_LIMIT) return;
            if (child.nodeType === Node.TEXT_NODE) {
                if (!quiet) text += ' ' + child.textContent;
                continue;
            }
            if (child.nodeType !== Node.ELEMENT_NODE || SKIPPED.has(child.tagName)) continue;
            const el = child;
            const style = getComputedStyle(el);
            if (style.display === 'contents') {
                walk(el, quiet);
                continue;
            }
            if (!shown(el)) continue;
            if (el.tagName === 'IFRAME' || el.tagName === 'FRAME') {
                flush();
                let url = null;
                try { url = new URL(el.src); } catch { /* about:blank or srcdoc */ }
                const title = clean(el.title || el.name);
                const roomy = el.clientWidth >= 200 && el.clientHeight >= 100 && /^https?:$/.test(url?.protocol) && url.href.length <= 600;
                lines.push('[frame' + (title ? ' "' + clip(title, 60) + '"' : '') + (url?.host ? ' from ' + url.host : '') + ': contents not shown' +
                    (roomy ? '; to read or use them, open ' + url.href : '') + ']');
                continue;
            }
            const kind = kindOf(el);
            if (kind) {
                flush();
                lines.push(describe(el, kind));
                if (!isField(el) && el.querySelector(INTERACTIVE)) walk(el, !!hiddenControl(el));
                continue;
            }
            const block = !style.display.startsWith('inline');
            if (/^H[1-6]$/.test(el.tagName) && !el.querySelector(INTERACTIVE)) {
                flush();
                const heading = clean(el.innerText);
                if (heading) lines.push('#'.repeat(Number(el.tagName[1])) + ' ' + clip(heading, 200));
                continue;
            }
            if (block) flush();
            if (el.tagName === 'LI') text = '- ';
            if (el.tagName === 'IMG' && clean(el.alt)) text += ' [image: ' + clip(clean(el.alt), 60) + ']';
            walk(el, quiet || labelsAControl(el));
            if (el.shadowRoot) walk(el.shadowRoot, quiet);
            if (block) flush();
        }
    };
    if (document.body) walk(document.body);
    flush();
    return lines;
}

function readable(el) {
    if (isPassword(el)) return '(password field)';
    if (el instanceof HTMLSelectElement) return [...el.selectedOptions].map(o => clean(o.text)).join(', ');
    if (el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement) return el.value;
    const inside = [el, ...everywhere('*', el)].filter(host => host.shadowRoot && shown(host))
        .flatMap(host => [...host.shadowRoot.children]).map(child => child.innerText || '');
    return [el.innerText || el.textContent || '', ...inside].join('\n').replace(/[ \t]+\n/g, '\n').replace(/\n{3,}/g, '\n\n').trim();
}

function find(query) {
    const wanted = clean(query).toLowerCase();
    if (!wanted) throw Error('Give some text to find.');
    const found = new Map();
    let total = 0;
    for (const el of everywhere(INTERACTIVE + ',label')) {
        const kind = kindOf(el);
        if (!kind || !shown(el)) continue;
        const value = isPassword(el) ? '' : (el.value ?? '');
        const haystack = [nameOf(el), el.getAttribute('placeholder'), value, el.getAttribute('href')].join(' ').toLowerCase();
        if (!haystack.includes(wanted)) continue;
        total++;
        if (found.size < 20) found.set(el, describe(el, kind));
    }
    for (const parent of everywhere('*')) {
        if (![...parent.childNodes].some(node => node.nodeType === Node.TEXT_NODE && node.textContent.toLowerCase().includes(wanted))) continue;
        const label = parent.closest('label');
        if (SKIPPED.has(parent.tagName) || !shown(parent) || parent.closest(INTERACTIVE) || (label && hiddenControl(label))) continue;
        if (found.has(parent)) continue;
        total++;
        if (found.size >= 20) continue;
        const whole = clean(parent.innerText);
        const at = whole.toLowerCase().indexOf(wanted);
        const start = Math.max(0, at - 60);
        const snippet = (start > 0 ? '…' : '') + clip(whole.slice(start), 160);
        found.set(parent, '[' + refOf(parent) + '] text "' + snippet + '"');
    }
    return {matches: [...found.values()], total};
}

function pointerAt(el) {
    el.scrollIntoView({block: 'center', inline: 'center', behavior: 'instant'});
    const box = el.getBoundingClientRect();
    return {x: box.left + box.width / 2, y: box.top + box.height / 2};
}

function realClick(el) {
    const {x, y} = pointerAt(el);
    const base = {bubbles: true, cancelable: true, composed: true, view: window, clientX: x, clientY: y, screenX: x, screenY: y};
    const pointer = {...base, pointerId: 1, pointerType: 'mouse', isPrimary: true};
    let covering = document.elementFromPoint(x, y);
    for (let inner; (inner = covering?.shadowRoot?.elementFromPoint(x, y)) && inner !== covering;) covering = inner;
    el.dispatchEvent(new PointerEvent('pointerover', pointer));
    el.dispatchEvent(new MouseEvent('mouseover', base));
    el.dispatchEvent(new PointerEvent('pointerdown', {...pointer, button: 0, buttons: 1}));
    const down = el.dispatchEvent(new MouseEvent('mousedown', {...base, button: 0, buttons: 1}));
    if (down && typeof el.focus === 'function') el.focus({preventScroll: true});
    el.dispatchEvent(new PointerEvent('pointerup', {...pointer, button: 0, buttons: 0}));
    el.dispatchEvent(new MouseEvent('mouseup', {...base, button: 0, buttons: 0}));
    el.dispatchEvent(new MouseEvent('click', {...base, button: 0, buttons: 0, detail: 1}));
    return covering && !holds(el, covering) && !holds(covering, el) ? describe(covering) : null;
}

function click({ref, sensitive}) {
    const el = elementFor(ref);
    const line = describe(el);
    if (!sensitive) {
        const reason = sensitiveReason(el);
        if (reason) return {refused: reason, line};
    }
    if (el.disabled) throw Error(line + ' is disabled.');
    if (kindOf(el) === 'file') throw Error(line + ' takes a file, and only the user can choose one. Ask them to take over the browser, add the file and hand it back.');
    const covered = realClick(el);
    return {line, covered};
}

function setValue(el, value) {
    const proto = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(proto, 'value').set.call(el, value);
    el.dispatchEvent(new InputEvent('input', {bubbles: true, composed: true, inputType: 'insertText', data: value}));
    el.dispatchEvent(new Event('change', {bubbles: true}));
}

// Many pages still read these old codes instead of the key's name.
const KEY_CODES = {Backspace: 8, Tab: 9, Enter: 13, Shift: 16, Escape: 27, ' ': 32, PageUp: 33, PageDown: 34, End: 35, Home: 36,
    ArrowLeft: 37, ArrowUp: 38, ArrowRight: 39, ArrowDown: 40, Delete: 46};

function keyEvent(el, type, key, modifiers = {}) {
    const code = key.length === 1 ? (/[a-z]/i.test(key) ? 'Key' + key.toUpperCase() : /\d/.test(key) ? 'Digit' + key : key === ' ' ? 'Space' : '') : key;
    const keyCode = KEY_CODES[key] || (/^[a-z0-9]$/i.test(key) ? key.toUpperCase().charCodeAt(0) : 0);
    return el.dispatchEvent(new KeyboardEvent(type, {key, code, keyCode, which: keyCode, bubbles: true, cancelable: true, composed: true, ...modifiers}));
}

function submitWithEnter(el) {
    const form = el.form;
    const proceed = keyEvent(el, 'keydown', 'Enter');
    if (proceed) keyEvent(el, 'keypress', 'Enter');
    if (proceed && form && !(el instanceof HTMLTextAreaElement)) {
        const button = defaultButton(form);
        if (button) realClick(button);
        else form.requestSubmit();
    }
    keyEvent(el, 'keyup', 'Enter');
}

// Replaces an editor's text the way typing does: editors such as Lexical, ProseMirror or Draft keep their own copy
// of the text and undo changes made straight to the page.
async function typeInEditor(el, text) {
    getSelection().selectAllChildren(el);
    await new Promise(done => setTimeout(done, 50));
    const typed = new InputEvent('beforeinput', {bubbles: true, cancelable: true, composed: true, inputType: 'insertText', data: text});
    if (!el.dispatchEvent(typed)) return;
    // React editors such as Draft.js read the selection on a key event, and break when the page changes under them.
    keyEvent(el, 'keyup', 'Shift');
    if (text) {
        const clipboardData = new DataTransfer();
        clipboardData.setData('text/plain', text);
        if (!el.dispatchEvent(new ClipboardEvent('paste', {bubbles: true, cancelable: true, composed: true, clipboardData}))) return;
    } else if (!keyEvent(el, 'keydown', 'Backspace')) {
        return;
    }
    if (text ? document.execCommand('insertText', false, text) : document.execCommand('delete')) return;
    el.textContent = text;
    el.dispatchEvent(new InputEvent('input', {bubbles: true, composed: true, inputType: 'insertText', data: text}));
}

async function typeInto({ref, text, submit}) {
    const el = elementFor(ref);
    const line = describe(el);
    const textField = (el instanceof HTMLInputElement && ['textbox', 'searchbox', 'password', 'date', 'datetime-local', 'month', 'week', 'time', 'range', 'color'].includes(kindOf(el))) ||
        el instanceof HTMLTextAreaElement;
    if (el instanceof HTMLSelectElement) throw Error(line + ' is a select. Use browser_select.');
    if (!textField && !el.isContentEditable) throw Error(line + ' is not a text field.');
    if (el.disabled || el.readOnly) throw Error(line + ' cannot be edited.');
    if (submit && el.form) {
        const reason = formSubmitReason(el.form);
        if (reason) return {refused: reason, line, button: defaultButton(el.form) ? describe(defaultButton(el.form)) : null};
    }
    pointerAt(el);
    el.focus({preventScroll: true});
    if (textField) {
        setValue(el, String(text));
    } else {
        await typeInEditor(el, String(text));
    }
    if (submit) submitWithEnter(el);
    return {line: el.isConnected ? describe(el) : line};
}

function choose({ref, value}) {
    const el = elementFor(ref);
    const line = describe(el);
    if (!(el instanceof HTMLSelectElement)) throw Error(line + ' is not a select. Click it to open it, then click the option.');
    if (el.disabled) throw Error(line + ' is disabled.');
    const wanted = clean(value).toLowerCase();
    const options = [...el.options];
    const option = options.find(o => o.value === String(value)) ||
        options.find(o => clean(o.text).toLowerCase() === wanted) ||
        options.find(o => clean(o.text).toLowerCase().includes(wanted));
    if (!option) throw Error('No option "' + value + '" in ' + line);
    if (option.disabled) throw Error('The option "' + clean(option.text) + '" is disabled.');
    pointerAt(el);
    el.focus({preventScroll: true});
    option.selected = true;
    el.dispatchEvent(new Event('input', {bubbles: true}));
    el.dispatchEvent(new Event('change', {bubbles: true}));
    return {line: describe(el)};
}

const KEYS = {enter: 'Enter', tab: 'Tab', escape: 'Escape', esc: 'Escape', space: ' ', backspace: 'Backspace', delete: 'Delete',
    arrowup: 'ArrowUp', arrowdown: 'ArrowDown', arrowleft: 'ArrowLeft', arrowright: 'ArrowRight', up: 'ArrowUp', down: 'ArrowDown',
    left: 'ArrowLeft', right: 'ArrowRight', pageup: 'PageUp', pagedown: 'PageDown', home: 'Home', end: 'End'};

function focusables() {
    return [...document.querySelectorAll('a[href],button,input,select,textarea,[tabindex],[contenteditable=""],[contenteditable=true]')]
        .filter(el => el.tabIndex >= 0 && !el.disabled && !(el instanceof HTMLInputElement && el.type === 'hidden') && shown(el));
}

function press({key}) {
    const parts = String(key).split('+').map(p => p.trim()).filter(Boolean);
    const named = parts.pop() || '';
    const modifiers = {};
    for (const part of parts) {
        const modifier = {shift: 'shiftKey', ctrl: 'ctrlKey', control: 'ctrlKey', alt: 'altKey', meta: 'metaKey', cmd: 'metaKey'}[part.toLowerCase()];
        if (!modifier) throw Error('Unknown key "' + key + '".');
        modifiers[modifier] = true;
    }
    const name = KEYS[named.toLowerCase()] || (named.length === 1 ? named : null);
    if (!name) throw Error('Unknown key "' + key + '". Use Enter, Tab, Escape, Space, Backspace, arrows, PageUp, PageDown, Home, End or one character.');
    const active = focusedElement();
    const el = active && active !== document.documentElement ? active : document.body;
    const plain = !modifiers.ctrlKey && !modifiers.altKey && !modifiers.metaKey;
    if (name === 'Enter' && plain) {
        const form = el.form || el.closest?.('form');
        const target = el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement ? (form && formSubmitReason(form)) : sensitiveReason(el);
        if (el !== document.body && target) return {refused: target, line: describe(el)};
        if (el instanceof HTMLInputElement && form) {
            submitWithEnter(el);
            return {focused: null};
        }
    }
    const proceed = keyEvent(el, 'keydown', name, modifiers);
    if (proceed && name.length === 1 && plain) keyEvent(el, 'keypress', name, modifiers);
    if (proceed && plain) {
        const scrolling = el === document.body || !(isField(el) || el.isContentEditable);
        if (name === 'Tab') {
            const order = focusables();
            const at = order.indexOf(el);
            const next = order[(at + (modifiers.shiftKey ? -1 : 1) + order.length) % order.length];
            next?.focus();
        } else if (name === 'Enter' && el !== document.body && (el instanceof HTMLButtonElement || el instanceof HTMLAnchorElement || kindOf(el) === 'button' || kindOf(el) === 'link')) {
            realClick(el);
        } else if (name === ' ' && el instanceof HTMLInputElement && ['checkbox', 'radio'].includes(el.type)) {
            realClick(el);
        } else if (el instanceof HTMLSelectElement && (name === 'ArrowDown' || name === 'ArrowUp')) {
            const index = Math.min(el.options.length - 1, Math.max(0, el.selectedIndex + (name === 'ArrowDown' ? 1 : -1)));
            if (index !== el.selectedIndex) {
                el.selectedIndex = index;
                el.dispatchEvent(new Event('input', {bubbles: true}));
                el.dispatchEvent(new Event('change', {bubbles: true}));
            }
        } else if (scrolling) {
            const page = innerHeight * 0.8;
            const by = {PageDown: page, ' ': page, PageUp: -page, ArrowDown: 40, ArrowUp: -40}[name];
            if (by) scrollBy(0, by);
            if (name === 'Home') scrollTo(0, 0);
            if (name === 'End') scrollTo(0, document.documentElement.scrollHeight);
        }
    }
    const now = focusedElement();
    keyEvent(now || el, 'keyup', name, modifiers);
    return {focused: now && now !== document.body ? describe(now) : null};
}

function scrollable(el) {
    const style = getComputedStyle(el);
    return (el.scrollHeight > el.clientHeight && /auto|scroll/.test(style.overflowY)) ||
        (el.scrollWidth > el.clientWidth && /auto|scroll/.test(style.overflowX));
}

function scroll({direction, ref}) {
    const where = String(direction || 'down').toLowerCase();
    if (!['up', 'down', 'left', 'right', 'top', 'bottom'].includes(where)) throw Error('Scroll up, down, left, right, top or bottom.');
    let box = null;
    if (ref) {
        box = elementFor(ref);
        if (!scrollable(box)) {
            box.scrollIntoView({block: 'center', behavior: 'instant'});
            return {position: 'Scrolled ' + describe(box) + ' into view.'};
        }
    }
    const target = box || document.scrollingElement || document.documentElement;
    const height = box ? box.clientHeight : innerHeight;
    const width = box ? box.clientWidth : innerWidth;
    const delta = {up: [0, -0.8 * height], down: [0, 0.8 * height], left: [-0.8 * width, 0], right: [0.8 * width, 0]}[where];
    if (delta) target.scrollBy({left: delta[0], top: delta[1], behavior: 'instant'});
    if (where === 'top') target.scrollTo({top: 0, behavior: 'instant'});
    if (where === 'bottom') target.scrollTo({top: target.scrollHeight, behavior: 'instant'});
    const top = Math.round(target.scrollTop), most = Math.max(0, target.scrollHeight - target.clientHeight);
    return {position: (box ? 'Scrolled ' + describe(box) : 'Scrolled the page') + ' ' + where + '. Now at ' + top + ' of ' + most + ' px.'};
}

const LOOPBACK = ['127.0.0.1', 'localhost', '[::1]'];

// Saved logins and one-time codes are only ever typed into a page of the website they were saved
// for, over HTTPS or a loopback address.
function checkSite(site) {
    site = site.toLowerCase().replace(/^www\./, '');
    const host = location.hostname.toLowerCase();
    if (!(host === site || host.endsWith('.' + site))) throw Error('This page is not on the website the login was saved for.');
    if (location.protocol !== 'https:' && !(location.protocol === 'http:' && LOOPBACK.includes(host)))
        throw Error('This page is not secure (HTTPS), so the saved login was not filled.');
}

const usable = el => shown(el) && !el.disabled && !el.readOnly;
const CODE_LABEL = /one[- ]?time|\botp\b|2fa|two[- ]?(factor|step)|verification|security code|authenticat|\bcode\b/i;
const CODE_NAME = /otp|2fa|one-?time|mfa/i;

// The visible one-time-code field, or its single-digit boxes in order.
function codeFields() {
    const inputs = [...document.querySelectorAll('input')].filter(el => usable(el) && ['text', 'tel', 'number'].includes(el.type));
    const labelled = el => CODE_LABEL.test([el.name, el.id, el.getAttribute('placeholder'), nameOf(el)].join(' '));
    const numeric = el => ['numeric', 'decimal'].includes((el.getAttribute('inputmode') || '').toLowerCase()) || ['tel', 'number'].includes(el.type);
    const field = inputs.find(el => /one-time-code/i.test(el.getAttribute('autocomplete') || '')) ||
        inputs.find(el => numeric(el) && labelled(el)) ||
        inputs.find(el => CODE_NAME.test([el.name, el.id].join(' ')));
    if (!field) return [];
    if (field.maxLength === 1) {
        const scope = field.form || field.parentElement?.parentElement || document;
        const boxes = [...scope.querySelectorAll('input')].filter(el => usable(el) && el.maxLength === 1 && ['text', 'tel', 'number'].includes(el.type));
        if (boxes.length >= 4) return boxes;
    }
    return [field];
}

function continueButton(fields, pattern) {
    const forms = fields.map(el => el?.form).filter(Boolean);
    for (const form of forms) {
        const button = defaultButton(form);
        if (button) return button;
    }
    const scope = forms[0] || document;
    return [...scope.querySelectorAll('button,input[type=submit],[role=button]')].filter(shown).find(el => pattern.test(nameOf(el))) || null;
}

function fillLogin(login) {
    checkSite(login.site);
    const codes = codeFields();
    const password = [...document.querySelectorAll('input[type=password]')].find(usable);
    const scope = password?.form || document;
    const candidates = [...scope.querySelectorAll('input')].filter(el => usable(el) && ['text', 'email', 'tel', ''].includes(el.getAttribute('type') ?? '') && el.type !== 'password' && !codes.includes(el));
    const user = candidates.find(el => /username|email/i.test(el.autocomplete || '')) ||
        candidates.find(el => el.type === 'email' || /user|email|login|account|identifier/i.test([el.name, el.id, nameOf(el)].join(' '))) ||
        (password ? candidates.find(el => el.compareDocumentPosition(password) & Node.DOCUMENT_POSITION_FOLLOWING) : null);
    if (!password && !user) {
        if (codes.length) return {user: false, password: false, otp: true, submit: null};
        throw Error('There are no sign-in fields on this page.');
    }
    if (user) setValue(user, login.user);
    if (password) setValue(password, login.password);
    const submit = continueButton([password, user], /sign in|log in|login|next|continue/i);
    return {user: !!user, password: !!password, otp: codeFields().length > 0, submit: submit ? describe(submit) : null};
}

function fillSignUp(login) {
    checkSite(login.site);
    const passwords = [...document.querySelectorAll('input[type=password]')].filter(usable);
    if (!passwords.length) throw Error('There is no password field on this page. Open the sign-up form first.');
    const scope = passwords[0].form || document;
    const candidates = [...scope.querySelectorAll('input')].filter(el => usable(el) && ['text', 'email', 'tel', ''].includes(el.getAttribute('type') ?? '') && el.type !== 'password');
    const user = candidates.find(el => /username|email/i.test(el.autocomplete || '')) ||
        candidates.find(el => el.type === 'email' || /email|user|login|account/i.test([el.name, el.id, nameOf(el)].join(' ')));
    if (user && !user.value.trim()) setValue(user, login.user);
    passwords.forEach(el => setValue(el, login.password));
    const submit = continueButton(passwords, /sign up|create|register|join|continue|next|submit/i);
    return {user: !!user, passwords: passwords.length, submit: submit ? describe(submit) : null};
}

function fillCode({site, code}) {
    checkSite(site);
    const fields = codeFields();
    if (!fields.length) throw Error('There is no one-time code field on this page.');
    if (fields.length > 1) fields.forEach((el, i) => setValue(el, code[i] ?? ''));
    else setValue(fields[0], code);
    const submit = continueButton(fields, /verify|continue|next|sign in|log in|submit|confirm/i);
    return {filled: true, submit: submit ? describe(submit) : null};
}

function pageState() {
    return {title: document.title, url: location.href, ready: document.readyState};
}

function attention() {
    if (awaitsApproval()) return 'approval';
    if (humanCheck()) return 'captcha';
    if (signInWall()) return 'sign_in';
    return null;
}

// Whether a page that its scripts fill in has little to show yet.
function stillFilling() {
    return document.scripts.length > 0 && performance.now() < 3000 && readable(document.body || document.documentElement).length < 200;
}

const TOOLS = {
    filling: () => ({filling: stillFilling()}),
    snapshot: () => ({lines: outline()}),
    read: ({ref}) => ({text: readable(ref ? elementFor(ref) : document.body || document.documentElement).slice(0, 400000)}),
    find: ({text}) => find(text),
    click,
    type: typeInto,
    select: choose,
    press,
    scroll,
    sign_in: fillLogin,
    sign_up: fillSignUp,
    code_field: () => ({otp: codeFields().length > 0}),
    fill_code: fillCode,
    list_jobs: () => ({jobs: listJobs(location.origin)}),
    state: () => ({}),
};

function silasTool(name, args) {
    const answer = reply => {
        let flagged = null;
        try { flagged = attention(); } catch { /* a page without a body */ }
        return {...reply, page: pageState(), attention: flagged};
    };
    const failed = error => answer({error: String(error?.message || error)});
    try {
        const reply = TOOLS[name](args || {});
        return typeof reply?.then === 'function' ? reply.then(answer).catch(failed) : answer(reply);
    } catch (error) {
        return failed(error);
    }
}
