(() => {
  const request = globalThis.__lxRequest;
  const pending = new Map();
  globalThis.__lxComplete = (id, data) => {
    const deliver = pending.get(id);
    pending.delete(id);
    if (deliver) deliver(data);
  };
  const md5 = globalThis.__lxMd5;
  const metadata = JSON.parse(globalThis.__lxMetadata);
  delete globalThis.__lxRequest;
  delete globalThis.__lxMd5;
  delete globalThis.__lxMetadata;
  let handler;
  let platforms;
  globalThis.console = Object.freeze({ log() {}, error() {}, warn() {}, info() {}, debug() {} });
  globalThis.lx = Object.freeze({
    version: '2.0.0',
    env: 'desktop',
    currentScriptInfo: Object.freeze(metadata),
    EVENT_NAMES: Object.freeze({ request: 'request', inited: 'inited', updateAlert: 'updateAlert' }),
    async on(event, callback) {
      if (event !== 'request' || typeof callback !== 'function') throw new Error('Invalid event handler');
      handler = callback;
    },
    async send(event, data) {
      if (event === 'inited' && !platforms && data?.sources) platforms = data.sources;
      else if (event !== 'updateAlert') throw new Error('Invalid event');
    },
    request(url, options, callback) {
      let cancelled = false;
      Promise.resolve().then(() => {
        if (cancelled) return;
        const deliver = data => {
          if (cancelled) return;
          const result = JSON.parse(data);
          if (result.error) callback(new Error(result.error));
          else callback(null, result, result.body);
        };
        const response = request(url, JSON.stringify(options || {}));
        // The desktop client returns a request ID. The Go proxy returns JSON directly.
        if (response === 0) callback(new Error('音源并发请求过多'));
        else if (typeof response === 'number') pending.set(response, deliver);
        else deliver(response);
      });
      return () => { cancelled = true; };
    },
    utils: Object.freeze({ crypto: Object.freeze({ md5 }) }),
  });
  globalThis.__lxCapabilities = () => {
    if (typeof handler !== 'function' || !platforms) throw new Error('Missing initialization');
    return JSON.stringify(platforms);
  };
  globalThis.__lxHandle = async (payload) => handler(JSON.parse(payload));
})();
