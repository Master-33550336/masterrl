// The desktop app's CSP lets `<style>` tags apply only with the page's nonce
// (apps/desktop/src/main/security.ts). Monaco adds `<style>` tags at runtime, so every one made
// with document.createElement gets the nonce of the page's `csp-nonce` meta. Imported by
// monaco-host before Monaco itself. Pages without the meta (web, dev) are unchanged.
const meta = document.querySelector<HTMLMetaElement>('meta[property="csp-nonce"]');
// The `nonce` property keeps the value after the browser hides the attribute.
const nonce = meta?.nonce || meta?.getAttribute('nonce');
if (nonce) {
  type Create = (this: Document, tag: string, options?: ElementCreationOptions) => HTMLElement;
  const create: Create = Reflect.get(Document.prototype, 'createElement');
  Object.defineProperty(document, 'createElement', {
    configurable: true,
    value(this: Document, tag: string, options?: ElementCreationOptions) {
      const element = create.call(this, tag, options);
      if (element instanceof HTMLStyleElement) element.nonce = nonce;
      return element;
    },
  });
}

export {};
