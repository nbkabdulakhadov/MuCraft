'use strict';
// The objects that scripts of web pages know: windows, events, elements and
// what else browsers have. `$` has what the program itself does.
const G = globalThis;
const define = Object.defineProperty;
const hide = (o, all) => { for (const k of Reflect.ownKeys(all)) { const d = Object.getOwnPropertyDescriptor(all, k); d.enumerable = false; define(o, k, d); } return o; };
const own = new WeakMap();
const data = o => { let d = own.get(o); if (!d) own.set(o, d = {}); return d; };
const noop = () => {};

// --- Failures
const CODES = { IndexSizeError: 1, HierarchyRequestError: 3, WrongDocumentError: 4, InvalidCharacterError: 5, NoModificationAllowedError: 7, NotFoundError: 8, NotSupportedError: 9, InvalidStateError: 11, SyntaxError: 12, InvalidModificationError: 13, NamespaceError: 14, InvalidAccessError: 15, SecurityError: 18, NetworkError: 19, AbortError: 20, URLMismatchError: 21, QuotaExceededError: 22, TimeoutError: 23, InvalidNodeTypeError: 24, DataCloneError: 25 };
class DOMException extends Error {
  constructor(message = '', name = 'Error') { super(message); define(this, 'name', { value: String(name), configurable: true, writable: true }); }
  get code() { return CODES[this.name] || 0; }
}
for (const k in CODES) { const n = k.replace(/Error$/, '').replace(/[A-Z]/g, c => '_' + c).slice(1).toUpperCase() + '_ERR'; DOMException[n] = DOMException.prototype[n] = CODES[k]; }

// --- Events
class Event {
  constructor(type, o = {}) {
    if (arguments.length < 1) throw new TypeError("Failed to construct 'Event': 1 argument required, but only 0 present.");
    o ??= {};
    this.type = String(type); this.bubbles = !!o.bubbles; this.cancelable = !!o.cancelable; this.composed = !!o.composed;
    this.target = null; this.currentTarget = null; this.srcElement = null; this.eventPhase = 0; this.defaultPrevented = false;
    this.timeStamp = $.now(); this.isTrusted = false; this._stop = 0; this._path = [];
  }
  preventDefault() { if (this.cancelable && !this._passive) this.defaultPrevented = true; }
  stopPropagation() { this._stop = Math.max(this._stop, 1); }
  stopImmediatePropagation() { this._stop = 2; }
  composedPath() { return this._path.map(p => p[0]); }
  initEvent(type, b, c) { this.type = String(type); this.bubbles = !!b; this.cancelable = !!c; }
  get returnValue() { return !this.defaultPrevented; }
  set returnValue(v) { if (!v) this.preventDefault(); }
  get cancelBubble() { return this._stop > 0; }
  set cancelBubble(v) { if (v) this.stopPropagation(); }
}
for (const [k, v] of [['NONE', 0], ['CAPTURING_PHASE', 1], ['AT_TARGET', 2], ['BUBBLING_PHASE', 3]]) Event[k] = Event.prototype[k] = v;
const kinds = {};
const event = (name, base, fields) => {
  const f = Object.entries(fields);
  const c = { [name]: class extends base { constructor(type, o = {}) { super(type, o); o ??= {}; for (const [k, v] of f) this[k] = o[k] !== undefined ? o[k] : v; } } }[name];
  return kinds[name] = c;
};
const UIEvent = event('UIEvent', Event, { detail: 0, view: null, which: 0 });
const mouse = { screenX: 0, screenY: 0, clientX: 0, clientY: 0, pageX: 0, pageY: 0, offsetX: 0, offsetY: 0, x: 0, y: 0, movementX: 0, movementY: 0, ctrlKey: false, shiftKey: false, altKey: false, metaKey: false, button: 0, buttons: 0, relatedTarget: null };
const MouseEvent = event('MouseEvent', UIEvent, mouse);
MouseEvent.prototype.getModifierState = () => false;
event('PointerEvent', MouseEvent, { pointerId: 0, width: 1, height: 1, pressure: 0, tangentialPressure: 0, tiltX: 0, tiltY: 0, twist: 0, pointerType: '', isPrimary: false });
event('WheelEvent', MouseEvent, { deltaX: 0, deltaY: 0, deltaZ: 0, deltaMode: 0 });
event('DragEvent', MouseEvent, { dataTransfer: null });
event('KeyboardEvent', UIEvent, { key: '', code: '', location: 0, ctrlKey: false, shiftKey: false, altKey: false, metaKey: false, repeat: false, isComposing: false, charCode: 0, keyCode: 0 });
event('FocusEvent', UIEvent, { relatedTarget: null });
event('InputEvent', UIEvent, { data: null, inputType: '', isComposing: false });
event('CompositionEvent', UIEvent, { data: '' });
event('TouchEvent', UIEvent, { touches: [], targetTouches: [], changedTouches: [] });
const CustomEvent = event('CustomEvent', Event, { detail: null });
CustomEvent.prototype.initCustomEvent = function (t, b, c, d) { this.initEvent(t, b, c); this.detail = d; };
UIEvent.prototype.initUIEvent = MouseEvent.prototype.initMouseEvent = function (t, b, c) { this.initEvent(t, b, c); };
const MessageEvent = event('MessageEvent', Event, { data: null, origin: '', lastEventId: '', source: null, ports: [] });
const ErrorEvent = event('ErrorEvent', Event, { message: '', filename: '', lineno: 0, colno: 0, error: null });
const PromiseRejectionEvent = event('PromiseRejectionEvent', Event, { promise: null, reason: undefined });
const ProgressEvent = event('ProgressEvent', Event, { lengthComputable: false, loaded: 0, total: 0 });
event('HashChangeEvent', Event, { oldURL: '', newURL: '' });
event('PopStateEvent', Event, { state: null });
event('StorageEvent', Event, { key: null, oldValue: null, newValue: null, url: '', storageArea: null });
event('AnimationEvent', Event, { animationName: '', elapsedTime: 0, pseudoElement: '' });
event('TransitionEvent', Event, { propertyName: '', elapsedTime: 0, pseudoElement: '' });
event('SubmitEvent', Event, { submitter: null });
event('PageTransitionEvent', Event, { persisted: false });
event('BeforeUnloadEvent', Event, {});
event('CloseEvent', Event, { code: 0, reason: '', wasClean: false });
event('ToggleEvent', Event, { oldState: '', newState: '' });
event('ClipboardEvent', Event, { clipboardData: null });
event('MediaQueryListEvent', Event, { media: '', matches: false });

const L = Symbol('listeners');
const handler = (el, type) => {
  const on = el[L]?.on;
  if (on && type in on) return on[type];
  if (!(el instanceof Element)) return null;
  const code = el.getAttribute('on' + type);
  if (code == null) return null;
  const known = data(el).handlers ??= {};
  if (known[type]?.[0] !== code) {
    let f = null;
    try { f = new Function('event', `with (document) { with (this) { ${code}\n} }`); } catch (e) { uncaught(e); }
    known[type] = [code, f];
  }
  return known[type][1];
};
const run = (el, ev, capture) => {
  ev.currentTarget = el;
  const call = (f, self) => { try { return typeof f == 'function' ? f.call(self, ev) : f?.handleEvent?.(ev); } catch (e) { uncaught(e); } };
  if (!capture) {
    const h = el === G && document.body && !(el[L]?.on && ev.type in el[L].on) && ['load', 'error', 'resize', 'scroll', 'hashchange', 'beforeprint', 'afterprint'].includes(ev.type) ? handler(document.body, ev.type) : el === document.body && ev.type == 'load' ? null : handler(el, ev.type);
    if (h) {
      const r = el === G && ev.type == 'error' && ev instanceof ErrorEvent ? (() => { try { return h.call(el, ev.message, ev.filename, ev.lineno, ev.colno, ev.error) ? false : undefined; } catch (e) { return undefined; } })() : call(h, el);
      if (r === false) ev.preventDefault();
    }
  }
  const all = el[L]?.[ev.type];
  if (!all) return;
  for (const l of all.slice()) {
    if (ev._stop > 1) break;
    if (l.capture !== capture || l.gone) continue;
    if (l.once) el.removeEventListener(ev.type, l.f, l.capture);
    ev._passive = l.passive;
    call(l.f, el);
    ev._passive = false;
  }
};
class EventTarget {
  constructor() {}
  addEventListener(type, f, o) {
    if (f == null) return;
    const self = this ?? G, capture = typeof o == 'object' && o ? !!o.capture : !!o;
    type = String(type);
    let all = self[L];
    if (!all) define(self, L, { value: all = Object.create(null) });
    const l = all[type] ??= [];
    if (l.some(x => x.f === f && x.capture === capture)) return;
    if (o?.signal) { if (o.signal.aborted) return; o.signal.addEventListener('abort', () => self.removeEventListener(type, f, capture), { once: true }); }
    l.push({ f, capture, once: !!o?.once, passive: !!o?.passive });
  }
  removeEventListener(type, f, o) {
    const self = this ?? G, capture = typeof o == 'object' && o ? !!o.capture : !!o, l = self[L]?.[type];
    const i = l ? l.findIndex(x => x.f === f && x.capture === capture) : -1;
    if (i >= 0) { l[i].gone = true; self[L][type] = l.filter((_, k) => k !== i); }
  }
  dispatchEvent(ev) {
    const self = this ?? G;
    if (!(ev instanceof Event)) throw new TypeError("Failed to execute 'dispatchEvent' on 'EventTarget': parameter 1 is not of type 'Event'.");
    if (ev._busy) throw new DOMException("Failed to execute 'dispatchEvent' on 'EventTarget': The event is already being dispatched.", 'InvalidStateError');
    ev._busy = true; ev._stop = 0;
    const path = [];
    let target = self;
    for (let n = self; n; ) {
      path.push([n, target]);
      if (n === document) n = ev.type == 'load' ? null : G;
      else if (n instanceof ShadowRoot) { if (!ev.composed) break; n = n.host; target = n; }
      else if (n instanceof Node) n = n.parentNode ?? null;
      else n = null;
    }
    ev._path = path; ev.target = ev.srcElement = self;
    for (let i = path.length - 1; i >= 0 && !ev._stop; i--) { ev.eventPhase = i ? 1 : 2; ev.target = path[i][1]; run(path[i][0], ev, true); }
    for (let i = 0; i < path.length && !ev._stop; i++) { if (i && !ev.bubbles && path[i][1] === path[i - 1][1]) continue; ev.eventPhase = i ? 3 : 2; ev.target = path[i][1]; run(path[i][0], ev, false); }
    ev.eventPhase = 0; ev.currentTarget = null; ev._busy = false; ev.target = target;
    return !ev.defaultPrevented;
  }
}
const fire = (el, type, o, K = Event) => el.dispatchEvent(new K(type, o));
const uncaught = e => {
  let line = 0, file = '';
  const m = e && typeof e == 'object' && /\(?([^()\s]*):(\d+)\)?/.exec(String(e.stack).split('\n    at ')[1] ?? '');
  if (m) [, file, line] = [0, m[1], +m[2]];
  const ev = new ErrorEvent('error', { cancelable: true, message: 'Uncaught ' + (e instanceof Error ? e : String(e)), filename: file, lineno: line, error: e });
  if (busyError) return $.failed(e);
  busyError = true;
  try { if (G.dispatchEvent(ev)) $.failed(e); } finally { busyError = false; }
};
let busyError = false;
const handlers = (o, names) => {
  for (const n of names.split(' ')) define(o, 'on' + n, {
    configurable: true, enumerable: true,
    get() { return handler(this ?? G, n) ?? null; },
    set(f) { const s = this ?? G; if (!s[L]) define(s, L, { value: Object.create(null) }); (s[L].on ??= Object.create(null))[n] = typeof f == 'function' || f && typeof f == 'object' ? f : null; },
  });
};
const EVENTS = 'abort blur cancel canplay canplaythrough change click close contextmenu cuechange dblclick drag dragend dragenter dragleave dragover dragstart drop durationchange emptied ended error focus formdata input invalid keydown keypress keyup load loadeddata loadedmetadata loadstart mousedown mouseenter mouseleave mousemove mouseout mouseover mouseup mousewheel pause play playing progress ratechange reset resize scroll scrollend securitypolicyviolation seeked seeking select selectionchange selectstart slotchange stalled submit suspend timeupdate toggle volumechange waiting wheel auxclick gotpointercapture lostpointercapture pointerdown pointermove pointerup pointercancel pointerover pointerout pointerenter pointerleave touchstart touchend touchmove touchcancel transitionrun transitionstart transitionend transitioncancel animationstart animationiteration animationend animationcancel';

class AbortSignal extends EventTarget {
  aborted = false; reason = undefined;
  throwIfAborted() { if (this.aborted) throw this.reason; }
  static abort(r) { const c = new AbortController(); c.abort(r); return c.signal; }
  static timeout(ms) { const c = new AbortController(); G.setTimeout(() => c.abort(new DOMException('signal timed out', 'TimeoutError')), ms); return c.signal; }
  static any(l) { const c = new AbortController(); for (const s of l) { if (s.aborted) c.abort(s.reason); else s.addEventListener('abort', () => c.abort(s.reason)); } return c.signal; }
}
handlers(AbortSignal.prototype, 'abort');
class AbortController {
  signal = new AbortSignal();
  abort(r) { const s = this.signal; if (s.aborted) return; s.aborted = true; s.reason = r === undefined ? new DOMException('signal is aborted without reason', 'AbortError') : r; fire(s, 'abort'); }
}

// --- Nodes
class Node extends EventTarget {
  constructor() { super(); }
  get baseURI() { return document.baseURI; }
  toString() { return `[object ${this[Symbol.toStringTag]}]`; }
  lookupNamespaceURI() { return null; }
  isDefaultNamespace() { return true; }
}
[['ELEMENT_NODE', 1], ['ATTRIBUTE_NODE', 2], ['TEXT_NODE', 3], ['CDATA_SECTION_NODE', 4], ['PROCESSING_INSTRUCTION_NODE', 7], ['COMMENT_NODE', 8], ['DOCUMENT_NODE', 9], ['DOCUMENT_TYPE_NODE', 10], ['DOCUMENT_FRAGMENT_NODE', 11], ['DOCUMENT_POSITION_DISCONNECTED', 1], ['DOCUMENT_POSITION_PRECEDING', 2], ['DOCUMENT_POSITION_FOLLOWING', 4], ['DOCUMENT_POSITION_CONTAINS', 8], ['DOCUMENT_POSITION_CONTAINED_BY', 16]].forEach(([k, v]) => { Node[k] = Node.prototype[k] = v; });

class NodeList {
  item(i) { return this[i] ?? null; }
}
for (const k of ['forEach', 'keys', 'values', 'entries', Symbol.iterator]) hide(NodeList.prototype, { [k]: Array.prototype[k] });
class HTMLCollection {
  item(i) { return this[i] ?? null; }
  namedItem(n) { return Array.from(this).find(e => e.id === n || e.getAttribute('name') === n) ?? null; }
}
hide(HTMLCollection.prototype, { [Symbol.iterator]: Array.prototype[Symbol.iterator] });

class CharacterData extends Node {
  substringData(a, n) { return this.data.substr(a, n); }
  appendData(s) { this.data += s; }
  insertData(i, s) { this.data = this.data.slice(0, i) + s + this.data.slice(i); }
  deleteData(i, n) { this.data = this.data.slice(0, i) + this.data.slice(i + n); }
  replaceData(i, n, s) { this.data = this.data.slice(0, i) + s + this.data.slice(i + n); }
}
class Text extends CharacterData {
  constructor(s = '') { return super(), $.text(String(s)); }
  splitText(i) { const t = $.text(this.data.slice(i)); this.data = this.data.slice(0, i); this.parentNode?.insertBefore(t, this.nextSibling); return t; }
  get wholeText() { let a = this, s = ''; while (a.previousSibling instanceof Text) a = a.previousSibling; for (; a instanceof Text; a = a.nextSibling) s += a.data; return s; }
  get assignedSlot() { return null; }
}
class Comment extends CharacterData { constructor(s = '') { return super(), $.make('comment', String(s)); } }
class DocumentType extends Node { get name() { return this.nodeName; } get publicId() { return ''; } get systemId() { return ''; } }
class DocumentFragment extends Node { constructor() { return super(), $.make('fragment', ''); } }
class ShadowRoot extends DocumentFragment {
  get host() { return $.host(this); }
  get mode() { return data(this).mode; }
  get activeElement() { return null; }
  get styleSheets() { return []; }
  get adoptedStyleSheets() { return data(this).sheets ?? []; }
  set adoptedStyleSheets(l) { const d = data(this); d.sheets = [...l]; d.el?.remove(); const s = $.create('style'); s.textContent = d.sheets.map(x => x.cssRules.map(r => r.cssText).join('\n')).join('\n'); d.el = s; this.append(s); }
}

// --- Attributes and their properties
class Attr { constructor(el, name) { this.ownerElement = el; this.name = this.nodeName = name; this.localName = name.split(':').pop(); this.specified = true; this.nodeType = 2; this.namespaceURI = null; this.prefix = null; } get value() { return this.ownerElement ? this.ownerElement.getAttribute(this.name) ?? '' : this._v ?? ''; } set value(v) { if (this.ownerElement) this.ownerElement.setAttribute(this.name, v); else this._v = String(v); } get nodeValue() { return this.value; } get textContent() { return this.value; } }
class NamedNodeMap { getNamedItem(n) { return this._el.getAttributeNode(n); } setNamedItem(a) { this._el.setAttribute(a.name, a.value); } removeNamedItem(n) { this._el.removeAttribute(n); } item(i) { return this[i] ?? null; } }
hide(NamedNodeMap.prototype, { [Symbol.iterator]: Array.prototype[Symbol.iterator] });
class DOMTokenList {
  constructor(el, name) { hide(this, { _el: el, _name: name }); }
  _l() { return [...new Set((this._el.getAttribute(this._name) ?? '').split(/[ \t\n\f\r]+/).filter(Boolean))]; }
  _s(l) { this._el.setAttribute(this._name, l.join(' ')); }
  get length() { return this._l().length; }
  get value() { return this._el.getAttribute(this._name) ?? ''; }
  set value(v) { this._el.setAttribute(this._name, v); }
  item(i) { return this._l()[i] ?? null; }
  contains(n) { return this._l().includes(String(n)); }
  _check(l) { for (const n of l) { if (n === '') throw new DOMException('The token provided must not be empty.', 'SyntaxError'); if (/\s/.test(n)) throw new DOMException(`The token provided ('${n}') contains HTML space characters, which are not valid in tokens.`, 'InvalidCharacterError'); } return l.map(String); }
  add(...n) { const l = this._l(), k = l.length; for (const x of this._check(n)) if (!l.includes(x)) l.push(x); if (l.length !== k || !this._el.hasAttribute(this._name)) this._s(l); }
  remove(...n) { this._check(n); const l = this._l(), m = l.filter(x => !n.includes(x)); if (m.length !== l.length) this._s(m); }
  toggle(n, on) { const has = this.contains(n); if (on === undefined ? has : !on) { this.remove(n); return false; } this.add(n); return true; }
  replace(a, b) { const l = this._l(), i = l.indexOf(a); if (i < 0) return false; l[i] = b; this._s([...new Set(l)]); return true; }
  supports() { return true; }
  forEach(f, s) { this._l().forEach((x, i) => f.call(s, x, i, this)); }
  keys() { return this._l().keys(); } values() { return this._l().values(); } entries() { return this._l().entries(); }
  [Symbol.iterator]() { return this._l()[Symbol.iterator](); }
  toString() { return this.value; }
}
const kebab = k => k === 'cssFloat' ? 'float' : k.startsWith('--') ? k : k.replace(/^(webkit|moz|ms)(?=[A-Z])/, '-$1').replace(/[A-Z]/g, c => '-' + c.toLowerCase());
const PROPERTIES = 'accentColor alignContent alignItems alignSelf alignmentBaseline all animation animationDelay animationDirection animationDuration animationFillMode animationIterationCount animationName animationPlayState animationTimingFunction appearance aspectRatio backdropFilter backfaceVisibility background backgroundAttachment backgroundBlendMode backgroundClip backgroundColor backgroundImage backgroundOrigin backgroundPosition backgroundPositionX backgroundPositionY backgroundRepeat backgroundSize baselineShift blockSize border borderBlock borderBlockEnd borderBlockStart borderBottom borderBottomColor borderBottomLeftRadius borderBottomRightRadius borderBottomStyle borderBottomWidth borderCollapse borderColor borderImage borderImageOutset borderImageRepeat borderImageSlice borderImageSource borderImageWidth borderInline borderInlineEnd borderInlineStart borderLeft borderLeftColor borderLeftStyle borderLeftWidth borderRadius borderRight borderRightColor borderRightStyle borderRightWidth borderSpacing borderStyle borderTop borderTopColor borderTopLeftRadius borderTopRightRadius borderTopStyle borderTopWidth borderWidth bottom boxDecorationBreak boxShadow boxSizing breakAfter breakBefore breakInside captionSide caretColor clear clip clipPath clipRule color colorAdjust colorInterpolation colorScheme columnCount columnFill columnGap columnRule columnRuleColor columnRuleStyle columnRuleWidth columnSpan columnWidth columns contain container containerType content contentVisibility counterIncrement counterReset counterSet cssFloat cursor cx cy direction display dominantBaseline emptyCells fill fillOpacity fillRule filter flex flexBasis flexDirection flexFlow flexGrow flexShrink flexWrap float floodColor floodOpacity font fontFamily fontFeatureSettings fontKerning fontSize fontSizeAdjust fontStretch fontStyle fontVariant fontVariantCaps fontVariantLigatures fontVariantNumeric fontVariationSettings fontWeight gap grid gridArea gridAutoColumns gridAutoFlow gridAutoRows gridColumn gridColumnEnd gridColumnGap gridColumnStart gridGap gridRow gridRowEnd gridRowGap gridRowStart gridTemplate gridTemplateAreas gridTemplateColumns gridTemplateRows height hyphens imageRendering inlineSize inset insetBlock insetBlockEnd insetBlockStart insetInline insetInlineEnd insetInlineStart isolation justifyContent justifyItems justifySelf left letterSpacing lightingColor lineBreak lineHeight listStyle listStyleImage listStylePosition listStyleType margin marginBlock marginBlockEnd marginBlockStart marginBottom marginInline marginInlineEnd marginInlineStart marginLeft marginRight marginTop marker markerEnd markerMid markerStart mask maskImage maskPosition maskRepeat maskSize maskType maxBlockSize maxHeight maxInlineSize maxWidth minBlockSize minHeight minInlineSize minWidth mixBlendMode objectFit objectPosition offset offsetPath opacity order orphans outline outlineColor outlineOffset outlineStyle outlineWidth overflow overflowAnchor overflowWrap overflowX overflowY overscrollBehavior padding paddingBlock paddingBlockEnd paddingBlockStart paddingBottom paddingInline paddingInlineEnd paddingInlineStart paddingLeft paddingRight paddingTop page pageBreakAfter pageBreakBefore pageBreakInside paintOrder perspective perspectiveOrigin placeContent placeItems placeSelf pointerEvents position printColorAdjust quotes r resize right rotate rowGap rx ry scale scrollBehavior scrollMargin scrollPadding scrollSnapAlign scrollSnapType scrollbarColor scrollbarGutter scrollbarWidth shapeImageThreshold shapeMargin shapeOutside shapeRendering stopColor stopOpacity stroke strokeDasharray strokeDashoffset strokeLinecap strokeLinejoin strokeMiterlimit strokeOpacity strokeWidth tabSize tableLayout textAlign textAlignLast textAnchor textDecoration textDecorationColor textDecorationLine textDecorationSkipInk textDecorationStyle textDecorationThickness textEmphasis textIndent textJustify textOrientation textOverflow textRendering textShadow textTransform textUnderlineOffset textUnderlinePosition textWrap top touchAction transform transformBox transformOrigin transformStyle transition transitionDelay transitionDuration transitionProperty transitionTimingFunction translate unicodeBidi userSelect vectorEffect verticalAlign visibility whiteSpace widows width willChange wordBreak wordSpacing wordWrap writingMode x y zIndex zoom webkitAppearance webkitBoxOrient webkitBoxShadow webkitClipPath webkitFontSmoothing webkitLineClamp webkitMask webkitMaskImage webkitPrintColorAdjust webkitTextFillColor webkitTextSizeAdjust webkitTextStroke webkitTextStrokeColor webkitTextStrokeWidth webkitTransform webkitTransformOrigin webkitTransition webkitUserSelect webkitTapHighlightColor webkitOverflowScrolling webkitBackgroundClip webkitAnimation'.split(' ');
class CSSStyleDeclaration {
  getPropertyValue(n) { n = String(n); return this._el ? this._computed ? $.computed(this._el, n.startsWith('--') ? n : n.toLowerCase()) : $.styleGet(this._el, n.startsWith('--') ? n : n.toLowerCase()) : ''; }
  getPropertyPriority(n) { return this._computed ? '' : $.styleGet(this._el, n, true); }
  setProperty(n, v, p) { if (!this._computed) $.styleSet(this._el, String(n).startsWith('--') ? n : String(n).toLowerCase(), v, p ?? ''); }
  removeProperty(n) { const v = this.getPropertyValue(n); if (!this._computed) $.styleSet(this._el, n, ''); return v; }
  get cssText() { return this._computed ? '' : this._el.getAttribute('style') ?? ''; }
  set cssText(v) { if (!this._computed) this._el.setAttribute('style', v); }
  get length() { return this._computed ? PROPERTIES.length : $.styleNames(this._el).length; }
  item(i) { return (this._computed ? PROPERTIES.map(kebab) : $.styleNames(this._el))[i] ?? ''; }
  get parentRule() { return null; }
  *[Symbol.iterator]() { for (let i = 0; i < this.length; i++) yield this.item(i); }
}
for (const p of PROPERTIES) {
  const n = kebab(p), get = function () { return this._computed ? $.computed(this._el, n) : $.styleGet(this._el, n); }, set = function (v) { if (!this._computed) $.styleSet(this._el, n, v === null ? '' : v); };
  define(CSSStyleDeclaration.prototype, p, { get, set, configurable: true, enumerable: true });
  if (n !== p) define(CSSStyleDeclaration.prototype, n, { get, set, configurable: true, enumerable: false });
}
const styleOf = (el, computed) => { const s = Object.create(CSSStyleDeclaration.prototype); return hide(s, { _el: el, _computed: computed }); };

const reflect = (o, names, kind = 's') => {
  for (const pair of names.split(' ')) {
    const [prop, attr = prop.toLowerCase()] = pair.split(':');
    define(o, prop, {
      configurable: true, enumerable: true,
      get: { s() { return this.getAttribute(attr) ?? ''; }, b() { return this.hasAttribute(attr); }, n() { const v = parseInt(this.getAttribute(attr), 10); return isNaN(v) ? 0 : v; }, u() { const v = this.getAttribute(attr); return v == null ? '' : whole(v); } }[kind],
      set: kind == 'b' ? function (v) { if (v) this.setAttribute(attr, ''); else this.removeAttribute(attr); } : function (v) { this.setAttribute(attr, v); },
    });
  }
};
const rect = (x, y, w, h) => new DOMRect(x, y, w, h);
class DOMRectReadOnly {
  constructor(x = 0, y = 0, width = 0, height = 0) { this.x = x; this.y = y; this.width = width; this.height = height; }
  get left() { return Math.min(this.x, this.x + this.width); } get right() { return Math.max(this.x, this.x + this.width); }
  get top() { return Math.min(this.y, this.y + this.height); } get bottom() { return Math.max(this.y, this.y + this.height); }
  static fromRect(r = {}) { return new this(r.x, r.y, r.width, r.height); }
  toJSON() { const { x, y, width, height, top, right, bottom, left } = this; return { x, y, width, height, top, right, bottom, left }; }
}
class DOMRect extends DOMRectReadOnly {}
class DOMPoint {
  constructor(x = 0, y = 0, z = 0, w = 1) { Object.assign(this, { x, y, z, w }); }
  matrixTransform(m) { return new DOMPoint(m.a * this.x + m.c * this.y + m.e, m.b * this.x + m.d * this.y + m.f); }
  static fromPoint(p = {}) { return new DOMPoint(p.x, p.y, p.z, p.w); }
}
class DOMMatrix {
  constructor(v) { let l = [1, 0, 0, 1, 0, 0]; if (Array.isArray(v)) l = v.length == 16 ? [v[0], v[1], v[4], v[5], v[12], v[13]] : v; else if (typeof v == 'string' && v.startsWith('matrix(')) l = v.slice(7, -1).split(',').map(Number); [this.a, this.b, this.c, this.d, this.e, this.f] = l; }
  get m11() { return this.a; } get m12() { return this.b; } get m21() { return this.c; } get m22() { return this.d; } get m41() { return this.e; } get m42() { return this.f; }
  get is2D() { return true; } get isIdentity() { return this.a == 1 && !this.b && !this.c && this.d == 1 && !this.e && !this.f; }
  multiply(m) { return new DOMMatrix([this.a * m.a + this.c * m.b, this.b * m.a + this.d * m.b, this.a * m.c + this.c * m.d, this.b * m.c + this.d * m.d, this.a * m.e + this.c * m.f + this.e, this.b * m.e + this.d * m.f + this.f]); }
  translate(x = 0, y = 0) { return this.multiply(new DOMMatrix([1, 0, 0, 1, x, y])); }
  scale(x = 1, y = x) { return this.multiply(new DOMMatrix([x, 0, 0, y, 0, 0])); }
  scaleNonUniform(x, y) { return this.scale(x, y); }
  rotate(d = 0) { const r = d * Math.PI / 180, c = Math.cos(r), s = Math.sin(r); return this.multiply(new DOMMatrix([c, s, -s, c, 0, 0])); }
  inverse() { const { a, b, c, d, e, f } = this, k = a * d - b * c; return k ? new DOMMatrix([d / k, -b / k, -c / k, a / k, (c * f - d * e) / k, (b * e - a * f) / k]) : new DOMMatrix([NaN, NaN, NaN, NaN, NaN, NaN]); }
  transformPoint(p) { return DOMPoint.fromPoint(p).matrixTransform(this); }
  toString() { return `matrix(${this.a}, ${this.b}, ${this.c}, ${this.d}, ${this.e}, ${this.f})`; }
  static fromMatrix(m) { return new DOMMatrix([m.a, m.b, m.c, m.d, m.e, m.f]); }
}
for (const k of ['translate', 'scale', 'rotate', 'multiply']) DOMMatrix.prototype[k + 'Self'] = function (...a) { const m = this[k](...a); return Object.assign(this, { a: m.a, b: m.b, c: m.c, d: m.d, e: m.e, f: m.f }); };
DOMMatrix.prototype.invertSelf = function () { const m = this.inverse(); return Object.assign(this, { a: m.a, b: m.b, c: m.c, d: m.d, e: m.e, f: m.f }); };

const boxOf = el => $.box(el);
class Element extends Node {
  get id() { return this.getAttribute('id') ?? ''; } set id(v) { this.setAttribute('id', v); }
  get className() { return this.getAttribute('class') ?? ''; } set className(v) { this.setAttribute('class', v); }
  get slot() { return this.getAttribute('slot') ?? ''; } set slot(v) { this.setAttribute('slot', v); }
  get classList() { return data(this).classes ??= new DOMTokenList(this, 'class'); } set classList(v) { this.setAttribute('class', v); }
  get part() { return new DOMTokenList(this, 'part'); }
  get attributes() { const m = new NamedNodeMap(), l = this.getAttributeNames(); hide(m, { _el: this, length: l.length }); l.forEach((n, i) => { m[i] = new Attr(this, n); if (!(n in m)) hide(m, { [n]: m[i] }); }); return m; }
  getAttributeNode(n) { return this.hasAttribute(n) ? new Attr(this, String(n)) : null; }
  setAttributeNode(a) { const v = a.value; this.setAttribute(a.name, v); a.ownerElement = this; return null; }
  setAttributeNodeNS(a) { return this.setAttributeNode(a); }
  removeAttributeNode(a) { this.removeAttribute(a.name); return a; }
  toggleAttribute(n, on) { const has = this.hasAttribute(n); if (on === undefined ? has : !on) { this.removeAttribute(n); return false; } if (!has) this.setAttribute(n, ''); return true; }
  insertAdjacentElement(at, el) { const p = { beforebegin: [this.parentNode, this], afterbegin: [this, this.firstChild], beforeend: [this, null], afterend: [this.parentNode, this.nextSibling] }[at.toLowerCase()]; if (!p) throw new DOMException(`The value provided ('${at}') is not one of 'beforebegin', 'afterbegin', 'beforeend', or 'afterend'.`, 'SyntaxError'); p[0]?.insertBefore(el, p[1]); return el; }
  insertAdjacentText(at, s) { this.insertAdjacentElement(at, $.text(s)); }
  get shadowRoot() { const r = this.localName == 'template' ? null : $.inner(this); return r && r.mode != 'closed' ? r : null; }
  attachShadow(o = {}) { if ($.inner(this)) throw new DOMException("Failed to execute 'attachShadow' on 'Element': Shadow root cannot be created on a host which already hosts a shadow tree.", 'NotSupportedError'); const r = $.shadow(this); data(r).mode = o.mode ?? 'open'; return r; }
  get assignedSlot() { return null; }
  getBoundingClientRect() { const l = $.rects(this); if (!l.length) return rect(0, 0, 0, 0); let [x, y, w, h] = l[0]; let r = x + w, b = y + h; for (const q of l) { x = Math.min(x, q[0]); y = Math.min(y, q[1]); r = Math.max(r, q[0] + q[2]); b = Math.max(b, q[1] + q[3]); } return rect(x - scroll.x, y - scroll.y, r - x, b - y); }
  getClientRects() { return $.rects(this).map(q => rect(q[0] - scroll.x, q[1] - scroll.y, q[2], q[3])); }
  get clientWidth() { if (this === document.documentElement || this === document.body && $.quirks) return $.width; const b = boxOf(this); return b ? Math.round(b[2] - b[5] - b[7]) : 0; }
  get clientHeight() { if (this === document.documentElement || this === document.body && $.quirks) return $.height; const b = boxOf(this); return b ? Math.round(b[3] - b[4] - b[6]) : 0; }
  get clientTop() { return Math.round(boxOf(this)?.[4] ?? 0); }
  get clientLeft() { return Math.round(boxOf(this)?.[7] ?? 0); }
  get scrollWidth() { const b = boxOf(this); return b ? Math.max(this.clientWidth, Math.round(b[8] - b[7])) : 0; }
  get scrollHeight() { if (this === document.documentElement) return Math.max($.height, Math.round($.page())); const b = boxOf(this); return b ? Math.max(this.clientHeight, Math.round(b[9] - b[4])) : 0; }
  get scrollTop() { return this === document.documentElement ? scroll.y : data(this).top ?? 0; } set scrollTop(v) { if (this === document.documentElement) scroll.y = +v || 0; else data(this).top = Math.max(0, Math.min(+v || 0, this.scrollHeight - this.clientHeight)); }
  get scrollLeft() { return this === document.documentElement ? scroll.x : data(this).left ?? 0; } set scrollLeft(v) { data(this).left = +v || 0; }
  scrollTo(x, y) { if (typeof x == 'object') { y = x.top; x = x.left; } if (y !== undefined) this.scrollTop = y; if (x !== undefined) this.scrollLeft = x; }
  scroll(x, y) { this.scrollTo(x, y); }
  scrollBy(x, y) { if (typeof x == 'object') { y = x.top; x = x.left; } this.scrollTo(this.scrollLeft + (x || 0), this.scrollTop + (y || 0)); }
  scrollIntoView() {} setPointerCapture() {} releasePointerCapture() {} hasPointerCapture() { return false; } requestFullscreen() { return Promise.reject(new TypeError('Permissions check failed')); }
  animate(frames, o) {
    const last = Array.isArray(frames) ? frames.at(-1) : Object.fromEntries(Object.entries(frames ?? {}).map(([k, v]) => [k, Array.isArray(v) ? v.at(-1) : v]));
    const a = Object.assign(new EventTarget(), { playState: 'running', currentTime: 0, effect: null, cancel() { this.playState = 'idle'; }, pause() {}, play() {}, reverse() {}, finish() { done(); }, commitStyles() {}, persist() {}, onfinish: null });
    const ms = typeof o == 'number' ? o : (Number(o?.duration) || 0) + (o?.delay || 0);
    let settle; a.finished = new Promise(r => settle = r); a.ready = Promise.resolve(a);
    const done = () => { if (a.playState == 'finished') return; a.playState = 'finished'; if (o?.fill == 'forwards' || o?.fill == 'both') for (const k in last) if (!['offset', 'easing', 'composite'].includes(k)) this.style[k] = last[k]; settle(a); const e = new Event('finish'); a.onfinish?.(e); a.dispatchEvent(e); };
    if (o?.iterations !== Infinity) G.setTimeout(done, ms * (o?.iterations ?? 1));
    return a;
  }
  getAnimations() { return []; }
  checkVisibility() { return $.rects(this).length > 0; }
  computedStyleMap() { const s = G.getComputedStyle(this); return { get: n => ({ toString: () => s.getPropertyValue(n), value: parseFloat(s.getPropertyValue(n)) }) }; }
  setHTMLUnsafe(s) { this.innerHTML = s; }
}
reflect(Element.prototype, 'role ariaLabel:aria-label ariaHidden:aria-hidden ariaExpanded:aria-expanded');
const GLOBAL = {
  get style() { return data(this).style ??= styleOf(this, false); },
  set style(v) { this.setAttribute('style', v); },
  get dataset() {
    const el = this, name = k => 'data-' + String(k).replace(/[A-Z]/g, c => '-' + c.toLowerCase());
    return data(this).set ??= new Proxy({}, {
      get: (_, k) => typeof k == 'symbol' ? undefined : el.getAttribute(name(k)) ?? undefined,
      set: (_, k, v) => { el.setAttribute(name(k), v); return true; },
      has: (_, k) => typeof k != 'symbol' && el.hasAttribute(name(k)),
      deleteProperty: (_, k) => { el.removeAttribute(name(k)); return true; },
      ownKeys: () => el.getAttributeNames().filter(n => n.startsWith('data-')).map(n => n.slice(5).replace(/-([a-z])/g, (_, c) => c.toUpperCase())),
      getOwnPropertyDescriptor: (_, k) => typeof k != 'symbol' && el.hasAttribute(name(k)) ? { value: el.getAttribute(name(k)), enumerable: true, configurable: true, writable: true } : undefined,
    });
  },
  get tabIndex() { const v = parseInt(this.getAttribute('tabindex'), 10); return isNaN(v) ? /^(a|button|input|select|textarea|iframe|summary)$/.test(this.localName) ? 0 : -1 : v; },
  set tabIndex(v) { this.setAttribute('tabindex', v); },
  focus() { if (active === this) return; const old = active; if (old) { active = null; fire(old, 'blur', {}, kinds.FocusEvent); fire(old, 'focusout', { bubbles: true }, kinds.FocusEvent); } active = this; fire(this, 'focus', {}, kinds.FocusEvent); fire(this, 'focusin', { bubbles: true }, kinds.FocusEvent); },
  blur() { if (active !== this) return; active = null; fire(this, 'blur', {}, kinds.FocusEvent); fire(this, 'focusout', { bubbles: true }, kinds.FocusEvent); },
};
let active = null;
class HTMLElement extends Element {
  constructor() {
    super();
    const t = new.target;
    if (rising.length && rising.at(-1)) { const el = rising.at(-1); rising[rising.length - 1] = null; return el; }
    const name = names.get(t);
    if (!name) throw new TypeError('Illegal constructor');
    const el = $.create(name); lifted.add(el); $.done(el, true);
    Object.setPrototypeOf(el, t.prototype);
    return el;
  }
  get innerText() { return textOf(this); }
  set innerText(v) { this.textContent = ''; String(v).split(/\r\n|\r|\n/).forEach((s, i) => { if (i) this.append($.create('br')); if (s) this.append(s); }); }
  get outerText() { return this.innerText; }
  get hidden() { return this.hasAttribute('hidden'); } set hidden(v) { this.toggleAttribute('hidden', !!v); }
  get offsetParent() { if (!$.rects(this).length || this === document.body) return null; for (let e = this.parentElement; e; e = e.parentElement) if (e === document.body || $.computed(e, 'position') != 'static' || /^(td|th|table)$/.test(e.localName) && $.computed(this, 'position') == 'static') return e; return null; }
  get offsetWidth() { return Math.round(boxOf(this)?.[2] ?? 0); }
  get offsetHeight() { return Math.round(boxOf(this)?.[3] ?? 0); }
  _from(i) { const b = boxOf(this); if (!b) return 0; const p = this.offsetParent, q = p && p !== document.body ? boxOf(p) : null; return Math.round(b[i] - (q ? q[i] + q[i ? 4 : 7] : 0)); }
  get offsetLeft() { return this._from(0); }
  get offsetTop() { return this._from(1); }
  click() { if (this.disabled) return; const t = this.type; let old; if (this.localName == 'input' && (t == 'checkbox' || t == 'radio')) { old = this.checked; this.checked = t == 'radio' || !old; } const go = this.dispatchEvent(new kinds.PointerEvent('click', { bubbles: true, cancelable: true, composed: true, detail: 1 })); if (old !== undefined) { if (!go) this.checked = old; else if (old !== this.checked) { fire(this, 'input', { bubbles: true }); fire(this, 'change', { bubbles: true }); } } else if (go && this.localName == 'summary') this.parentElement?.toggleAttribute('open'); else if (go && this.localName == 'label' && this.control) this.control.click(); }
  attachInternals() { return { setFormValue: noop, setValidity: noop, checkValidity: () => true, reportValidity: () => true, states: new Set(), form: null, shadowRoot: this.shadowRoot }; }
  get isContentEditable() { return this.getAttribute('contenteditable') === 'true' || this.getAttribute('contenteditable') === ''; }
  get contentEditable() { return this.getAttribute('contenteditable') ?? 'inherit'; } set contentEditable(v) { this.setAttribute('contenteditable', v); }
  get draggable() { return this.getAttribute('draggable') == 'true'; } set draggable(v) { this.setAttribute('draggable', !!v); }
  get spellcheck() { return this.getAttribute('spellcheck') != 'false'; } set spellcheck(v) { this.setAttribute('spellcheck', !!v); }
  showPopover() { this.setAttribute('open', ''); } hidePopover() { this.removeAttribute('open'); }
}
hide(HTMLElement.prototype, GLOBAL);
reflect(HTMLElement.prototype, 'title lang dir accessKey nonce inputMode enterKeyHint popover'); reflect(HTMLElement.prototype, 'inert autofocus', 'b');
handlers(HTMLElement.prototype, EVENTS);
const textOf = el => {
  let out = '';
  const walk = n => {
    if (n.nodeType == 3) { out += n.data.replace(/[ \t\n\r]+/g, out.endsWith('\n') || out.endsWith(' ') || !out ? (m, i) => i ? ' ' : '' : ' '); return; }
    if (n.nodeType != 1 || /^(script|style|template|noscript)$/.test(n.localName)) return;
    if (n.localName == 'br') { out = out.trimEnd() + '\n'; return; }
    const d = n.isConnected ? $.computed(n, 'display') : /^(span|a|b|i|em|strong|small|code|label|sub|sup|u|s)$/.test(n.localName) ? 'inline' : 'block';
    if (d == 'none') return;
    const block = !/^inline|^table-cell|contents/.test(d), p = n.localName == 'p';
    if (block && out && !out.endsWith('\n')) out = out.replace(/ +$/, '') + '\n';
    if (p && out && !out.endsWith('\n\n')) out += '\n';
    for (const c of n.childNodes) walk(c);
    if (d == 'table-cell' && n.nextElementSibling) out += '\t';
    if (block && !out.endsWith('\n')) out = out.replace(/ +$/, '') + '\n';
    if (p) out += '\n';
  };
  if (/^(pre|textarea)$/.test(el.localName)) return el.textContent;
  for (const c of el.childNodes) walk(c);
  return out.replace(/^\n+|\s+$/g, '').replace(/\n{3,}/g, '\n\n');
};
const HTML = {}, make = (names, base = HTMLElement) => { for (const n of names.split(' ')) HTML[`HTML${n}Element`] = { [`HTML${n}Element`]: class extends base {} }[`HTML${n}Element`]; };
make('Anchor Area Base Quote Body BR Button TableCaption TableCol Data DataList Mod Details Dialog Div DList Embed FieldSet Form Heading Head HR Html IFrame Image Input Label Legend LI Link Map Menu Meta Meter Object OList OptGroup Option Output Paragraph Picture Pre Progress Script Select Slot Source Span Style Table TableSection TableCell Template TextArea Time Title TableRow Track UList Unknown Canvas Media Param');
make('Audio Video', HTML.HTMLMediaElement);
const on = (n, o) => hide(HTML[`HTML${n}Element`].prototype, o), re = (n, l, k) => reflect(HTML[`HTML${n}Element`].prototype, l, k);
// Addresses in links
for (const n of ['Anchor', 'Area']) {
  re(n, 'target rel download hreflang type name'); re(n, 'href', 'u');
  for (const k of ['protocol', 'host', 'hostname', 'port', 'pathname', 'search', 'hash', 'origin']) on(n, { get [k]() { try { return new URL(this.href)[k]; } catch { return ''; } }, set [k](v) { try { const u = new URL(this.href); u[k] = v; this.href = u.href; } catch {} } });
  on(n, { toString() { return this.href; }, get text() { return this.textContent; } });
}
re('Base', 'href', 'u'); re('Body', 'bgColor text background'); re('Button', 'name value formAction'); re('Button', 'disabled', 'b');
on('Button', { get type() { return this.getAttribute('type') ?? 'submit'; }, set type(v) { this.setAttribute('type', v); } });
re('Details', 'open', 'b'); re('Dialog', 'open', 'b'); on('Dialog', { show() { this.open = true; }, showModal() { this.open = true; }, close(v) { this.open = false; this.returnValue = v; fire(this, 'close'); } });
re('Div', 'align'); re('Paragraph', 'align'); re('IFrame', 'name srcdoc allow width height'); re('IFrame', 'src', 'u'); on('IFrame', { get contentWindow() { return null; }, get contentDocument() { return null; } });
re('Label', 'htmlFor:for'); on('Label', { get control() { return this.htmlFor ? document.getElementById(this.htmlFor) : this.querySelector('input,select,textarea,button'); } });
re('LI', 'value', 'n'); re('OList', 'start', 'n'); re('OList', 'type'); re('OList', 'reversed', 'b');
re('Link', 'rel media type as crossOrigin integrity hreflang'); re('Link', 'href', 'u'); re('Link', 'disabled', 'b'); on('Link', { get sheet() { return sheetOf(this); }, get relList() { return new DOMTokenList(this, 'rel'); } });
re('Meta', 'name content httpEquiv:http-equiv charset'); re('Source', 'type media srcset sizes'); re('Source', 'src', 'u'); re('Embed', 'type width height'); re('Embed', 'src', 'u'); re('Object', 'data', 'u'); re('Object', 'type width height');
re('Style', 'media type'); re('Style', 'disabled', 'b'); on('Style', { get sheet() { return this.isConnected ? sheetOf(this) : null; } });
re('Script', 'type crossOrigin integrity'); re('Script', 'src', 'u'); re('Script', 'async defer noModule', 'b'); on('Script', { get text() { return this.textContent; }, set text(v) { this.textContent = v; } }); HTML.HTMLScriptElement.supports = t => t == 'classic' || t == 'module' || t == 'importmap';
on('Template', { get content() { return $.inner(this); } });
on('Slot', { assignedNodes() { return Array.from($.given(this)); }, assignedElements() { return Array.from($.given(this)).filter(n => n.nodeType == 1); } }); re('Slot', 'name');
on('Title', { get text() { return this.textContent; }, set text(v) { this.textContent = v; } });
re('Time', 'dateTime'); re('Data', 'value'); re('Mod', 'cite dateTime'); re('Map', 'name');
re('Table', 'align border cellPadding cellSpacing width bgColor'); re('TableCell', 'align vAlign width height scope'); re('TableCol', 'span', 'n');
const section = (t, n) => Array.from(t.children).find(c => c.localName == n) ?? null;
on('Table', {
  get rows() { const l = Array.from(this.querySelectorAll('tr')).filter(r => r.closest('table') === this); return Object.setPrototypeOf(l, HTMLCollection.prototype); },
  get tBodies() { return Object.setPrototypeOf(Array.from(this.children).filter(c => c.localName == 'tbody'), HTMLCollection.prototype); },
  get tHead() { return section(this, 'thead'); }, get tFoot() { return section(this, 'tfoot'); }, get caption() { return section(this, 'caption'); },
  createTHead() { let h = this.tHead; if (!h) this.insertBefore(h = $.create('thead'), this.tBodies[0] ?? null); return h; },
  createTFoot() { let h = this.tFoot; if (!h) this.append(h = $.create('tfoot')); return h; },
  createTBody() { const b = $.create('tbody'); this.append(b); return b; },
  createCaption() { let c = this.caption; if (!c) this.prepend(c = $.create('caption')); return c; },
  insertRow(i = -1) { const r = $.create('tr'), l = this.rows; if (!l.length) (this.tBodies[0] ?? this.createTBody()).append(r); else if (i < 0 || i >= l.length) l[l.length - 1].parentNode.append(r); else l[i].before(r); return r; },
  deleteRow(i) { const l = this.rows; l[i < 0 ? l.length - 1 : i]?.remove(); },
});
on('TableSection', { get rows() { return this.children; }, insertRow(i = -1) { const r = $.create('tr'); this.insertBefore(r, i < 0 ? null : this.children[i] ?? null); return r; }, deleteRow(i) { this.children[i < 0 ? this.children.length - 1 : i]?.remove(); } });
on('TableRow', { get cells() { return this.children; }, get rowIndex() { return Array.from(this.closest('table')?.rows ?? []).indexOf(this); }, get sectionRowIndex() { return Array.from(this.parentNode?.children ?? []).indexOf(this); }, insertCell(i = -1) { const c = $.create('td'); this.insertBefore(c, i < 0 ? null : this.children[i] ?? null); return c; }, deleteCell(i) { this.children[i < 0 ? this.children.length - 1 : i]?.remove(); } });
on('TableCell', { get cellIndex() { return Array.from(this.parentNode?.children ?? []).indexOf(this); } });
for (const p of ['colSpan', 'rowSpan']) on('TableCell', { get [p]() { return parseInt(this.getAttribute(p.toLowerCase()), 10) || 1; }, set [p](v) { this.setAttribute(p.toLowerCase(), v); } });
// Fields
const fields = 'input,select,textarea,button,output,fieldset,object';
on('Form', { get elements() { const l = Array.from(this.querySelectorAll(fields)); for (const e of l.slice()) { const n = e.name || e.id; if (n && !(n in l)) define(l, n, { value: e }); } return Object.setPrototypeOf(l, HTMLCollection.prototype); }, get length() { return this.elements.length; }, submit() {}, requestSubmit() { fire(this, 'submit', { bubbles: true, cancelable: true }, kinds.SubmitEvent); }, reset() { for (const e of this.querySelectorAll('input,textarea')) { $.setValue(e, null); $.setOn(e, null); } fire(this, 'reset', { bubbles: true }); }, checkValidity() { return true; }, reportValidity() { return true; } });
re('Form', 'name target method enctype acceptCharset'); re('Form', 'action', 'u'); re('Form', 'noValidate', 'b');
for (const n of ['Input', 'Select', 'TextArea', 'Button', 'Output', 'FieldSet', 'Option', 'Object']) on(n, { get form() { const f = this.getAttribute('form'); return f ? document.getElementById(f) : this.closest('form'); }, setCustomValidity: noop, checkValidity() { return true; }, reportValidity() { return true; }, get validity() { return { valid: true, valueMissing: false }; }, get validationMessage() { return ''; }, get willValidate() { return true; }, get labels() { return this.id ? document.querySelectorAll(`label[for="${CSS.escape(this.id)}"]`) : []; } });
re('Input', 'name placeholder alt accept pattern min max step autocomplete width height'); re('Input', 'src', 'u'); re('Input', 'disabled readOnly required multiple', 'b'); re('Input', 'size', 'n');
const sel = { select() {}, setSelectionRange(a, b) { data(this).a = a; data(this).b = b; }, get selectionStart() { return data(this).a ?? this.value.length; }, set selectionStart(v) { data(this).a = v; }, get selectionEnd() { return data(this).b ?? this.value.length; }, set selectionEnd(v) { data(this).b = v; } };
on('Input', {
  ...{}, get type() { return (this.getAttribute('type') ?? 'text').toLowerCase(); }, set type(v) { this.setAttribute('type', v); },
  get value() { return $.value(this) ?? this.getAttribute('value') ?? (/^(checkbox|radio)$/.test(this.type) ? 'on' : ''); }, set value(v) { v = v === null ? '' : String(v); if (/^(checkbox|radio|hidden|submit|button|reset)$/.test(this.type)) this.setAttribute('value', v); else $.setValue(this, v); },
  get defaultValue() { return this.getAttribute('value') ?? ''; }, set defaultValue(v) { this.setAttribute('value', v); },
  get checked() { return $.on(this); }, set checked(v) { if (v && this.type == 'radio' && this.name) for (const e of (this.form ?? this.getRootNode()).querySelectorAll('input[type=radio]')) if (e !== this && e.name === this.name) $.setOn(e, false); $.setOn(this, !!v); },
  get defaultChecked() { return this.hasAttribute('checked'); }, set defaultChecked(v) { this.toggleAttribute('checked', !!v); },
  get valueAsNumber() { return this.value === '' ? NaN : +this.value; }, set valueAsNumber(v) { this.value = v; }, get valueAsDate() { return this.value ? new Date(this.value) : null; }, get files() { return []; }, get indeterminate() { return false; }, set indeterminate(v) {}, get list() { return null; },
  stepUp(n = 1) { this.value = +this.value + n; }, stepDown(n = 1) { this.value = +this.value - n; },
});
hide(HTML.HTMLInputElement.prototype, sel); hide(HTML.HTMLTextAreaElement.prototype, sel);
re('TextArea', 'name placeholder wrap'); re('TextArea', 'disabled readOnly required', 'b'); re('TextArea', 'rows cols', 'n');
on('TextArea', { get type() { return 'textarea'; }, get value() { return $.value(this) ?? this.textContent.replace(/^\n/, ''); }, set value(v) { $.setValue(this, v === null ? '' : String(v)); }, get defaultValue() { return this.textContent; }, set defaultValue(v) { this.textContent = v; }, get textLength() { return this.value.length; } });
re('Select', 'name'); re('Select', 'disabled multiple required', 'b'); re('Select', 'size', 'n');
on('Select', {
  get type() { return this.multiple ? 'select-multiple' : 'select-one'; }, get options() { const l = Array.from(this.querySelectorAll('option')); hide(l, { selectedIndex: this.selectedIndex, add: o => this.add(o) }); return Object.setPrototypeOf(l, HTMLCollection.prototype); }, get length() { return this.options.length; },
  get selectedOptions() { return Array.from(this.querySelectorAll('option')).filter(o => $.on(o)); }, get selectedIndex() { return Array.from(this.querySelectorAll('option')).findIndex(o => $.on(o)); }, set selectedIndex(i) { this.querySelectorAll('option').forEach((o, k) => $.setOn(o, k === i)); },
  get value() { const o = this.selectedOptions[0]; return o ? o.value : ''; }, set value(v) { let found = false; for (const o of this.querySelectorAll('option')) { const is = !found && o.value === String(v); found ||= is; $.setOn(o, is); } },
  add(o, before = null) { this.insertBefore(o, typeof before == 'number' ? this.options[before] ?? null : before); }, item(i) { return this.options[i] ?? null; }, remove(i) { if (i === undefined) Element.prototype.remove.call(this); else this.options[i]?.remove(); },
});
re('Option', 'disabled', 'b');
on('Option', { get value() { return this.getAttribute('value') ?? this.text; }, set value(v) { this.setAttribute('value', v); }, get text() { return this.textContent.trim().replace(/\s+/g, ' '); }, set text(v) { this.textContent = v; }, get label() { return this.getAttribute('label') ?? this.text; }, set label(v) { this.setAttribute('label', v); }, get selected() { return $.on(this); }, set selected(v) { const s = this.closest('select'); if (v && s && !s.multiple) for (const o of s.querySelectorAll('option')) $.setOn(o, false); $.setOn(this, !!v); }, get defaultSelected() { return this.hasAttribute('selected'); }, set defaultSelected(v) { this.toggleAttribute('selected', !!v); }, get index() { return Array.from(this.closest('select')?.querySelectorAll('option') ?? []).indexOf(this); } });
re('OptGroup', 'label'); re('OptGroup', 'disabled', 'b'); re('FieldSet', 'name'); re('FieldSet', 'disabled', 'b'); re('Output', 'name'); on('Output', { get value() { return this.textContent; }, set value(v) { this.textContent = v; } });
for (const n of ['Progress', 'Meter']) on(n, { get value() { return parseFloat(this.getAttribute('value')) || 0; }, set value(v) { this.setAttribute('value', v); }, get max() { return parseFloat(this.getAttribute('max')) || 1; }, set max(v) { this.setAttribute('max', v); }, get min() { return parseFloat(this.getAttribute('min')) || 0; }, set min(v) { this.setAttribute('min', v); }, get position() { return this.value / this.max; } });
on('Media', { play() { return Promise.reject(new DOMException('The element has no supported sources.', 'NotSupportedError')); }, pause: noop, load: noop, canPlayType() { return ''; }, get paused() { return true; }, get duration() { return NaN; }, get readyState() { return 0; }, currentTime: 0, volume: 1, muted: false, addTextTrack() { return {}; }, get textTracks() { return []; } });
re('Media', 'src', 'u'); re('Media', 'controls autoplay loop', 'b'); re('Media', 'preload'); re('Video', 'poster', 'u'); re('Video', 'width height', 'n');
// Pictures
re('Image', 'alt srcset sizes useMap crossOrigin decoding loading fetchPriority referrerPolicy align'); re('Image', 'src', 'u');
const natural = el => { const src = el.getAttribute('src'); if (!src) return null; const d = data(el); if (d.for === src) return d.size; const r = whole(src), b = r.startsWith('data:') ? dataBytes(r) : $.read(r)?.[2]; d.for = src; return d.size = b ? $.measure(b) : null; };
on('Image', {
  get naturalWidth() { return Math.round(natural(this)?.[0] ?? 0); }, get naturalHeight() { return Math.round(natural(this)?.[1] ?? 0); }, get complete() { return !data(this).loading; }, get currentSrc() { return this.src; }, decode() { return natural(this) ? Promise.resolve() : Promise.reject(new DOMException('The source image cannot be decoded.', 'EncodingError')); },
  get width() { const b = this.isConnected && boxOf(this); return b ? Math.round(b[2]) : parseInt(this.getAttribute('width'), 10) || this.naturalWidth; }, set width(v) { this.setAttribute('width', v); },
  get height() { const b = this.isConnected && boxOf(this); return b ? Math.round(b[3]) : parseInt(this.getAttribute('height'), 10) || this.naturalHeight; }, set height(v) { this.setAttribute('height', v); },
  get x() { return this.getBoundingClientRect().x; }, get y() { return this.getBoundingClientRect().y; },
});
function Image(w, h) { const i = $.create('img'); if (w !== undefined) i.width = w; if (h !== undefined) i.height = h; return i; }
Image.prototype = HTML.HTMLImageElement.prototype;
function Audio(src) { const a = $.create('audio'); if (src) a.src = src; return a; }
Audio.prototype = HTML.HTMLAudioElement.prototype;
function Option(text = '', value, def, chosen) { const o = $.create('option'); if (text) o.text = text; if (value !== undefined) o.value = value; if (def) o.defaultSelected = true; if (chosen) o.selected = true; return o; }
Option.prototype = HTML.HTMLOptionElement.prototype;

// --- Drawings
class SVGElement extends Element {
  get ownerSVGElement() { for (let e = this.parentNode; e; e = e.parentNode) if (e.localName == 'svg') return e; return null; }
  get viewportElement() { return this.ownerSVGElement; }
  get className() { const el = this; return { get baseVal() { return el.getAttribute('class') ?? ''; }, set baseVal(v) { el.setAttribute('class', v); }, get animVal() { return this.baseVal; }, toString() { return this.baseVal; } }; }
}
hide(SVGElement.prototype, GLOBAL); handlers(SVGElement.prototype, EVENTS);
const length = (el, n) => ({ get baseVal() { return { value: parseFloat(el.getAttribute(n)) || 0, valueAsString: el.getAttribute(n) ?? '0', set value(v) { el.setAttribute(n, v); } }; }, get animVal() { return this.baseVal; } });
class SVGGraphicsElement extends SVGElement {
  getBBox() { const b = $.bounds(this); return rect(b[0], b[1], b[2], b[3]); }
  _own() { let m = new DOMMatrix(); for (const [, f, a] of (this.getAttribute('transform') ?? '').matchAll(/(\w+)\s*\(([^)]*)\)/g)) { const n = a.split(/[\s,]+/).filter(Boolean).map(Number), t = Math.tan((n[0] || 0) * Math.PI / 180); m = f == 'matrix' ? m.multiply(new DOMMatrix(n)) : f == 'translate' ? m.translate(n[0], n[1] || 0) : f == 'scale' ? m.scale(n[0], n[1] ?? n[0]) : f == 'rotate' ? m.translate(n[1] || 0, n[2] || 0).rotate(n[0]).translate(-(n[1] || 0), -(n[2] || 0)) : f == 'skewX' ? m.multiply(new DOMMatrix([1, 0, t, 1, 0, 0])) : f == 'skewY' ? m.multiply(new DOMMatrix([1, t, 0, 1, 0, 0])) : m; } return m; }
  getCTM() { let m = new DOMMatrix(); for (let e = this; e && e.localName != 'svg'; e = e.parentNode) if (e._own) m = e._own().multiply(m); return m; }
  getScreenCTM() { const s = this.localName == 'svg' ? this : this.ownerSVGElement; if (!s) return null; const r = s.getBoundingClientRect(), v = s.viewBox.baseVal; let m = new DOMMatrix().translate(r.x, r.y); if (v) { const k = Math.min(r.width / v.width, r.height / v.height); m = m.translate((r.width - v.width * k) / 2, (r.height - v.height * k) / 2).scale(k).translate(-v.x, -v.y); } return m.multiply(this.getCTM()); }
  get transform() { const el = this; return { baseVal: { numberOfItems: 0, length: 0, consolidate() { return el.hasAttribute('transform') ? { matrix: el._own() } : null; }, clear() { el.removeAttribute('transform'); }, appendItem: noop, getItem: () => ({ matrix: el._own() }) } }; }
}
for (const n of ['x', 'y', 'width', 'height', 'cx', 'cy', 'r', 'rx', 'ry', 'x1', 'y1', 'x2', 'y2']) hide(SVGGraphicsElement.prototype, { get [n]() { return length(this, n); } });
class SVGSVGElement extends SVGGraphicsElement {
  createSVGPoint() { return new DOMPoint(); } createSVGMatrix() { return new DOMMatrix(); } createSVGRect() { return new DOMRect(); } createSVGTransform() { return { setTranslate: noop, setMatrix: noop }; }
  get viewBox() { const v = (this.getAttribute('viewBox') ?? '').split(/[\s,]+/).map(Number); return { baseVal: v.length == 4 ? rect(...v) : null }; }
  pauseAnimations() {} unpauseAnimations() {} setCurrentTime() {} getElementById(i) { return this.querySelector('#' + CSS.escape(i)); }
}
const flat = d => { // Points along a path.
  const out = []; let x = 0, y = 0, sx = 0, sy = 0, px = 0, py = 0, last = '';
  const line = (a, b) => { x = a; y = b; out.push([x, y, 0]); };
  for (const [, c, s] of d.matchAll(/([MmLlHhVvCcSsQqTtAaZz])([^MmLlHhVvCcSsQqTtAaZz]*)/g)) {
    const n = (s.match(/[-+]?(?:\d*\.\d+|\d+\.?)(?:e[-+]?\d+)?/gi) ?? []).map(Number), u = c.toUpperCase(), rel = c !== u, k = { M: 2, L: 2, H: 1, V: 1, C: 6, S: 4, Q: 4, T: 2, A: 7, Z: 0 }[u];
    if (u == 'Z') { line(sx, sy); last = u; continue; }
    for (let i = 0; i + k <= n.length; i += k) {
      const a = n.slice(i, i + k), X = rel ? x : 0, Y = rel ? y : 0;
      if (u == 'M' && !i) { x = sx = a[0] + X; y = sy = a[1] + Y; out.push([x, y, 1]); }
      else if (u == 'M' || u == 'L') line(a[0] + X, a[1] + Y);
      else if (u == 'H') line(a[0] + X, y); else if (u == 'V') line(x, a[0] + Y);
      else if (u == 'A') { const ex = a[5] + X, ey = a[6] + Y, x0 = x, y0 = y; let rx = Math.abs(a[0]), ry = Math.abs(a[1]); const f = a[2] * Math.PI / 180, C = Math.cos(f), S = Math.sin(f), dx = (x0 - ex) / 2, dy = (y0 - ey) / 2, u1 = C * dx + S * dy, v1 = C * dy - S * dx, l = u1 * u1 / (rx * rx) + v1 * v1 / (ry * ry); if (!rx || !ry) { line(ex, ey); continue; } if (l > 1) { rx *= Math.sqrt(l); ry *= Math.sqrt(l); } const q = Math.sqrt(Math.max(0, (rx * rx * ry * ry - rx * rx * v1 * v1 - ry * ry * u1 * u1) / (rx * rx * v1 * v1 + ry * ry * u1 * u1))) * (a[3] == a[4] ? -1 : 1), cu = q * rx * v1 / ry, cv = -q * ry * u1 / rx, cx = C * cu - S * cv + (x0 + ex) / 2, cy = S * cu + C * cv + (y0 + ey) / 2, t0 = Math.atan2((v1 - cv) / ry, (u1 - cu) / rx); let t1 = Math.atan2((-v1 - cv) / ry, (-u1 - cu) / rx) - t0; if (a[4] && t1 < 0) t1 += 2 * Math.PI; if (!a[4] && t1 > 0) t1 -= 2 * Math.PI; for (let j = 1; j <= 48; j++) { const t = t0 + t1 * j / 48, p = rx * Math.cos(t), r = ry * Math.sin(t); line(cx + C * p - S * r, cy + S * p + C * r); } x = ex; y = ey; }
      else { let p; const x0 = x, y0 = y; if (u == 'C') p = [a[0] + X, a[1] + Y, a[2] + X, a[3] + Y, a[4] + X, a[5] + Y]; else if (u == 'S') p = [/[CS]/.test(last) ? 2 * x - px : x, /[CS]/.test(last) ? 2 * y - py : y, a[0] + X, a[1] + Y, a[2] + X, a[3] + Y]; else { const q = u == 'Q' ? [a[0] + X, a[1] + Y] : /[QT]/.test(last) ? [2 * x - px, 2 * y - py] : [x, y], e = u == 'Q' ? [a[2] + X, a[3] + Y] : [a[0] + X, a[1] + Y]; p = [x + 2 / 3 * (q[0] - x), y + 2 / 3 * (q[1] - y), e[0] + 2 / 3 * (q[0] - e[0]), e[1] + 2 / 3 * (q[1] - e[1]), ...e]; px = q[0]; py = q[1]; } if (u == 'C' || u == 'S') { px = p[2]; py = p[3]; } for (let j = 1; j <= 32; j++) { const t = j / 32, m = 1 - t; line(m * m * m * x0 + 3 * m * m * t * p[0] + 3 * m * t * t * p[2] + t * t * t * p[4], m * m * m * y0 + 3 * m * m * t * p[1] + 3 * m * t * t * p[3] + t * t * t * p[5]); } }
      last = u;
    }
  }
  return out;
};
class SVGGeometryElement extends SVGGraphicsElement {
  _d() { const g = n => parseFloat(this.getAttribute(n)) || 0, p = () => 'M' + (this.getAttribute('points') ?? '').trim(); return { path: () => this.getAttribute('d') ?? '', line: () => `M${g('x1')} ${g('y1')}L${g('x2')} ${g('y2')}`, circle: () => `M${g('cx') + g('r')} ${g('cy')}a${g('r')} ${g('r')} 0 1 1 ${-2 * g('r')} 0a${g('r')} ${g('r')} 0 1 1 ${2 * g('r')} 0`, rect: () => `M${g('x')} ${g('y')}h${g('width')}v${g('height')}h${-g('width')}z`, polyline: p, polygon: () => p() + 'z' }[this.localName]?.() ?? ''; }
  getTotalLength() { const p = flat(this._d()); let s = 0; for (let i = 1; i < p.length; i++) if (!p[i][2]) s += Math.hypot(p[i][0] - p[i - 1][0], p[i][1] - p[i - 1][1]); return s; }
  getPointAtLength(l) { const p = flat(this._d()); if (!p.length) return new DOMPoint(); for (let i = 1; i < p.length; i++) { if (p[i][2]) continue; const d = Math.hypot(p[i][0] - p[i - 1][0], p[i][1] - p[i - 1][1]); if (l <= d) { const t = d ? Math.max(0, l) / d : 0; return new DOMPoint(p[i - 1][0] + (p[i][0] - p[i - 1][0]) * t, p[i - 1][1] + (p[i][1] - p[i - 1][1]) * t); } l -= d; } return new DOMPoint(p.at(-1)[0], p.at(-1)[1]); }
  isPointInFill() { return false; }
}
class SVGPathElement extends SVGGeometryElement {}
class SVGTextContentElement extends SVGGraphicsElement {
  getComputedTextLength() { return $.bounds(this)[2]; }
  getNumberOfChars() { return this.textContent.length; }
  getSubStringLength(a, n) { return this.getComputedTextLength() * n / Math.max(1, this.textContent.length); }
}
class MathMLElement extends Element {}
hide(MathMLElement.prototype, GLOBAL);

// --- Canvas
class CanvasRenderingContext2D {
  measureText(s) { const m = this._measure(String(s)) ?? [0, 0, 0, 0, 0, 0, 0], a = this.textAlign, k = a == 'center' ? 0.5 : a == 'right' || a == 'end' ? 1 : 0, b = this.textBaseline, d = b == 'top' ? m[5] : b == 'middle' ? (m[5] - m[6]) / 2 : b == 'bottom' || b == 'ideographic' ? -m[6] : b == 'hanging' ? m[3] * 0.8 : 0; const t = Object.create(TextMetrics.prototype); return Object.assign(t, { width: m[0], actualBoundingBoxLeft: m[0] * k, actualBoundingBoxRight: m[0] * (1 - k), actualBoundingBoxAscent: m[1] - d, actualBoundingBoxDescent: m[2] + d, fontBoundingBoxAscent: m[3] - d, fontBoundingBoxDescent: m[4] + d, emHeightAscent: m[5] - d, emHeightDescent: m[6] + d, hangingBaseline: m[3] * 0.8 - d, alphabeticBaseline: -d, ideographicBaseline: -m[6] - d }); }
  getTransform() { return new DOMMatrix(this._matrix()); }
  get currentTransform() { return this.getTransform(); }
  createImageData(w, h) { return typeof w == 'object' ? new ImageData(w.width, w.height) : new ImageData(Math.abs(w), Math.abs(h)); }
  getImageData(x, y, w, h) { const d = this._pixels(x, y, w, h); return d ? new ImageData(d, w, h) : new ImageData(w, h); }
  putImageData(i, x, y) { this._put(i.data, i.width, i.height, x, y); }
  getContextAttributes() { return { alpha: true, colorSpace: 'srgb', desynchronized: false, willReadFrequently: false }; }
  isPointInStroke() { return false; } isContextLost() { return false; } drawFocusIfNeeded() {}
}
hide(CanvasRenderingContext2D.prototype, { filter: 'none', fontKerning: 'auto', fontStretch: 'normal', fontVariantCaps: 'normal', textRendering: 'auto', wordSpacing: '0px', imageSmoothingQuality: 'low' });
class TextMetrics {}
class ImageData { constructor(a, b, c) { if (typeof a == 'number') { this.width = a; this.height = b; this.data = new Uint8ClampedArray(a * b * 4); } else { this.data = a; this.width = b; this.height = c ?? a.length / 4 / b; } this.colorSpace = 'srgb'; } }
class Path2D {
  constructor(d) { return $.track(new.target.prototype, d); }
  addPath(p, m) { $.trackAdd(this, p, m); }
}
$.canvas(CanvasRenderingContext2D.prototype, Path2D.prototype);
const canvasSize = (el, n, usual) => { const v = parseInt(el.getAttribute(n), 10); return isNaN(v) || v < 0 ? usual : v; };
on('Canvas', {
  get width() { return canvasSize(this, 'width', 300); }, set width(v) { this.setAttribute('width', Math.max(0, v | 0)); const c = data(this).ctx; if (c) $.context(this, null, this.width, this.height); },
  get height() { return canvasSize(this, 'height', 150); }, set height(v) { this.setAttribute('height', Math.max(0, v | 0)); const c = data(this).ctx; if (c) $.context(this, null, this.width, this.height); },
  getContext(kind) { if (kind != '2d') return null; return data(this).ctx ??= $.context(this, CanvasRenderingContext2D.prototype, this.width, this.height); },
  toDataURL(type, q) { this.getContext('2d'); return $.file(this, type ?? 'image/png', q) ?? 'data:,'; },
  toBlob(f, type, q) { const u = this.toDataURL(type, q), b = new Blob([dataBytes(u)], { type: u.slice(5, u.indexOf(';')) }); G.setTimeout(() => f(b), 0); },
  captureStream() { return {}; }, transferControlToOffscreen() { return this; },
});
class OffscreenCanvas extends EventTarget {
  constructor(w, h) { super(); const c = $.create('canvas'); c.width = w; c.height = h; hide(this, { _canvas: c }); }
  get width() { return this._canvas.width; } set width(v) { this._canvas.width = v; } get height() { return this._canvas.height; } set height(v) { this._canvas.height = v; }
  getContext(k) { return this._canvas.getContext(k); } convertToBlob(o) { return new Promise(r => this._canvas.toBlob(r, o?.type, o?.quality)); } transferToImageBitmap() { return this; }
}

// --- Sheets
const cut = css => { const out = []; let depth = 0, from = 0, q = ''; for (let i = 0; i < css.length; i++) { const c = css[i]; if (q) { if (c == '\\') i++; else if (c == q) q = ''; continue; } if (c == '"' || c == "'") q = c; else if (c == '/' && css[i + 1] == '*') { const e = css.indexOf('*/', i + 2); css = css.slice(0, i) + css.slice(e < 0 ? css.length : e + 2); i--; } else if (c == '{') depth++; else if (c == '}' && --depth == 0 || c == ';' && !depth) { const r = css.slice(from, i + 1).trim(); if (r) out.push(r); from = i + 1; } } const r = css.slice(from).trim(); if (r) out.push(r + '}'.repeat(Math.max(0, depth))); return out; };
class CSSRule { constructor(text, sheet) { this.cssText = text; hide(this, { parentStyleSheet: sheet, parentRule: null }); } get type() { return { '@media': 4, '@font-face': 5, '@page': 6, '@keyframes': 7, '@import': 3, '@supports': 12 }[/^@[\w-]+/.exec(this.cssText)?.[0]] ?? 1; } get selectorText() { return this.cssText.split('{')[0].trim(); } get cssRules() { return this.type == 1 ? [] : cut(this.cssText.slice(this.cssText.indexOf('{') + 1, -1)).map(t => new CSSRule(t, this.parentStyleSheet)); } get style() { const e = $.create('div'); e.setAttribute('style', this.cssText.slice(this.cssText.indexOf('{') + 1, -1)); return e.style; } get conditionText() { return this.selectorText.replace(/^@\w+\s*/, ''); } get media() { return { mediaText: this.conditionText }; } get name() { return this.conditionText; } }
class StyleSheet {}
class CSSStyleSheet extends StyleSheet {
  constructor() { super(); this.cssRules = []; this.disabled = false; this.type = 'text/css'; this.href = null; this.title = null; this.media = { mediaText: '', length: 0 }; hide(this, { ownerNode: null }); }
  get rules() { return this.cssRules; }
  _set(text) { this.cssRules = cut(String(text)).map(t => new CSSRule(t, this)); }
  _changed() { if (this.ownerNode) $.setValue(this.ownerNode, this.cssRules.map(r => r.cssText).join('\n')); else if (document.adoptedStyleSheets.includes(this)) document.adoptedStyleSheets = document.adoptedStyleSheets; }
  insertRule(text, i = 0) { const l = cut(String(text)); if (l.length != 1 || !/[{;]/.test(l[0])) throw new DOMException(`Failed to parse the rule '${text}'.`, 'SyntaxError'); if (i > this.cssRules.length) throw new DOMException('The index provided is larger than the maximum index.', 'IndexSizeError'); this.cssRules.splice(i, 0, new CSSRule(l[0], this)); this._changed(); return i; }
  addRule(s, t, i) { this.insertRule(`${s} { ${t} }`, i ?? this.cssRules.length); return -1; }
  deleteRule(i) { this.cssRules.splice(i, 1); this._changed(); } removeRule(i) { this.deleteRule(i); }
  replaceSync(t) { this._set(t); this._changed(); } replace(t) { this.replaceSync(t); return Promise.resolve(this); }
}
const sheetOf = el => { const d = data(el), text = el.localName == 'link' ? el.href : el.textContent; if (d.sheet && d.text === text) return d.sheet; const s = d.sheet = new CSSStyleSheet(); hide(s, { ownerNode: el }); d.text = text; if (el.localName == 'link') { s.href = text; const r = $.read(text); s._set(r ? $.decode(r[2]) : ''); hide(s, { ownerNode: null }); } else s._set(text); return s; };

// --- Documents
let state = 'loading', current = null, sheets = [], cookies = '', writing = 0;
class Document extends Node {
  constructor() { return super(), $.make('document', ''); }
  get documentElement() { return this.firstElementChild; }
  get head() { return Array.from(this.documentElement?.children ?? []).find(e => e.localName == 'head') ?? null; }
  get body() { return Array.from(this.documentElement?.children ?? []).find(e => e.localName == 'body' || e.localName == 'frameset') ?? null; }
  set body(b) { const old = this.body; if (old) old.replaceWith(b); else this.documentElement.append(b); }
  get title() { return (this.querySelector('title')?.textContent ?? '').trim().replace(/\s+/g, ' '); }
  set title(v) { let t = this.querySelector('title'); if (!t) { t = $.create('title'); this.head?.append(t); } t.textContent = v; }
  get doctype() { return Array.from(this.childNodes).find(n => n.nodeType == 10) ?? null; }
  get defaultView() { return this === document ? G : null; }
  get readyState() { return this === document ? state : 'complete'; }
  get currentScript() { return current; }
  get compatMode() { return $.quirks ? 'BackCompat' : 'CSS1Compat'; }
  get characterSet() { return 'UTF-8'; } get charset() { return 'UTF-8'; } get inputEncoding() { return 'UTF-8'; } get contentType() { return 'text/html'; }
  get URL() { return location.href; } get documentURI() { return location.href; } get baseURI() { const b = this.querySelector('base[href]'); return b ? new URL(b.getAttribute('href'), location.href).href : location.href; }
  get location() { return location; } set location(v) {} get domain() { return location.hostname; } set domain(v) {} get referrer() { return ''; } get lastModified() { return new Date().toLocaleString(); }
  get cookie() { return cookies; } set cookie(v) { const c = String(v).split(';')[0].trim(), n = c.split('=')[0]; const l = cookies.split('; ').filter(x => x && x.split('=')[0] !== n); if (!/max-age=(0|-)|expires=thu, 01[ -]jan[ -]1970/i.test(v)) l.push(c); cookies = l.join('; '); }
  get hidden() { return false; } get visibilityState() { return 'visible'; } get activeElement() { return active?.isConnected ? active : this.body; } hasFocus() { return true; }
  get forms() { return this.getElementsByTagName('form'); } get images() { return this.getElementsByTagName('img'); } get links() { return this.querySelectorAll('a[href],area[href]'); } get scripts() { return this.getElementsByTagName('script'); } get embeds() { return this.getElementsByTagName('embed'); } get all() { return this.getElementsByTagName('*'); } get anchors() { return this.querySelectorAll('a[name]'); }
  get styleSheets() { const l = Array.from(this.querySelectorAll('style,link[rel~=stylesheet]')).map(sheetOf); hide(l, { item: i => l[i] ?? null }); return l; }
  get adoptedStyleSheets() { return sheets; } set adoptedStyleSheets(l) { sheets = Array.from(l); $.adopted(sheets.map(s => s.cssRules.map(r => r.cssText).join('\n')).join('\n')); }
  get fonts() { return fonts; } get timeline() { return { currentTime: $.now() }; } get fullscreenElement() { return null; } get fullscreenEnabled() { return false; } get pointerLockElement() { return null; } get designMode() { return 'off'; } set designMode(v) {} get dir() { return this.documentElement?.dir ?? ''; } set dir(v) { if (this.documentElement) this.documentElement.dir = v; } get scrollingElement() { return $.quirks ? this.body : this.documentElement; }
  createElement(n, o) { const e = $.create(n); if (registry.size && registry.has(e.localName)) lift(e); return e; }
  createElementNS(ns, n) { const e = $.createNS(ns ?? '', n); if (registry.size && registry.has(e.localName) && ns == 'http://www.w3.org/1999/xhtml') lift(e); return e; }
  createTextNode(s) { return $.text(s); } createComment(s) { return $.make('comment', s); } createCDATASection(s) { return $.text(s); } createDocumentFragment() { return $.make('fragment', ''); } createProcessingInstruction(t, d) { return $.make('comment', '?' + t + ' ' + d); }
  createAttribute(n) { return new Attr(null, String(n).toLowerCase()); } createAttributeNS(ns, n) { const a = new Attr(null, n); a.namespaceURI = ns; return a; }
  createEvent(n) { const K = { event: Event, events: Event, htmlevents: Event, customevent: CustomEvent, uievent: UIEvent, uievents: UIEvent, mouseevent: MouseEvent, mouseevents: MouseEvent, keyboardevent: kinds.KeyboardEvent, messageevent: MessageEvent }[String(n).toLowerCase()]; if (!K) throw new DOMException(`The provided event type ('${n}') is invalid.`, 'NotSupportedError'); return new K(''); }
  createRange() { return new Range(); } createTreeWalker(r, w, f) { return new TreeWalker(r, w, f); } createNodeIterator(r, w, f) { return new NodeIterator(r, w, f); }
  importNode(n, deep) { return n.cloneNode(deep); } adoptNode(n) { n.parentNode?.removeChild(n); return n; }
  getElementsByName(n) { return this.querySelectorAll(`[name="${CSS.escape(String(n))}"]`); }
  elementFromPoint(x, y) { let hit = null; for (const e of this.body?.querySelectorAll('*') ?? []) if ($.rects(e).some(r => x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3])) hit = e; return hit ?? this.documentElement; } elementsFromPoint(x, y) { const l = []; for (let e = this.elementFromPoint(x, y); e; e = e.parentElement) l.push(e); return l; }
  get implementation() { return { hasFeature: () => true, createHTMLDocument: t => { const d = $.make('document', ''); $.fill(d, `<!doctype html><html><head>${t === undefined ? '' : '<title></title>'}</head><body></body></html>`); if (t !== undefined) d.title = t; return d; }, createDocument: (ns, n) => { const d = $.make('document', ''); if (n) d.appendChild($.createNS(ns ?? '', n)); return d; }, createDocumentType: n => $.make('doctype', n) }; }
  write(...s) { const t = s.join(''); if (state == 'loading' && current) { const f = $.create('template'); f.innerHTML = t; const l = Array.from(f.content.childNodes), to = current.isConnected ? current.parentNode : this.body; for (const e of f.content.querySelectorAll('script')) $.done(e, false); writing++; try { for (const n of l) to.append(n); } finally { writing--; } } else if (this.body) { this.body.insertAdjacentHTML('beforeend', t); } }
  writeln(...s) { this.write(...s, '\n'); } open() { if (this.body && state != 'loading') this.body.innerHTML = ''; return this; } close() {}
  execCommand() { return false; } queryCommandSupported() { return false; } getSelection() { return selection; } exitFullscreen() { return Promise.resolve(); } startViewTransition(f) { const p = Promise.resolve(f?.()); return { finished: p, ready: p, updateCallbackDone: p, skipTransition: noop }; } hasStorageAccess() { return Promise.resolve(true); }
}
handlers(Document.prototype, EVENTS + ' readystatechange visibilitychange DOMContentLoaded');
class HTMLDocument extends Document {}
class XMLDocument extends Document {}

class NodeFilter {}
Object.assign(NodeFilter, { FILTER_ACCEPT: 1, FILTER_REJECT: 2, FILTER_SKIP: 3, SHOW_ALL: 0xFFFFFFFF, SHOW_ELEMENT: 1, SHOW_ATTRIBUTE: 2, SHOW_TEXT: 4, SHOW_COMMENT: 128, SHOW_DOCUMENT: 256, SHOW_DOCUMENT_FRAGMENT: 1024 });
class TreeWalker {
  constructor(root, what = 0xFFFFFFFF, filter = null) { this.root = root; this.whatToShow = what >>> 0; this.filter = filter; this.currentNode = root; }
  _ok(n) { if (!(this.whatToShow >>> n.nodeType - 1 & 1)) return 3; const f = this.filter; return f ? typeof f == 'function' ? f(n) : f.acceptNode(n) : 1; }
  nextNode() { let n = this.currentNode, r = 1; for (;;) { if (r != 2 && n.firstChild) n = n.firstChild; else { while (n && n !== this.root && !n.nextSibling) n = n.parentNode; if (!n || n === this.root) return null; n = n.nextSibling; } r = this._ok(n); if (r == 1) return this.currentNode = n; } }
  previousNode() { let n = this.currentNode; while (n !== this.root) { let s = n.previousSibling; while (s) { n = s; let r = this._ok(n); while (r != 2 && n.lastChild) { n = n.lastChild; r = this._ok(n); } if (r == 1) return this.currentNode = n; s = n.previousSibling; } n = n.parentNode; if (!n || n === this.root && this._ok(n) != 1) return null; if (this._ok(n) == 1) return this.currentNode = n; } return null; }
  parentNode() { let n = this.currentNode; while (n && n !== this.root) { n = n.parentNode; if (n && this._ok(n) == 1) return this.currentNode = n; } return null; }
  _kid(first) { let n = first ? this.currentNode.firstChild : this.currentNode.lastChild; while (n) { const r = this._ok(n); if (r == 1) return this.currentNode = n; if (r == 3) { const c = first ? n.firstChild : n.lastChild; if (c) { n = c; continue; } } while (n) { const s = first ? n.nextSibling : n.previousSibling; if (s) { n = s; break; } n = n.parentNode; if (!n || n === this.root || n === this.currentNode) return null; } } return null; }
  firstChild() { return this._kid(true); } lastChild() { return this._kid(false); }
  _side(next) { let n = this.currentNode; if (n === this.root) return null; for (;;) { let s = next ? n.nextSibling : n.previousSibling; while (s) { n = s; const r = this._ok(n); if (r == 1) return this.currentNode = n; s = next ? n.firstChild : n.lastChild; if (r == 2 || !s) s = next ? n.nextSibling : n.previousSibling; } n = n.parentNode; if (!n || n === this.root || this._ok(n) == 1) return null; } }
  nextSibling() { return this._side(true); } previousSibling() { return this._side(false); }
}
class NodeIterator { constructor(r, w, f) { this._w = new TreeWalker(r, w, f); this.root = r; this._first = true; } get referenceNode() { return this._w.currentNode; } nextNode() { if (this._first) { this._first = false; if (this._w._ok(this.root) == 1) return this.root; } return this._w.nextNode(); } previousNode() { return this._w.previousNode(); } detach() {} }
class Range {
  constructor() { this.startContainer = this.endContainer = document; this.startOffset = this.endOffset = 0; }
  static { Object.assign(this, { START_TO_START: 0, START_TO_END: 1, END_TO_END: 2, END_TO_START: 3 }); }
  get collapsed() { return this.startContainer === this.endContainer && this.startOffset === this.endOffset; }
  get commonAncestorContainer() { let n = this.startContainer; while (n && !n.contains(this.endContainer)) n = n.parentNode; return n; }
  setStart(n, i) { this.startContainer = n; this.startOffset = i; if (this.endContainer === document) this.setEnd(n, i); } setEnd(n, i) { this.endContainer = n; this.endOffset = i; }
  _at(n) { return Array.from(n.parentNode.childNodes).indexOf(n); }
  setStartBefore(n) { this.setStart(n.parentNode, this._at(n)); } setStartAfter(n) { this.setStart(n.parentNode, this._at(n) + 1); } setEndBefore(n) { this.setEnd(n.parentNode, this._at(n)); } setEndAfter(n) { this.setEnd(n.parentNode, this._at(n) + 1); }
  selectNode(n) { this.setStartBefore(n); this.setEndAfter(n); } selectNodeContents(n) { this.setStart(n, 0); this.setEnd(n, n.nodeType == 1 || n.nodeType == 11 ? n.childNodes.length : n.data?.length ?? 0); }
  collapse(start) { if (start) this.setEnd(this.startContainer, this.startOffset); else this.setStart(this.endContainer, this.endOffset); }
  cloneRange() { return Object.assign(new Range(), this); } detach() {}
  createContextualFragment(s) { const t = $.create('template'); t.innerHTML = s; const f = $.make('fragment', ''); f.append(...t.content.childNodes); for (const e of f.querySelectorAll('script')) $.done(e, false); return f; }
  _nodes() { if (this.startContainer === this.endContainer && this.startContainer.nodeType != 3) return Array.from(this.startContainer.childNodes).slice(this.startOffset, this.endOffset); const top = this.commonAncestorContainer; if (top === this.startContainer) return []; const l = Array.from(top.childNodes), i = l.findIndex(n => n.contains(this.startContainer)), k = l.findIndex(n => n.contains(this.endContainer)); return l.slice(i, k + 1); }
  _text(cutOut) { const n = this.startContainer, s = n.data.slice(this.startOffset, this.endOffset); if (cutOut) n.data = n.data.slice(0, this.startOffset) + n.data.slice(this.endOffset); return s; }
  deleteContents() { if (this.startContainer === this.endContainer && this.startContainer.nodeType == 3) this._text(true); else this._nodes().forEach(n => n.remove()); this.collapse(true); }
  extractContents() { const f = $.make('fragment', ''); if (this.startContainer === this.endContainer && this.startContainer.nodeType == 3) f.append(this._text(true)); else f.append(...this._nodes()); this.collapse(true); return f; }
  cloneContents() { const f = $.make('fragment', ''); if (this.startContainer === this.endContainer && this.startContainer.nodeType == 3) f.append(this._text(false)); else f.append(...this._nodes().map(n => n.cloneNode(true))); return f; }
  insertNode(n) { const c = this.startContainer; if (c.nodeType == 3) c.parentNode.insertBefore(n, c.splitText(this.startOffset)); else c.insertBefore(n, c.childNodes[this.startOffset] ?? null); }
  surroundContents(n) { n.append(this.extractContents()); this.insertNode(n); }
  toString() { return this.startContainer === this.endContainer && this.startContainer.nodeType == 3 ? this._text(false) : this._nodes().map(n => n.textContent).join(''); }
  _el() { const n = this.startContainer; return n.nodeType == 3 ? n.parentElement : n.nodeType == 1 ? this._nodes().find(x => x.nodeType == 1) ?? n : null; }
  getBoundingClientRect() { return this._el()?.getBoundingClientRect() ?? rect(0, 0, 0, 0); } getClientRects() { return this._el()?.getClientRects() ?? []; }
  compareBoundaryPoints() { return 0; } isPointInRange() { return false; } intersectsNode() { return false; }
}
class Selection { constructor() { this.rangeCount = 0; this.anchorNode = this.focusNode = null; this.anchorOffset = this.focusOffset = 0; this.isCollapsed = true; this.type = 'None'; } getRangeAt() { return this._r ?? new Range(); } addRange(r) { this._r = r; this.rangeCount = 1; } removeAllRanges() { this._r = null; this.rangeCount = 0; } removeRange() { this.removeAllRanges(); } empty() { this.removeAllRanges(); } collapse() {} extend() {} selectAllChildren() {} setBaseAndExtent() {} containsNode() { return false; } deleteFromDocument() {} toString() { return this._r?.toString() ?? ''; } }
const selection = new Selection();

// --- Custom elements
const registry = new Map(), names = new Map(), rising = [], hoped = new Map(), lifted = new WeakSet();
const lift = el => {
  const d = registry.get(el.localName);
  if (!d || lifted.has(el)) return;
  lifted.add(el); $.done(el, true);
  Object.setPrototypeOf(el, d.c.prototype);
  rising.push(el);
  try { new d.c(); } catch (e) { uncaught(e); return; } finally { rising.pop(); }
  for (const n of d.watched) { const v = el.getAttribute(n); if (v !== null) call(el, 'attributeChangedCallback', n, null, v, null); }
};
const call = (el, n, ...a) => { const f = registry.get(el.localName)?.calls[n]; if (f) try { f.apply(el, a); } catch (e) { uncaught(e); } };
class CustomElementRegistry {
  define(name, c, o) {
    name = String(name);
    if (typeof c != 'function') throw new TypeError("Failed to execute 'define' on 'CustomElementRegistry': parameter 2 is not of type 'Function'.");
    if (!/^[a-z][^A-Z\s]*-/.test(name)) throw new DOMException(`"${name}" is not a valid custom element name`, 'SyntaxError');
    if (registry.has(name)) throw new DOMException(`the name "${name}" has already been used with this registry`, 'NotSupportedError');
    const p = c.prototype, calls = {};
    for (const n of ['connectedCallback', 'disconnectedCallback', 'attributeChangedCallback', 'adoptedCallback']) calls[n] = p[n];
    registry.set(name, { c, calls, watched: calls.attributeChangedCallback ? Array.from(c.observedAttributes ?? [], String) : [] }); names.set(c, name);
    $.defined(name);
    for (const el of Array.from(document.getElementsByTagName(name))) hooks.came(el);
    hoped.get(name)?.[1](c);
  }
  get(n) { return registry.get(n)?.c; } getName(c) { return names.get(c) ?? null; }
  whenDefined(n) { if (registry.has(n)) return Promise.resolve(registry.get(n).c); let h = hoped.get(n); if (!h) { let r; const p = new Promise(x => r = x); hoped.set(n, h = [p, r]); } return h[0]; }
  upgrade(root) { for (const e of [root, ...root.querySelectorAll('*')]) lift(e); }
}

// --- Watching
const watchers = new Set(); let due = false;
const deliver = () => { due = false; for (const w of [...watchers]) { const l = w._l; if (l.length) { w._l = []; try { w._f.call(w, l, w); } catch (e) { uncaught(e); } } } };
const record = (type, target, more) => {
  for (const w of watchers) {
    let found = null;
    for (let n = target; n && !found; n = n.parentNode) { const o = w._on.get(n); if (o && (n === target || o.subtree) && o[type == 'childList' ? 'childList' : type] && (type != 'attributes' || !o.attributeFilter || o.attributeFilter.includes(more.attributeName))) found = o; }
    if (!found) continue;
    const r = Object.create(MutationRecord.prototype);
    Object.assign(r, { type, target, addedNodes: [], removedNodes: [], previousSibling: null, nextSibling: null, attributeName: null, attributeNamespace: null, oldValue: null }, more);
    if (type == 'attributes' && !found.attributeOldValue || type == 'characterData' && !found.characterDataOldValue) r.oldValue = null;
    w._l.push(r);
    if (!due) { due = true; queueMicrotask(deliver); }
  }
};
class MutationRecord {}
class MutationObserver {
  constructor(f) { if (typeof f != 'function') throw new TypeError("Failed to construct 'MutationObserver': parameter 1 is not of type 'Function'."); hide(this, { _f: f, _l: [], _on: new Map() }); }
  observe(n, o = {}) { if (!(n instanceof Node)) throw new TypeError("Failed to execute 'observe' on 'MutationObserver': parameter 1 is not of type 'Node'."); o = { ...o }; if (o.attributes === undefined && (o.attributeOldValue || o.attributeFilter)) o.attributes = true; if (o.characterData === undefined && o.characterDataOldValue) o.characterData = true; if (!o.childList && !o.attributes && !o.characterData) throw new TypeError("The options object must set at least one of 'attributes', 'characterData', or 'childList' to true."); if (!watchers.has(this)) { watchers.add(this); $.watch(1); } this._on.set(n, o); }
  disconnect() { if (watchers.delete(this)) $.watch(-1); this._on.clear(); this._l = []; }
  takeRecords() { const l = this._l; this._l = []; return l; }
}
const looking = new Set(); let look = 0;
const glance = () => { look = 0; for (const o of [...looking]) o._look(); };
const soon = () => { if (!look && looking.size) look = $.frame(glance); };
class ResizeObserver {
  constructor(f) { hide(this, { _f: f, _on: new Map() }); }
  observe(el, o) { if (!this._on.has(el)) this._on.set(el, null); looking.add(this); soon(); }
  unobserve(el) { this._on.delete(el); } disconnect() { this._on.clear(); looking.delete(this); }
  _look() { const l = []; for (const [el, old] of this._on) { const b = boxOf(el), s = G.getComputedStyle(el), p = k => parseFloat(s.getPropertyValue(k)) || 0; const w = b ? b[2] - b[5] - b[7] - p('padding-left') - p('padding-right') : 0, h = b ? b[3] - b[4] - b[6] - p('padding-top') - p('padding-bottom') : 0, k = w + ' ' + h; if (k === old) continue; this._on.set(el, k); const size = [{ inlineSize: w, blockSize: h }], whole = [{ inlineSize: b?.[2] ?? 0, blockSize: b?.[3] ?? 0 }]; l.push({ target: el, contentRect: rect(p('padding-left'), p('padding-top'), w, h), contentBoxSize: size, borderBoxSize: whole, devicePixelContentBoxSize: size }); } if (l.length) { try { this._f.call(this, l, this); } catch (e) { uncaught(e); } soon(); } }
}
class IntersectionObserver {
  constructor(f, o = {}) { hide(this, { _f: f, _on: new Map() }); this.root = o.root ?? null; this.rootMargin = o.rootMargin ?? '0px'; this.thresholds = [].concat(o.threshold ?? 0); }
  observe(el) { if (!this._on.has(el)) this._on.set(el, null); looking.add(this); soon(); }
  unobserve(el) { this._on.delete(el); } disconnect() { this._on.clear(); looking.delete(this); } takeRecords() { return []; }
  // The whole page is on paper, so all of it is seen.
  _look() { const l = []; for (const [el, old] of this._on) { if (old) continue; const r = el.getBoundingClientRect(), on = $.rects(el).length > 0; if (!on && old === false) continue; this._on.set(el, on); l.push({ target: el, isIntersecting: on, isVisible: on, intersectionRatio: on ? 1 : 0, boundingClientRect: r, intersectionRect: on ? r : rect(0, 0, 0, 0), rootBounds: rect(0, 0, $.width, Math.max($.height, $.page())), time: $.now() }); } if (l.length) try { this._f.call(this, l, this); } catch (e) { uncaught(e); } }
}
class PerformanceObserver { constructor() {} observe() {} disconnect() {} takeRecords() { return []; } static supportedEntryTypes = []; }

// --- Addresses
const SPECIAL = { 'http:': '80', 'https:': '443', 'ftp:': '21', 'ws:': '80', 'wss:': '443', 'file:': '' };
const enc = (s, keep) => s.replace(keep, c => encodeURIComponent(c));
const PATH = /[^\x21\x24-\x3b\x3d\x40-\x5f\x61-\x7a\x7c\x7e%]/gu, QUERY = /[^\x21\x24-\x26\x28-\x3b\x3d\x3f-\x7e%]/gu, HASH = /[^\x21\x23-\x3b\x3d\x3f-\x5f\x61-\x7e%]/gu;
const parse = (s, base) => {
  s = String(s).trim().replace(/[\t\n\r]/g, '');
  const m = /^([a-z][a-z\d+.-]*):/i.exec(s);
  let scheme = m?.[1].toLowerCase() + ':';
  if (!m || base && scheme == base.protocol && scheme in SPECIAL && !/^[^:]+:[/\\]/.test(s)) {
    if (!base) return null;
    if (m) s = s.slice(m[0].length);
    if (base.opaque) return s.startsWith('#') ? { ...base, hash: s.slice(1) } : null;
    const u = { ...base, hash: '' }, h = s.indexOf('#');
    if (h >= 0) { u.hash = enc(s.slice(h + 1), HASH); s = s.slice(0, h); }
    if (!s) return u;
    if (base.protocol in SPECIAL) s = s.replace(/\\/g, '/');
    if (s.startsWith('//')) return parse(base.protocol + s + (u.hash ? '#' + u.hash : ''));
    const q = s.indexOf('?'); u.search = q >= 0 ? enc(s.slice(q + 1), QUERY) : '';
    const p = q >= 0 ? s.slice(0, q) : s;
    if (p) u.pathname = dots(p.startsWith('/') ? p : base.pathname.replace(/[^/]*$/, '') + p);
    return u;
  }
  const u = { protocol: scheme, username: '', word: '', hostname: '', port: '', pathname: '', search: '', hash: '', opaque: false };
  s = s.slice(m[0].length);
  const h = s.indexOf('#'); if (h >= 0) { u.hash = enc(s.slice(h + 1), HASH); s = s.slice(0, h); }
  const q = s.indexOf('?'); if (q >= 0) { u.search = enc(s.slice(q + 1), QUERY); s = s.slice(0, q); }
  if (scheme in SPECIAL) s = '//' + s.replace(/\\/g, '/').replace(/^\/+/, scheme == 'file:' ? '/' : '');
  if (!s.startsWith('//')) { u.pathname = s.startsWith('/') ? dots(s) : s; u.opaque = !s.startsWith('/'); return u; }
  s = s.slice(2);
  const e = s.indexOf('/'); let host = e < 0 ? s : s.slice(0, e); u.pathname = e < 0 ? scheme in SPECIAL ? '/' : '' : dots(s.slice(e));
  const at = host.lastIndexOf('@'); if (at >= 0) { [u.username, u.word = ''] = host.slice(0, at).split(/:(.*)/s); host = host.slice(at + 1); }
  const p = /:(\d*)$/.exec(host); if (p) { host = host.slice(0, p.index); u.port = p[1] === SPECIAL[scheme] ? '' : p[1] && String(+p[1]); }
  u.hostname = host.toLowerCase();
  if (scheme in SPECIAL && scheme != 'file:' && (!host || /[\s<>^|%#]/.test(host))) return null;
  return u;
};
const dots = p => { const out = [], l = p.split('/'); l.shift(); l.forEach((s, i) => { const t = s.toLowerCase().replace(/%2e/g, '.'), last = i == l.length - 1; if (t == '..') { out.pop(); if (last) out.push(''); } else if (t == '.') { if (last) out.push(''); } else out.push(enc(s, PATH)); }); return '/' + out.join('/'); };
const form = s => encodeURIComponent(s).replace(/%20/g, '+').replace(/[!'()~]/g, c => '%' + c.charCodeAt(0).toString(16).toUpperCase());
const unform = s => { s = s.replace(/\+/g, ' '); try { return decodeURIComponent(s); } catch { return s; } };
class URLSearchParams {
  constructor(v = '') { hide(this, { _l: [], _u: null }); if (v && typeof v == 'object') { if (typeof v[Symbol.iterator] == 'function') for (const [a, b] of v) this._l.push([String(a), String(b)]); else for (const k in v) this._l.push([k, String(v[k])]); } else this._read(String(v)); }
  _read(s) { this._l = s.replace(/^\?/, '').split('&').filter(Boolean).map(p => { const i = p.indexOf('='); return i < 0 ? [unform(p), ''] : [unform(p.slice(0, i)), unform(p.slice(i + 1))]; }); }
  _w() { if (this._u) this._u.search = this.toString(); }
  append(k, v) { this._l.push([String(k), String(v)]); this._w(); } delete(k, v) { this._l = this._l.filter(p => p[0] !== String(k) || v !== undefined && p[1] !== String(v)); this._w(); }
  get(k) { return this._l.find(p => p[0] === String(k))?.[1] ?? null; } getAll(k) { return this._l.filter(p => p[0] === String(k)).map(p => p[1]); } has(k, v) { return this._l.some(p => p[0] === String(k) && (v === undefined || p[1] === String(v))); }
  set(k, v) { const i = this._l.findIndex(p => p[0] === String(k)); if (i < 0) this._l.push([String(k), String(v)]); else { this._l[i][1] = String(v); this._l = this._l.filter((p, n) => n <= i || p[0] !== String(k)); } this._w(); }
  sort() { this._l.sort((a, b) => a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0); this._w(); } get size() { return this._l.length; }
  forEach(f, s) { for (const [k, v] of this._l) f.call(s, v, k, this); } *keys() { for (const p of this._l) yield p[0]; } *values() { for (const p of this._l) yield p[1]; } *entries() { for (const p of this._l) yield [p[0], p[1]]; } [Symbol.iterator]() { return this.entries(); }
  toString() { return this._l.map(p => form(p[0]) + '=' + form(p[1])).join('&'); }
}
class URL {
  constructor(u, base) { let b = null; if (base !== undefined && base !== null) { b = parse(base); if (!b) throw new TypeError("Failed to construct 'URL': Invalid base URL"); } const p = parse(u, b); if (!p) throw new TypeError("Failed to construct 'URL': Invalid URL"); hide(this, { _p: p, _s: null }); }
  static canParse(u, b) { try { new URL(u, b); return true; } catch { return false; } } static parse(u, b) { try { return new URL(u, b); } catch { return null; } }
  static createObjectURL(b) { const u = `blob:${G.origin}/${G.crypto.randomUUID()}`; blobs.set(u, b); return u; } static revokeObjectURL(u) { blobs.delete(u); }
  get href() { const p = this._p; return p.protocol + (p.hostname || p.protocol == 'file:' ? '//' + (p.username ? p.username + (p.word ? ':' + p.word : '') + '@' : '') + this.host : '') + p.pathname + this.search + this.hash; } set href(v) { const p = parse(v); if (!p) throw new TypeError('Invalid URL'); this._p = p; }
  get origin() { return this._p.protocol in SPECIAL && this._p.protocol != 'file:' ? this._p.protocol + '//' + this.host : 'null'; }
  get host() { return this._p.hostname + (this._p.port ? ':' + this._p.port : ''); } set host(v) { [this._p.hostname, this._p.port = ''] = String(v).split(':'); }
  get search() { return this._p.search ? '?' + this._p.search : ''; } set search(v) { this._p.search = enc(String(v).replace(/^\?/, ''), QUERY); if (this._s) this._s._read(this._p.search); }
  get hash() { return this._p.hash ? '#' + this._p.hash : ''; } set hash(v) { this._p.hash = enc(String(v).replace(/^#/, ''), HASH); }
  get searchParams() { if (!this._s) { this._s = new URLSearchParams(this._p.search); hide(this._s, { _u: { set search(v) { u._p.search = v; } } }); const u = this; } return this._s; }
  toString() { return this.href; } toJSON() { return this.href; }
}
for (const [k, n] of [['protocol'], ['username'], ['pass' + 'word', 'word'], ['hostname'], ['port'], ['pathname']]) define(URL.prototype, k, { configurable: true, enumerable: true, get() { return this._p[n ?? k]; }, set(v) { this._p[n ?? k] = k == 'protocol' ? String(v).replace(/:?$/, ':') : k == 'pathname' ? dots(String(v).startsWith('/') ? String(v) : '/' + v) : String(v); } });
const blobs = new Map();
const home = /^[a-z][a-z\d+.-]*:/i.test($.path) ? $.path : 'file:///' + $.path.replace(/^\/+/, '');
const here = new URL(home);
const whole = u => { try { return new URL(u, document.baseURI).href; } catch { return String(u); } };
// The name that the program knows a file by.
const known = u => { u = String(u); if (home !== $.path && u.startsWith('file:///')) { u = u.slice(8).split(/[?#]/)[0]; try { u = decodeURIComponent(u); } catch {} } return u; };
class Location { get href() { return here.href; } set href(v) { this._go(v); } _go(v) { const u = new URL(v, here.href); if (u.href.split('#')[0] === here.href.split('#')[0]) { const old = here.href; here.hash = u.hash; if (old !== here.href) G.setTimeout(() => fire(G, 'hashchange', { oldURL: old, newURL: here.href }, kinds.HashChangeEvent), 0); } } assign(v) { this._go(v); } replace(v) { this._go(v); } reload() {} toString() { return here.href; } get ancestorOrigins() { return []; } }
for (const k of ['protocol', 'host', 'hostname', 'port', 'pathname', 'search', 'origin']) define(Location.prototype, k, { get() { return here[k]; }, set() {}, enumerable: true });
define(Location.prototype, 'hash', { get() { return here.hash; }, set(v) { this._go('#' + String(v).replace(/^#/, '')); }, enumerable: true });
const location = new Location();
let past = [null];
class History { get length() { return past.length; } get state() { return past.at(-1); } pushState(s, _, u) { past.push(s ?? null); if (u != null) this._u(u); } replaceState(s, _, u) { past[past.length - 1] = s ?? null; if (u != null) this._u(u); } _u(u) { const n = new URL(u, document.baseURI); here._p = n._p; here._s = null; } go(n) { if (n < 0) this.back(); } back() { if (past.length > 1) { past.pop(); G.setTimeout(() => fire(G, 'popstate', { state: this.state }, kinds.PopStateEvent), 0); } } forward() {} scrollRestoration = 'auto'; }

// --- Files
const bytes = v => typeof v == 'string' ? $.utf8(v) : v instanceof ArrayBuffer ? new Uint8Array(v) : ArrayBuffer.isView(v) ? new Uint8Array(v.buffer, v.byteOffset, v.byteLength) : v instanceof Blob ? v._b : $.utf8(String(v));
const joinBytes = l => { let n = 0; for (const b of l) n += b.length; const out = new Uint8Array(n); n = 0; for (const b of l) { out.set(b, n); n += b.length; } return out; };
const dataBytes = u => { const i = u.indexOf(','), b = u.slice(i + 1); if (/;base64$/i.test(u.slice(0, i))) { const s = G.atob(unescape(b)), out = new Uint8Array(s.length); for (let k = 0; k < s.length; k++) out[k] = s.charCodeAt(k); return out; } return $.utf8(decodeURIComponent(b)); };
class Blob {
  constructor(parts = [], o = {}) { hide(this, { _b: joinBytes(Array.from(parts, bytes)) }); this.type = String(o?.type ?? '').toLowerCase(); }
  get size() { return this._b.length; } text() { return Promise.resolve($.decode(this._b)); } arrayBuffer() { return Promise.resolve(this._b.slice().buffer); } bytes() { return Promise.resolve(this._b.slice()); }
  slice(a, b, t = '') { return new Blob([this._b.slice(a, b)], { type: t }); } stream() { return streamOf(this._b); }
}
class File extends Blob { constructor(p, n, o = {}) { super(p, o); this.name = String(n); this.lastModified = o.lastModified ?? Date.now(); this.webkitRelativePath = ''; } }
class FileReader extends EventTarget {
  readyState = 0; result = null; error = null;
  _go(b, f) { this.readyState = 1; $.timer(() => { this.result = f(b._b); this.readyState = 2; fire(this, 'load', { loaded: b.size, total: b.size }, ProgressEvent); fire(this, 'loadend', {}, ProgressEvent); }, 0); }
  readAsText(b) { this._go(b, $.decode); } readAsArrayBuffer(b) { this._go(b, x => x.slice().buffer); } readAsBinaryString(b) { this._go(b, latin); } readAsDataURL(b) { this._go(b, x => `data:${b.type || 'application/octet-stream'};base64,${G.btoa(latin(x))}`); } abort() {}
}
handlers(FileReader.prototype, 'load loadend loadstart progress error abort'); Object.assign(FileReader, { EMPTY: 0, LOADING: 1, DONE: 2 });
const latin = b => { let s = ''; for (let i = 0; i < b.length; i += 8192) s += String.fromCharCode(...b.subarray(i, i + 8192)); return s; };
class FormData {
  constructor(f) { hide(this, { _l: [] }); if (f) for (const e of f.elements) { if (!e.name || e.disabled || /^(button|submit|reset|file)$/.test(e.type) || /^(checkbox|radio)$/.test(e.type) && !e.checked) continue; if (e.localName == 'select') for (const o of e.selectedOptions) this._l.push([e.name, o.value]); else if (e.localName != 'fieldset') this._l.push([e.name, e.value]); } }
  append(k, v, n) { this._l.push([String(k), v instanceof Blob ? v instanceof File && !n ? v : new File([v], n ?? 'blob', { type: v.type }) : String(v)]); } set(k, v, n) { this.delete(k); this.append(k, v, n); } delete(k) { this._l = this._l.filter(p => p[0] !== String(k)); } get(k) { return this._l.find(p => p[0] === String(k))?.[1] ?? null; } getAll(k) { return this._l.filter(p => p[0] === String(k)).map(p => p[1]); } has(k) { return this._l.some(p => p[0] === String(k)); }
  forEach(f, s) { for (const [k, v] of this._l) f.call(s, v, k, this); } *entries() { for (const p of this._l) yield [...p]; } *keys() { for (const p of this._l) yield p[0]; } *values() { for (const p of this._l) yield p[1]; } [Symbol.iterator]() { return this.entries(); }
}
class Headers {
  constructor(h) { hide(this, { _m: new Map() }); if (h) for (const [k, v] of typeof h[Symbol.iterator] == 'function' ? h : Object.entries(h)) this.append(k, v); }
  append(k, v) { k = String(k).toLowerCase(); const o = this._m.get(k); this._m.set(k, o === undefined ? String(v).trim() : o + ', ' + String(v).trim()); } set(k, v) { this._m.set(String(k).toLowerCase(), String(v).trim()); } get(k) { return this._m.get(String(k).toLowerCase()) ?? null; } has(k) { return this._m.has(String(k).toLowerCase()); } delete(k) { this._m.delete(String(k).toLowerCase()); } getSetCookie() { return []; }
  forEach(f, s) { for (const [k, v] of this) f.call(s, v, k, this); } entries() { return [...this._m].sort((a, b) => a[0] < b[0] ? -1 : 1)[Symbol.iterator](); } *keys() { for (const p of this) yield p[0]; } *values() { for (const p of this) yield p[1]; } [Symbol.iterator]() { return this.entries(); }
}
const streamOf = b => { let done = false; const s = new ReadableStream({ pull(c) { if (!done) { done = true; if (b.length) c.enqueue(b); c.close(); } } }); return s; };
class ReadableStream {
  constructor(src = {}) { const q = [], wait = []; let end = false, bad; const c = { enqueue(v) { const w = wait.shift(); if (w) w[0]({ value: v, done: false }); else q.push(v); }, close() { end = true; for (const w of wait.splice(0)) w[0]({ value: undefined, done: true }); }, error(e) { bad = [e]; for (const w of wait.splice(0)) w[1](e); }, desiredSize: 1 }; this.locked = false; hide(this, { _read: async () => { if (q.length) return { value: q.shift(), done: false }; if (bad) throw bad[0]; if (end) return { value: undefined, done: true }; const p = new Promise((a, b) => wait.push([a, b])); await src.pull?.(c); return p; }, _src: src }); src.start?.(c); }
  getReader() { this.locked = true; return { read: () => this._read(), releaseLock: () => { this.locked = false; }, cancel: async r => this._src.cancel?.(r), closed: Promise.resolve() }; } cancel(r) { return Promise.resolve(this._src.cancel?.(r)); }
  async *[Symbol.asyncIterator]() { for (;;) { const r = await this._read(); if (r.done) return; yield r.value; } }
  pipeThrough(t) { const s = this; (async () => { const w = t.writable.getWriter(); for await (const c of s) await w.write(c); await w.close(); })().catch(noop); return t.readable; } tee() { return [this, this]; }
}
const pack = b => { // The bytes of a body and their type.
  if (b == null) return [null, null];
  if (typeof b == 'string') return [$.utf8(b), 'text/plain;charset=UTF-8'];
  if (b instanceof URLSearchParams) return [$.utf8(b.toString()), 'application/x-www-form-urlencoded;charset=UTF-8'];
  if (b instanceof Blob) return [b._b, b.type || null];
  if (b instanceof FormData) { const m = '----MuCraftForm' + Math.random().toString(36).slice(2), l = []; for (const [k, v] of b._l) { l.push($.utf8(`--${m}\r\nContent-Disposition: form-data; name="${k}"${v instanceof File ? `; filename="${v.name}"\r\nContent-Type: ${v.type || 'application/octet-stream'}` : ''}\r\n\r\n`), bytes(v), $.utf8('\r\n')); } l.push($.utf8(`--${m}--\r\n`)); return [joinBytes(l), 'multipart/form-data; boundary=' + m]; }
  return [bytes(b), null];
};
class Body {
  _init(b) { const [d, t] = pack(b instanceof ReadableStream ? null : b); hide(this, { _d: d, _s: b instanceof ReadableStream ? b : null }); this.bodyUsed = false; if (t && !this.headers.has('content-type')) this.headers.set('content-type', t); }
  get body() { return this._s ?? (this._d ? this._s = streamOf(this._d) : null); }
  async _all() { if (this.bodyUsed) throw new TypeError('body stream already read'); this.bodyUsed = true; if (this._d) return this._d; if (!this._s) return new Uint8Array(); const l = []; for await (const c of this._s) l.push(bytes(c)); return joinBytes(l); }
  async text() { return $.decode(await this._all()).replace(/^\uFEFF/, ''); } async json() { return JSON.parse(await this.text()); } async arrayBuffer() { return (await this._all()).slice().buffer; } async bytes() { return (await this._all()).slice(); } async blob() { return new Blob([await this._all()], { type: this.headers.get('content-type') ?? '' }); }
  async formData() { const f = new FormData(); for (const [k, v] of new URLSearchParams(await this.text())) f.append(k, v); return f; }
}
class Request extends Body {
  constructor(u, o = {}) { super(); const r = u instanceof Request ? u : null; this.url = r ? r.url : whole(u); this.method = (o.method ?? r?.method ?? 'GET').toUpperCase(); this.headers = new Headers(o.headers ?? r?.headers); this.signal = o.signal ?? r?.signal ?? new AbortSignal(); this.credentials = o.credentials ?? 'same-origin'; this.mode = o.mode ?? 'cors'; this.cache = o.cache ?? 'default'; this.redirect = o.redirect ?? 'follow'; this.referrer = 'about:client'; this.destination = ''; this._init(o.body ?? r?._d ?? null); }
  clone() { return new Request(this); }
}
class Response extends Body {
  constructor(b = null, o = {}) { super(); this.status = o.status ?? 200; this.statusText = o.statusText ?? ''; this.headers = new Headers(o.headers); this.ok = this.status >= 200 && this.status < 300; this.type = 'default'; this.url = ''; this.redirected = false; this._init(b); }
  clone() { const r = new Response(this._d, this); r.url = this.url; r.type = this.type; return r; }
  static json(v, o = {}) { return new Response(JSON.stringify(v), { ...o, headers: { 'content-type': 'application/json', ...o.headers } }); } static error() { const r = new Response(); r.type = 'error'; r.status = 0; return r; } static redirect(u, s = 302) { return new Response(null, { status: s, headers: { location: u } }); }
}
// Answers: status, headers, bytes, address; null when there is none.
const ask = (method, url, headers, body, f) => {
  if (url.startsWith('data:')) { let b; try { b = [200, [['content-type', url.slice(5, url.indexOf(',')).replace(/;base64$/, '') || 'text/plain']], dataBytes(url).buffer, url]; } catch { b = null; } $.timer(() => f(b), 0); return; }
  if (url.startsWith('blob:')) { const b = blobs.get(url); $.timer(() => f(b ? [200, [['content-type', b.type], ['content-length', b.size]], b._b.slice().buffer, url] : null), 0); return; }
  $.ask(method, known(url).split('#')[0], headers, body, f);
};
const fetch = (u, o) => new Promise((yes, no) => {
  const r = new Request(u, o), s = r.signal;
  if (s.aborted) return no(s.reason);
  s.addEventListener('abort', () => no(s.reason));
  ask(r.method, r.url, [...r.headers], r._d, a => { if (!a) return no(new TypeError('Failed to fetch')); const x = new Response(a[0] == 204 || a[0] == 304 ? null : a[2], { status: a[0], headers: a[1], statusText: TEXTS[a[0]] ?? '' }); x.url = a[3] || r.url; x.type = 'basic'; yes(x); });
});
const TEXTS = { 200: 'OK', 201: 'Created', 202: 'Accepted', 204: 'No Content', 304: 'Not Modified', 400: 'Bad Request', 401: 'Unauthorized', 403: 'Forbidden', 404: 'Not Found', 405: 'Method Not Allowed', 409: 'Conflict', 500: 'Internal Server Error', 502: 'Bad Gateway', 503: 'Service Unavailable' };
class XMLHttpRequestEventTarget extends EventTarget {}
handlers(XMLHttpRequestEventTarget.prototype, 'loadstart progress abort error load timeout loadend');
class XMLHttpRequestUpload extends XMLHttpRequestEventTarget {}
class XMLHttpRequest extends XMLHttpRequestEventTarget {
  constructor() { super(); hide(this, { _h: [], _a: null, _n: 0 }); this.readyState = 0; this.status = 0; this.statusText = ''; this.responseURL = ''; this.responseType = ''; this.timeout = 0; this.withCredentials = false; this.upload = new XMLHttpRequestUpload(); }
  open(m, u, async = true) { this._m = String(m).toUpperCase(); this._u = whole(u); this._async = async !== false; this._h = []; this._a = null; this._n++; this.status = 0; this._to(1); }
  setRequestHeader(k, v) { if (this.readyState != 1) throw new DOMException("Failed to execute 'setRequestHeader' on 'XMLHttpRequest': The object's state must be OPENED.", 'InvalidStateError'); this._h.push([String(k), String(v)]); }
  _to(s) { this.readyState = s; fire(this, 'readystatechange'); }
  _end(a) { this._a = a; if (a) { this.status = a[0]; this.statusText = TEXTS[a[0]] ?? ''; this.responseURL = a[3] || this._u; this._to(2); this._to(3); } this._to(4); const o = { loaded: a?.[2].byteLength ?? 0, total: a?.[2].byteLength ?? 0, lengthComputable: !!a }; if (a) fire(this, 'progress', o, ProgressEvent); fire(this, a ? 'load' : 'error', o, ProgressEvent); fire(this, 'loadend', o, ProgressEvent); }
  send(b = null) { if (this.readyState != 1) throw new DOMException("Failed to execute 'send' on 'XMLHttpRequest': The object's state must be OPENED.", 'InvalidStateError'); const [d, t] = pack(b instanceof Document ? new XMLSerializer().serializeToString(b) : b); if (t && !this._h.some(h => h[0].toLowerCase() == 'content-type')) this._h.push(['Content-Type', t]); const n = this._n; if (!this._async) { const r = this._u.startsWith('data:') ? [200, [], dataBytes(this._u).buffer, this._u] : $.read(known(this._u)); if (!r) { this._to(4); throw new DOMException(`Failed to execute 'send' on 'XMLHttpRequest': Failed to load '${this._u}'.`, 'NetworkError'); } this._end(r); return; } fire(this, 'loadstart', {}, ProgressEvent); ask(this._m, this._u, this._h, d, a => { if (n === this._n) this._end(a); }); }
  abort() { if (this.readyState > 1 || this._h) { this._n++; if (this.readyState && this.readyState < 4) { this.readyState = 4; fire(this, 'readystatechange'); fire(this, 'abort', {}, ProgressEvent); fire(this, 'loadend', {}, ProgressEvent); } this.readyState = 0; } }
  getResponseHeader(k) { const l = this._a?.[1].filter(h => h[0].toLowerCase() == String(k).toLowerCase()).map(h => h[1]); return l?.length ? l.join(', ') : null; } getAllResponseHeaders() { return (this._a?.[1] ?? []).map(h => `${h[0].toLowerCase()}: ${h[1]}\r\n`).join(''); } overrideMimeType() {}
  get responseText() { return this._a ? this._t ??= $.decode(this._a[2]).replace(/^\uFEFF/, '') : ''; }
  get response() { if (this.readyState < 4 || !this._a) return this.responseType == '' || this.responseType == 'text' ? '' : null; switch (this.responseType) { case 'json': try { return JSON.parse($.decode(this._a[2])); } catch { return null; } case 'arraybuffer': return this._a[2]; case 'blob': return new Blob([this._a[2]], { type: this.getResponseHeader('content-type') ?? '' }); case 'document': return this.responseXML; default: return this.responseText; } }
  get responseXML() { return this._a ? new DOMParser().parseFromString(this.responseText, 'text/html') : null; }
}
Object.entries({ UNSENT: 0, OPENED: 1, HEADERS_RECEIVED: 2, LOADING: 3, DONE: 4 }).forEach(([k, v]) => { XMLHttpRequest[k] = XMLHttpRequest.prototype[k] = v; });
handlers(XMLHttpRequest.prototype, 'readystatechange');
class DOMParser {
  parseFromString(s, type = 'text/html') {
    const d = $.make('document', '');
    if (/xml/.test(type)) { // Elements of XML by themselves, without those of HTML around.
      const t = $.create('template'), svg = /^\s*(<\?[^>]*>\s*)?(<!--[\s\S]*?-->\s*|<!DOCTYPE[^>]*>\s*)*<svg/i.test(s);
      if (svg) { t.innerHTML = s.replace(/<\?[^>]*>|<!DOCTYPE[^>]*>/gi, ''); const e = t.content.querySelector('svg'); if (e) d.appendChild(e); return d; }
      const stack = [d]; for (const m of s.matchAll(/<!\[CDATA\[([\s\S]*?)\]\]>|<!--([\s\S]*?)-->|<\?[\s\S]*?\?>|<!DOCTYPE[^>]*>|<\/([^\s>]+)\s*>|<([^\s/>]+)((?:\s+[^\s=>/]+\s*=\s*(?:"[^"]*"|'[^']*'))*)\s*(\/?)>|([^<]+)/gi)) {
        const top = stack.at(-1), text = x => x.replace(/&(#x?[\da-f]+|\w+);/gi, (a, e) => e[0] == '#' ? String.fromCodePoint(e[1] == 'x' ? parseInt(e.slice(2), 16) : +e.slice(1)) : { lt: '<', gt: '>', amp: '&', quot: '"', apos: "'" }[e] ?? a);
        if (m[1] !== undefined) top.appendChild($.text(m[1])); else if (m[2] !== undefined) top.appendChild($.make('comment', m[2])); else if (m[3]) { if (stack.length > 1) stack.pop(); } else if (m[4]) { const e = $.createNS('', m[4]); for (const [, k, v] of m[5].matchAll(/([^\s=]+)\s*=\s*("[^"]*"|'[^']*')/g)) e.setAttribute(k, text(v.slice(1, -1))); top.appendChild(e); if (!m[6]) stack.push(e); } else if (m[7] && stack.length > 1) top.appendChild($.text(text(m[7])));
      }
      return d;
    }
    $.fill(d, String(s)); return d;
  }
}
class XMLSerializer { serializeToString(n) { if (n.nodeType == 9) n = n.documentElement; const s = n.nodeType == 1 ? n.outerHTML : n.textContent, ns = n.namespaceURI; return n.nodeType == 1 && ns && !n.hasAttribute('xmlns') ? s.replace(/^<[^\s/>]+/, m => `${m} xmlns="${ns}"`) : s; } }
class TextEncoder { get encoding() { return 'utf-8'; } encode(s = '') { return $.utf8(String(s)); } encodeInto(s, to) { const b = $.utf8(s); to.set(b.subarray(0, to.length)); return { read: s.length, written: Math.min(b.length, to.length) }; } }
class TextDecoder { constructor(n = 'utf-8') { this.encoding = String(n).toLowerCase().replace(/^utf8$/, 'utf-8'); this.fatal = this.ignoreBOM = false; } decode(b) { if (b === undefined) return ''; b = bytes(b); return /^(iso-8859-1|latin1|ascii|windows-1252)$/.test(this.encoding) ? latin(b) : this.encoding == 'utf-16le' ? String.fromCharCode(...new Uint16Array(b.slice().buffer)) : $.decode(b).replace(/^\uFEFF/, ''); } }
class Storage { getItem(k) { const m = own.get(this); return m.has(String(k)) ? m.get(String(k)) : null; } setItem(k, v) { own.get(this).set(String(k), String(v)); } removeItem(k) { own.get(this).delete(String(k)); } clear() { own.get(this).clear(); } key(i) { return [...own.get(this).keys()][i] ?? null; } get length() { return own.get(this).size; } }
const storage = () => { const s = new Storage(), m = new Map(); own.set(s, m); const p = new Proxy(s, { get: (t, k) => k in t ? typeof t[k] == 'function' ? t[k].bind(t) : Reflect.get(t, k, t) : m.get(k), set: (t, k, v) => { m.set(String(k), String(v)); return true; }, has: (t, k) => k in t || m.has(k), deleteProperty: (t, k) => { m.delete(k); return true; }, ownKeys: () => [...m.keys()], getOwnPropertyDescriptor: (t, k) => m.has(k) ? { value: m.get(k), enumerable: true, configurable: true, writable: true } : undefined }); own.set(p, m); return p; };
class MessagePort extends EventTarget { postMessage(d) { const o = this._o; if (o) $.timer(() => fire(o, 'message', { data: d }, MessageEvent), 0); } start() {} close() { this._o = null; } }
handlers(MessagePort.prototype, 'message messageerror');
class MessageChannel { constructor() { this.port1 = new MessagePort(); this.port2 = new MessagePort(); hide(this.port1, { _o: this.port2 }); hide(this.port2, { _o: this.port1 }); } }
class BroadcastChannel extends EventTarget { constructor(n) { super(); this.name = n; } postMessage() {} close() {} } handlers(BroadcastChannel.prototype, 'message');
class WebSocket extends EventTarget { constructor(u) { super(); this.url = u; this.readyState = 0; this.protocol = ''; this.bufferedAmount = 0; $.timer(() => { this.readyState = 3; fire(this, 'error'); fire(this, 'close', { code: 1006 }, kinds.CloseEvent); }, 0); } send() {} close() {} } handlers(WebSocket.prototype, 'open message error close'); Object.assign(WebSocket, { CONNECTING: 0, OPEN: 1, CLOSING: 2, CLOSED: 3 });
class EventSource extends EventTarget { constructor(u) { super(); this.url = u; this.readyState = 2; } close() {} } handlers(EventSource.prototype, 'open message error');
class Worker extends EventTarget { constructor() { super(); $.timer(() => fire(this, 'error', {}, ErrorEvent), 0); } postMessage() {} terminate() {} } handlers(Worker.prototype, 'message error');
class FontFace { constructor(family, src, o = {}) { Object.assign(this, { family, status: 'unloaded', weight: 'normal', style: 'normal', stretch: 'normal', display: 'auto' }, o); hide(this, { _s: src }); } load() { this.status = 'loaded'; return Promise.resolve(this); } get loaded() { return Promise.resolve(this); } }
const fonts = Object.assign(new EventTarget(), { status: 'loaded', add(f) { if (typeof f._s == 'string') { const s = $.create('style'); s.textContent = `@font-face { font-family: ${JSON.stringify(f.family.replace(/^["']|["']$/g, ''))}; src: ${f._s}; font-weight: ${f.weight}; font-style: ${f.style} }`; document.head?.append(s); } return this; }, delete: () => false, clear: noop, has: () => false, check: () => true, load: () => Promise.resolve([]), forEach: noop, size: 0, [Symbol.iterator]: function* () {} });
define(fonts, 'ready', { get: () => Promise.resolve(fonts) });

const clone = (v, seen = new Map()) => {
  if (typeof v == 'function' || typeof v == 'symbol') throw new DOMException(`${String(v)} could not be cloned.`, 'DataCloneError');
  if (v === null || typeof v != 'object') return v;
  if (seen.has(v)) return seen.get(v);
  if (v instanceof Node) throw new DOMException('An object could not be cloned.', 'DataCloneError');
  let o; const put = x => { seen.set(v, x); return x; };
  if (Array.isArray(v)) { o = put(new Array(v.length)); for (const k of Object.keys(v)) o[k] = clone(v[k], seen); return o; }
  if (v instanceof Date) return put(new Date(+v)); if (v instanceof RegExp) return put(new RegExp(v)); if (v instanceof Map) { o = put(new Map()); for (const [a, b] of v) o.set(clone(a, seen), clone(b, seen)); return o; } if (v instanceof Set) { o = put(new Set()); for (const a of v) o.add(clone(a, seen)); return o; }
  if (v instanceof ArrayBuffer) return put(v.slice(0)); if (ArrayBuffer.isView(v)) return put(v instanceof DataView ? new DataView(v.buffer.slice(0), v.byteOffset, v.byteLength) : new v.constructor(v)); if (v instanceof Error) { o = put(new (G[v.name] ?? Error)(v.message)); o.stack = v.stack; return o; } if (v instanceof Blob) return v; if (/Boolean|Number|String/.test(Object.prototype.toString.call(v))) return Object(v.valueOf());
  o = put({}); for (const k of Object.keys(v)) o[k] = clone(v[k], seen); return o;
};
const CSS = { escape: s => String(s).replace(/^(-?)(\d)|[^\w\u0080-\uffff-]|^-$/g, (m, a, d) => d !== undefined ? `${a}\\3${d} ` : m == '\0' ? '\ufffd' : /[\x01-\x1f\x7f]/.test(m) ? `\\${m.charCodeAt(0).toString(16)} ` : '\\' + m), supports: (n, v) => { if (v === undefined) { const m = /^\(?\s*([\w-]+)\s*:\s*(.*?)\s*\)?$/.exec(n); return m ? $.supports(m[1], m[2]) : /^selector\(/.test(n); } return $.supports(String(n), String(v)); }, px: v => ({ value: v, unit: 'px', toString: () => v + 'px' }), registerProperty: noop };

// --- The window
const scroll = { x: 0, y: 0 };
class Window extends EventTarget {}
Object.setPrototypeOf(G, Window.prototype);
class MediaQueryList extends EventTarget { constructor(q) { super(); this.media = q; } get matches() { return $.media(this.media); } addListener(f) { this.addEventListener('change', f); } removeListener(f) { this.removeEventListener('change', f); } } handlers(MediaQueryList.prototype, 'change');
class Navigator { get userAgent() { return 'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36'; } get appVersion() { return this.userAgent.slice(8); } get appName() { return 'Netscape'; } get appCodeName() { return 'Mozilla'; } get product() { return 'Gecko'; } get platform() { return 'Linux x86_64'; } get vendor() { return 'Google Inc.'; } get language() { return 'en-US'; } get languages() { return ['en-US']; } get onLine() { return true; } get cookieEnabled() { return true; } get hardwareConcurrency() { return 4; } get deviceMemory() { return 8; } get maxTouchPoints() { return 0; } get webdriver() { return true; } get doNotTrack() { return null; } get plugins() { return []; } get mimeTypes() { return []; } get userActivation() { return { isActive: false, hasBeenActive: false }; } get clipboard() { return { writeText: () => Promise.resolve(), readText: () => Promise.resolve('') }; } get permissions() { return { query: () => Promise.resolve({ state: 'denied', addEventListener: noop }) }; } sendBeacon() { return true; } javaEnabled() { return false; } vibrate() { return false; } getGamepads() { return []; } }
const performance = Object.assign(new EventTarget(), { timeOrigin: Date.now(), now: () => $.now(), mark: n => ({ name: n, startTime: $.now(), duration: 0, entryType: 'mark', detail: null }), measure: n => ({ name: n, startTime: 0, duration: 0, entryType: 'measure', detail: null }), clearMarks: noop, clearMeasures: noop, clearResourceTimings: noop, setResourceTimingBufferSize: noop, getEntries: () => [], getEntriesByName: () => [], getEntriesByType: () => [], timing: { navigationStart: Date.now() }, navigation: { type: 0 }, toJSON() { return {}; } });
const times = {}, counts = {};
const log = (level, ...a) => $.console(level, ...a);
const console = {};
for (const [k, v] of [['log', 'log'], ['info', 'info'], ['debug', 'debug'], ['warn', 'warning'], ['error', 'error'], ['dir', 'dir'], ['dirxml', 'dirxml'], ['table', 'table'], ['trace', 'trace'], ['group', 'startGroup'], ['groupCollapsed', 'startGroupCollapsed']]) console[k] = { [k]: (...a) => log(v, ...a) }[k];
Object.assign(console, { groupEnd: noop, clear: noop, assert: (c, ...a) => { if (!c) log('assert', 'Assertion failed:', ...a); }, count: (n = 'default') => log('count', `${n}: ${counts[n] = (counts[n] ?? 0) + 1}`), countReset: n => { counts[n ?? 'default'] = 0; }, time: (n = 'default') => { times[n] = $.now(); }, timeEnd: (n = 'default') => log('timeEnd', `${n}: ${$.now() - times[n]} ms`), timeLog: (n = 'default') => log('log', `${n}: ${$.now() - times[n]} ms`), timeStamp: noop, profile: noop, profileEnd: noop });
const matches = q => new MediaQueryList(String(q));
const crypto = { getRandomValues: a => { const b = new Uint8Array(a.buffer, a.byteOffset, a.byteLength); for (let i = 0; i < b.length; i++) b[i] = Math.random() * 256; return a; }, randomUUID: () => 'xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx'.replace(/[xy]/g, c => (c == 'x' ? Math.random() * 16 | 0 : Math.random() * 4 | 8).toString(16)), subtle: {} };
const B64 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
const timer = again => (f, ms = 0, ...a) => $.timer(typeof f == 'function' ? f : String(f), ms, again, ...a);
const everything = {
  window: G, self: G, top: G, parent: G, frames: G, document: null, navigator: new Navigator(), history: new History(), screen: { width: 1920, height: 1080, availWidth: 1920, availHeight: 1080, availLeft: 0, availTop: 0, colorDepth: 24, pixelDepth: 24, orientation: { type: 'landscape-primary', angle: 0, addEventListener: noop } },
  innerWidth: $.width, innerHeight: $.height, outerWidth: $.width, outerHeight: $.height, devicePixelRatio: 1, screenX: 0, screenY: 0, screenLeft: 0, screenTop: 0, name: '', status: '', defaultStatus: '', closed: false, opener: null, length: 0, frameElement: null, isSecureContext: true, crossOriginIsolated: false, external: {}, origin: here.origin,
  locationbar: { visible: true }, menubar: { visible: true }, personalbar: { visible: true }, scrollbars: { visible: true }, statusbar: { visible: true }, toolbar: { visible: true }, visualViewport: Object.assign(new EventTarget(), { width: $.width, height: $.height, scale: 1, offsetLeft: 0, offsetTop: 0, pageLeft: 0, pageTop: 0 }),
  performance, console, crypto, CSS, localStorage: storage(), sessionStorage: storage(), customElements: new CustomElementRegistry(), indexedDB: undefined, caches: undefined, chrome: {}, speechSynthesis: undefined, trustedTypes: undefined,
  setTimeout: timer(false), setInterval: timer(true), clearTimeout: i => $.clear(i), clearInterval: i => $.clear(i), setImmediate: undefined, requestAnimationFrame: f => $.frame(f), cancelAnimationFrame: i => $.clear(i), requestIdleCallback: f => $.timer(() => f({ didTimeout: false, timeRemaining: () => 50 }), 1), cancelIdleCallback: i => $.clear(i),
  queueMicrotask: f => { Promise.resolve().then(() => { try { f(); } catch (e) { uncaught(e); } }); }, structuredClone: v => clone(v), reportError: e => uncaught(e),
  fetch, matchMedia: matches, getComputedStyle: el => { if (!(el instanceof Element)) throw new TypeError("Failed to execute 'getComputedStyle' on 'Window': parameter 1 is not of type 'Element'."); return styleOf(el, true); }, getSelection: () => selection,
  postMessage: (d, o) => { const v = clone(d); $.timer(() => fire(G, 'message', { data: v, origin: here.origin, source: G }, MessageEvent), 0); },
  scrollTo: (x, y) => { if (typeof x == 'object') { y = x?.top; x = x?.left; } scroll.x = +x || 0; scroll.y = Math.max(0, Math.min(+y || 0, $.page() - $.height)); $.timer(() => fire(document, 'scroll', { bubbles: true }), 0); }, scrollBy: (x, y) => G.scrollTo(scroll.x + (typeof x == 'object' ? x.left ?? 0 : x), scroll.y + (typeof x == 'object' ? x.top ?? 0 : y)),
  alert: noop, confirm: () => false, prompt: () => null, print: noop, open: () => null, close: noop, stop: noop, focus: noop, blur: noop, moveTo: noop, moveBy: noop, resizeTo: noop, resizeBy: noop, captureEvents: noop, releaseEvents: noop, find: () => false,
  btoa: s => { s = String(s); let o = ''; for (let i = 0; i < s.length; i += 3) { const [a, b, c] = [s.charCodeAt(i), s.charCodeAt(i + 1), s.charCodeAt(i + 2)]; if (a > 255 || b > 255 || c > 255) throw new DOMException("Failed to execute 'btoa' on 'Window': The string to be encoded contains characters outside of the Latin1 range.", 'InvalidCharacterError'); o += B64[a >> 2] + B64[(a & 3) << 4 | b >> 4] + (i + 1 < s.length ? B64[(b & 15) << 2 | c >> 6] : '=') + (i + 2 < s.length ? B64[c & 63] : '='); } return o; },
  atob: s => { s = String(s).replace(/[\t\n\f\r ]/g, '').replace(/==?$/, ''); let o = [], n = 0, k = 0; for (const c of s) { const v = B64.indexOf(c); if (v < 0) throw new DOMException("Failed to execute 'atob' on 'Window': The string to be decoded is not correctly encoded.", 'InvalidCharacterError'); n = n << 6 | v; k += 6; if (k >= 8) { k -= 8; o.push(n >> k & 255); n &= (1 << k) - 1; } } let r = ''; for (let i = 0; i < o.length; i += 8192) r += String.fromCharCode(...o.slice(i, i + 8192)); return r; },
  createImageBitmap: async s => { if (s instanceof Blob) { const i = $.create('img'); i.src = await new Promise(r => { const f = new FileReader(); f.onload = () => r(f.result); f.readAsDataURL(s); }); i.close = noop; return i; } return s; },
};
define(everything, 'scrollX', { get: () => scroll.x, enumerable: true }); define(everything, 'scrollY', { get: () => scroll.y, enumerable: true }); define(everything, 'pageXOffset', { get: () => scroll.x, enumerable: true }); define(everything, 'pageYOffset', { get: () => scroll.y, enumerable: true });
define(everything, 'location', { get: () => location, set: v => { location._go(v); }, enumerable: true }); define(everything, 'event', { get: () => undefined, enumerable: true });
const types = {
  Event, ...kinds, EventTarget, AbortSignal, AbortController, DOMException, Node, NodeList, HTMLCollection, CharacterData, Text, Comment, DocumentType, DocumentFragment, ShadowRoot, Attr, NamedNodeMap, DOMTokenList, CSSStyleDeclaration, DOMRectReadOnly, DOMRect, DOMPoint, DOMMatrix, DOMMatrixReadOnly: DOMMatrix, WebKitCSSMatrix: DOMMatrix, Element, HTMLElement, ...HTML,
  SVGElement, SVGGraphicsElement, SVGSVGElement, SVGGeometryElement, SVGPathElement, SVGTextContentElement, MathMLElement, CanvasRenderingContext2D, TextMetrics, ImageData, Path2D, OffscreenCanvas, CSSRule, StyleSheet, CSSStyleSheet, Document, HTMLDocument, XMLDocument, NodeFilter, TreeWalker, NodeIterator, Range, Selection, CustomElementRegistry, MutationRecord, MutationObserver, ResizeObserver, IntersectionObserver, PerformanceObserver,
  URL, URLSearchParams, Location, History, Blob, File, FileReader, FormData, Headers, ReadableStream, Request, Response, XMLHttpRequestEventTarget, XMLHttpRequestUpload, XMLHttpRequest, DOMParser, XMLSerializer, TextEncoder, TextDecoder, Storage, MessagePort, MessageChannel, BroadcastChannel, WebSocket, EventSource, Worker, FontFace, Window, MediaQueryList, Navigator,
};
for (const [n, c] of Object.entries(types)) if (c.prototype && !(n in Object)) define(c.prototype, Symbol.toStringTag, { value: n, configurable: true });

// --- What the program calls
let pending = 0, finished = false, later = [], maps = { imports: {}, scopes: {} };
const JS = /^\s*(?:text|application)\/(?:x-)?(?:java|ecma|j)script|^\s*$|^module$/i;
const check = () => { if (state == 'interactive' && !pending) { pending = -1; $.timer(() => { state = 'complete'; fire(document, 'readystatechange'); fire(G, 'load'); fire(G, 'pageshow', {}, kinds.PageTransitionEvent); finished = true; }, 0); } };
const held = f => { pending++; return (...a) => { try { f(...a); } finally { if (pending > 0) pending--; check(); } }; };
const execute = (el, text, name) => { const old = current; current = el; try { $.exec(text, name); } finally { current = old; } };
const module = (el, text, name) => { let p; try { p = $.module(text, name); } catch (e) { uncaught(e); if (el.src) fire(el, 'error'); return; } p.then(() => { if (el.src) fire(el, 'load'); }, uncaught); };
let inline = 0;
const isScript = el => { const t = el.getAttribute('type'); return t === null ? JS.test(el.getAttribute('language') ? 'text/' + el.getAttribute('language') : '') : JS.test(t); };
const source = el => { const s = el.namespaceURI?.endsWith('svg') ? el.getAttribute('href') ?? el.getAttribute('xlink:href') : el.getAttribute('src'); return s ? whole(s) : ''; };
const start = (el, parser) => {
  if ($.done(el)) return;
  if (el.getAttribute('type')?.trim().toLowerCase() == 'importmap') { $.done(el, true); try { const m = JSON.parse(el.textContent); Object.assign(maps.imports, m.imports); Object.assign(maps.scopes, m.scopes); } catch (e) { uncaught(e); } return; }
  const src = source(el);
  if (!isScript(el) || el.hasAttribute('nomodule') || !src && !el.textContent) return;
  $.done(el, true);
  const type = el.getAttribute('type')?.trim().toLowerCase() == 'module';
  const got = r => { if (!r) { fire(el, 'error'); return; } const text = $.decode(r[2]); if (type) module(el, text, src); else { execute(el, text, src); fire(el, 'load'); } };
  if (type && !src) { const go = () => module(el, el.textContent, `${location.href.split('#')[0]}${inline++ ? '#' + inline : ''}`); if (parser) later.push(go); else $.timer(held(go), 0); return; }
  if (!src) return execute(el, el.textContent, location.href);
  const now = () => src.startsWith('data:') ? [200, [], dataBytes(src)] : $.read(known(src));
  if (parser && !el.hasAttribute('async') && (type || el.hasAttribute('defer'))) { later.push(() => got(now())); return; }
  if (parser && !el.hasAttribute('async')) return got(now());
  ask('GET', src, [], null, held(r => got(r && r[0] < 400 ? r : null)));
};
const picture = el => { const src = el.getAttribute('src'); if (!src) return; const d = data(el); d.loading = true; const n = d.turn = (d.turn ?? 0) + 1; const u = whole(src); ask('GET', u, [], null, held(r => { if (d.turn !== n) return; d.loading = false; d.for = src; d.size = r && r[0] < 400 ? $.measure(r[2]) : null; fire(el, d.size ? 'load' : 'error'); })); };
const heard = (el, ...t) => t.some(k => el.hasAttribute('on' + k) || el[L]?.[k] || el[L]?.on?.[k]);
const hooks = {
  error: (m, n) => new DOMException(m, n),
  whole: u => known(whole(u)),
  uncaught, unheard: e => { const ev = new PromiseRejectionEvent('unhandledrejection', { cancelable: true, reason: e, promise: null }); if (G.dispatchEvent(ev)) { $.failed(e); } },
  parsed: el => start(el, true),
  came: el => { const n = el.localName; if (n == 'script') return start(el, writing > 0); if (registry.has(n)) { lift(el); if (el.isConnected) call(el, 'connectedCallback'); return; } if (n == 'link' && /\bstylesheet\b/i.test(el.rel) || n == 'iframe') { if (heard(el, 'load', 'error')) $.timer(held(() => fire(el, 'load')), 0); } },
  left: el => call(el, 'disconnectedCallback'),
  upgrade: lift,
  changed: (el, n, a, b) => { if (lifted.has(el) && registry.get(el.localName)?.watched.includes(n)) call(el, 'attributeChangedCallback', n, a, b, null); },
  source: el => { const n = el.localName; if (n == 'img') picture(el); else if (n == 'script' && el.isConnected) start(el, false); else if ((n == 'link' || n == 'iframe') && el.isConnected && heard(el, 'load', 'error')) $.timer(held(() => fire(el, 'load')), 0); },
  children: (t, a, r, p, n) => record('childList', t, { addedNodes: a, removedNodes: r, previousSibling: p, nextSibling: n }),
  attribute: (t, n, old) => record('attributes', t, { attributeName: n, oldValue: old }),
  text: (t, old) => record('characterData', t, { oldValue: old }),
  module: (n, from) => { const bases = Object.keys(maps.scopes).filter(s => whole(s) === from || s.endsWith('/') && from.startsWith(whole(s))).map(s => maps.scopes[s]); for (const m of [...bases, maps.imports]) { if (n in m) return known(whole(m[n])); const k = Object.keys(m).filter(k => k.endsWith('/') && n.startsWith(k)).sort((a, b) => b.length - a.length)[0]; if (k) return known(new URL(n.slice(k.length), whole(m[k])).href); } if (/^(\.{0,2}\/|[a-z][a-z\d+.-]*:)/i.test(n)) return known(new URL(n, /^[a-z][a-z\d+.-]*:/i.test(from) ? from : 'file:///' + from).href); throw new TypeError(`Failed to resolve module specifier "${n}". Relative references must start with either "/", "./", or "../".`); },
  ended: () => {
    state = 'interactive'; fire(document, 'readystatechange');
    pending++;
    for (const f of later) { f(); $.jobs(); } later = [];
    fire(document, 'DOMContentLoaded', { bubbles: true }); $.jobs();
    for (const i of document.querySelectorAll('img[src]')) if (!data(i).turn && heard(i, 'load', 'error')) picture(i);
    for (const i of document.querySelectorAll('link[href],iframe,style')) if (heard(i, 'load')) $.timer(held(() => fire(i, 'load')), 0);
    if (pending > 0) pending--; check();
  },
  loaded: () => finished,
};
const document = everything.document = $.install(types, hooks);
hide(G, types); hide(G, { Image, Audio, Option });
for (const k of Object.keys(everything)) { const d = Object.getOwnPropertyDescriptor(everything, k); if (d.value === undefined && !d.get) continue; d.configurable = true; if (!d.get) d.writable = true; define(G, k, d); }
for (const k of ['window', 'document', 'location', 'top']) define(G, k, { configurable: false });
handlers(Window.prototype, EVENTS + ' afterprint beforeprint beforeunload hashchange languagechange message messageerror offline online pagehide pageshow popstate rejectionhandled storage unhandledrejection unload DOMContentLoaded');
const { setTimeout, clearTimeout, unescape, queueMicrotask } = G;
