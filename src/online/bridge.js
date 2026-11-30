(() => {
  const request = globalThis.__lxRequest;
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
        const result = JSON.parse(request(url, JSON.stringify(options || {})));
        if (result.error) callback(new Error(result.error));
        else callback(null, result, result.body);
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
