// An EditContext (https://w3c.github.io/edit-context/) for the extension frames of the host page on WebKit, which has
// none: the Markdown Editor (`isEditContextSupported`) needs it; and Chromium's `isComposing` on an IME commit's keydown.
// Runs in the top frame before index.html's script and puts both at the head of each document `toContentHtml` parses,
// ahead of the extension's CSP meta, as index.html puts `acquireVsCodeApi` there. port/notes.md "EditContext polyfill"
// names the editors this follows.
(() => {
  if (window.EditContext) {
    return;
  }
  const install = () => {
    if (window.EditContext) {
      return;
    }
    const contexts = new WeakMap();
    const textareas = new WeakMap();

    class TextUpdateEvent extends Event {
      constructor(type, init = {}) {
        super(type, init);
        this.updateRangeStart = init.updateRangeStart ?? 0;
        this.updateRangeEnd = init.updateRangeEnd ?? 0;
        this.text = init.text ?? '';
        this.selectionStart = init.selectionStart ?? 0;
        this.selectionEnd = init.selectionEnd ?? 0;
      }
    }
    class TextFormat {
      constructor(init = {}) {
        this.rangeStart = init.rangeStart ?? 0;
        this.rangeEnd = init.rangeEnd ?? 0;
        this.underlineStyle = init.underlineStyle ?? 'none';
        this.underlineThickness = init.underlineThickness ?? 'none';
      }
    }
    class TextFormatUpdateEvent extends Event {
      constructor(type, init = {}) {
        super(type, init);
        this.textFormats = init.textFormats ?? [];
      }
      getTextFormats() {
        return this.textFormats;
      }
    }
    class CharacterBoundsUpdateEvent extends Event {
      constructor(type, init = {}) {
        super(type, init);
        this.rangeStart = init.rangeStart ?? 0;
        this.rangeEnd = init.rangeEnd ?? 0;
      }
    }

    // The keyboard and the IME type into a hidden textarea in the element's shadow root: focus on the element
    // delegates to it, its key, clipboard and focus events reach the element's listeners retargeted to the element,
    // and `document.activeElement` is the element. The textarea holds only the text of an IME composition.
    class EditContext extends EventTarget {
      #text;
      #selectionStart;
      #selectionEnd;
      #element = null;
      #textarea = null;
      #composition = null;
      #listening = null;
      #characterBounds = [];
      #characterBoundsRangeStart = 0;

      constructor(init = {}) {
        super();
        this.#text = init.text ?? '';
        this.#selectionStart = Math.min(init.selectionStart ?? 0, this.#text.length);
        this.#selectionEnd = Math.min(init.selectionEnd ?? this.#selectionStart, this.#text.length);
      }
      get text() {
        return this.#text;
      }
      get selectionStart() {
        return this.#selectionStart;
      }
      get selectionEnd() {
        return this.#selectionEnd;
      }
      get characterBoundsRangeStart() {
        return this.#characterBoundsRangeStart;
      }
      characterBounds() {
        return this.#characterBounds;
      }
      attachedElements() {
        return this.#element ? [this.#element] : [];
      }
      updateText(rangeStart, rangeEnd, text) {
        const start = Math.min(rangeStart, rangeEnd, this.#text.length);
        const end = Math.min(Math.max(rangeStart, rangeEnd), this.#text.length);
        this.#text = this.#text.slice(0, start) + text + this.#text.slice(end);
      }
      updateSelection(start, end) {
        this.#selectionStart = Math.min(start, this.#text.length);
        this.#selectionEnd = Math.min(end, this.#text.length);
      }
      updateControlBounds() {}
      updateSelectionBounds(rect) {
        if (!this.#composition) {
          this.#place(rect);
        }
      }
      updateCharacterBounds(rangeStart, rects) {
        this.#characterBoundsRangeStart = rangeStart;
        this.#characterBounds = rects;
        if (this.#composition && rects.length) {
          this.#place(rects[0]);
        }
      }

      attach(element, textarea) {
        this.#listening = new AbortController();
        const signal = this.#listening.signal;
        textarea.addEventListener('keydown', () => this.#composition || this.#clear(), { signal });
        textarea.addEventListener('beforeinput', event => this.#beforeInput(event), { signal });
        textarea.addEventListener('input', event => this.#input(event), { signal });
        textarea.addEventListener('compositionstart', () => this.#compositionStart(), { signal });
        textarea.addEventListener('compositionend', event => this.#compositionEnd(event.data), { signal });
        this.#element = element;
        this.#textarea = textarea;
      }
      detach() {
        if (this.#composition) {
          this.#compositionEnd(this.#composition.text);
        }
        this.#listening.abort();
        this.#textarea = null;
        this.#element = null;
      }

      #place(rect) {
        if (this.#textarea) {
          this.#textarea.style.left = `${rect.left}px`;
          this.#textarea.style.top = `${rect.top}px`;
          this.#textarea.style.height = `${Math.max(rect.height, 1)}px`;
        }
      }
      #clear() {
        if (this.#textarea.value) {
          this.#textarea.value = '';
        }
      }
      // Replaces [start, end) with `text`, as the browser does before it fires `textupdate`.
      #replace(start, end, text, selectionStart, selectionEnd) {
        this.updateText(start, end, text);
        this.updateSelection(selectionStart, selectionEnd);
        this.dispatchEvent(new TextUpdateEvent('textupdate', { updateRangeStart: start, updateRangeEnd: end, text, selectionStart, selectionEnd }));
      }
      #replaceSelection(text) {
        const start = Math.min(this.#selectionStart, this.#selectionEnd);
        const end = Math.max(this.#selectionStart, this.#selectionEnd);
        this.#replace(start, end, text, start + text.length, start + text.length);
      }
      #beforeInput(event) {
        event.stopPropagation();
        // WebKit's composition steps (insertCompositionText, deleteCompositionText, insertFromComposition) are the
        // IME's: the textarea takes them and `input` reads it back.
        if (this.#composition || event.inputType.includes('Composition')) {
          return;
        }
        event.preventDefault();
        const start = Math.min(this.#selectionStart, this.#selectionEnd);
        const end = Math.max(this.#selectionStart, this.#selectionEnd);
        switch (event.inputType) {
          case 'insertText':
          case 'insertReplacementText':
            this.#replaceSelection(event.data ?? event.dataTransfer?.getData('text/plain') ?? '');
            return;
          case 'deleteContentBackward':
            if (start !== end || start > 0) {
              const from = start !== end ? start : start - codeUnitsBefore(this.#text, start);
              this.#replace(from, end, '', from, from);
            }
            return;
          case 'deleteContentForward':
            if (start !== end || end < this.#text.length) {
              const to = start !== end ? end : end + codeUnitsAfter(this.#text, end);
              this.#replace(start, to, '', start, start);
            }
            return;
        }
      }
      #input(event) {
        event.stopPropagation();
        if (this.#composition) {
          this.#compositionUpdate();
          return;
        }
        // The textarea changed without a cancelable `beforeinput`: WebKit's commit after `compositionend` (its text
        // came with the event) or an insertion `#beforeInput` never saw.
        if (!event.inputType.includes('Composition') && this.#textarea.value) {
          this.#replaceSelection(this.#textarea.value);
        }
        this.#clear();
      }
      #compositionStart() {
        this.#clear();
        const start = Math.min(this.#selectionStart, this.#selectionEnd);
        this.#composition = { start, end: Math.max(this.#selectionStart, this.#selectionEnd), text: '' };
        this.dispatchEvent(new CompositionEvent('compositionstart', { data: '' }));
      }
      #compositionUpdate() {
        const composition = this.#composition;
        const text = this.#textarea.value;
        const selectionStart = composition.start + this.#textarea.selectionStart;
        const selectionEnd = composition.start + this.#textarea.selectionEnd;
        if (text === composition.text && selectionStart === this.#selectionStart && selectionEnd === this.#selectionEnd) {
          return;
        }
        this.#replace(composition.start, composition.end, text, selectionStart, selectionEnd);
        composition.end = composition.start + text.length;
        composition.text = text;
        const rangeEnd = composition.end;
        const format = new TextFormat({ rangeStart: composition.start, rangeEnd, underlineStyle: 'solid', underlineThickness: 'thin' });
        this.dispatchEvent(new TextFormatUpdateEvent('textformatupdate', { textFormats: text ? [format] : [] }));
        this.dispatchEvent(new CharacterBoundsUpdateEvent('characterboundsupdate', { rangeStart: composition.start, rangeEnd }));
      }
      #compositionEnd(data) {
        const composition = this.#composition;
        if (!composition) {
          return;
        }
        const text = data ?? composition.text;
        const end = composition.start + text.length;
        if (text !== composition.text) {
          this.#replace(composition.start, composition.end, text, end, end);
        } else {
          this.updateSelection(end, end);
        }
        this.#composition = null;
        this.dispatchEvent(new TextFormatUpdateEvent('textformatupdate', { textFormats: [] }));
        this.dispatchEvent(new CompositionEvent('compositionend', { data: text }));
      }
    }

    const isLowSurrogate = code => code >= 0xdc00 && code <= 0xdfff;
    const isHighSurrogate = code => code >= 0xd800 && code <= 0xdbff;
    const codeUnitsBefore = (text, offset) => (offset > 1 && isLowSurrogate(text.charCodeAt(offset - 1)) && isHighSurrogate(text.charCodeAt(offset - 2)) ? 2 : 1);
    const codeUnitsAfter = (text, offset) => (isHighSurrogate(text.charCodeAt(offset)) && isLowSurrogate(text.charCodeAt(offset + 1)) ? 2 : 1);

    Object.defineProperty(HTMLElement.prototype, 'editContext', {
      configurable: true,
      enumerable: true,
      get() {
        return contexts.get(this) ?? null;
      },
      set(context) {
        if (context !== null && !(context instanceof EditContext)) {
          throw new TypeError("Failed to set the 'editContext' property on 'HTMLElement': The provided value is not of type 'EditContext'.");
        }
        const current = contexts.get(this);
        if (current === context) {
          return;
        }
        if (context?.attachedElements().length) {
          throw new DOMException("Failed to set the 'editContext' property on 'HTMLElement': The EditContext is already associated with another element.", 'NotSupportedError');
        }
        if (current) {
          current.detach();
          contexts.delete(this);
        }
        if (context) {
          context.attach(this, textareaOf(this));
          contexts.set(this, context);
        }
      },
    });
    // Made once per element and kept while it has no EditContext (the editor detaches it while a control inside has
    // the focus), so focus on the element still lands in it; without a context it takes no text.
    const textareaOf = element => {
      const existing = textareas.get(element);
      if (existing) {
        return existing;
      }
      const textarea = document.createElement('textarea');
      textarea.setAttribute('autocomplete', 'off');
      textarea.setAttribute('autocorrect', 'off');
      textarea.setAttribute('autocapitalize', 'off');
      textarea.setAttribute('wrap', 'off');
      textarea.spellcheck = false;
      textarea.style.cssText = 'position: fixed; left: 0; top: 0; width: 1px; height: 1px; padding: 0; border: 0; margin: 0; outline: none; resize: none; overflow: hidden; opacity: 0; pointer-events: none; caret-color: transparent; white-space: pre;';
      textarea.addEventListener('beforeinput', event => contexts.has(element) || event.preventDefault());
      textarea.addEventListener('input', () => contexts.has(element) || (textarea.value = ''));
      const shadow = element.attachShadow({ mode: 'open', delegatesFocus: true });
      shadow.append(textarea, document.createElement('slot'));
      textareas.set(element, textarea);
      return textarea;
    };
    Object.assign(window, { EditContext, TextUpdateEvent, TextFormat, TextFormatUpdateEvent, CharacterBoundsUpdateEvent });
  };
  // WebKit fires `compositionend` before the keydown that commits an IME candidate (WebKit bug 165004), so that keydown
  // has keyCode 229 and `isComposing` false where Chromium has true: a composer checking only it sends on Enter (rscode#1045).
  const composingKeydown = () => {
    const isComposing = Object.getOwnPropertyDescriptor(KeyboardEvent.prototype, 'isComposing').get;
    Object.defineProperty(KeyboardEvent.prototype, 'isComposing', {
      configurable: true,
      enumerable: true,
      get() {
        return isComposing.call(this) || (this.type === 'keydown' && this.keyCode === 229);
      },
    });
  };
  const parseFromString = DOMParser.prototype.parseFromString;
  DOMParser.prototype.parseFromString = function (text, type) {
    const parsed = parseFromString.call(this, text, type);
    if (type === 'text/html') {
      const script = parsed.createElement('script');
      script.textContent = `(${install})();(${composingKeydown})();`;
      parsed.head.prepend(script);
    }
    return parsed;
  };
})();
