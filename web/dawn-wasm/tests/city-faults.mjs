export function injectFailures() {
  // (module (func (export "trip") unreachable))
  const trap = new WebAssembly.Instance(new WebAssembly.Module(Uint8Array.of(
    0,97,115,109,1,0,0,0,1,4,1,96,0,0,3,2,1,0,7,8,1,4,116,114,105,112,0,0,10,5,1,3,0,0,11
  ))).exports.trip;
  const state = window.faults = {arm:null, trips:[], stale:0, refused:0, responses:0};
  const frames = window.recoveryFrames = [];
  let lastFrame;
  function frame() {
    lastFrame = performance.now();
    requestAnimationFrame(frame);
  }
  requestAnimationFrame(frame);
  function mark() {
    const at = performance.now(), previous = lastFrame;
    const operation = state.arm;
    state.trips.push(operation);
    requestAnimationFrame(() => {
      const next = performance.now();
      frames.push({operation,atMs:at,frameGapMs:next-previous,faultToFrameMs:next-at});
    });
  }
  let target, oldRequest, oldReply, write;
  const original = new Map();
  const instantiate = WebAssembly.instantiate;
  WebAssembly.instantiate = async (...args) => {
    const instance = await instantiate(...args);
    const api = instance.exports;
    const method = api?.consume_reply ? 'consume_reply' : api?.domain_authorized ? 'domain_authorized' : null;
    if (!method) return instance;
    const module = args[0];
    if (!original.has(method)) original.set(method,module);
    // Boot and its standby both use the original, verified Module object.
    if (module === original.get(method)) return instance;
    return {exports:{...api,[method](...values) {
      const value = api[method](...values);
      // In compiler trials both copies are fresh modules. Only interrupt
      // the instance identified by the active supervisor's memory.
      if (state.onlyMemory && state.onlyMemory !== api.memory) return value;
      if (method === 'domain_authorized' && state.arm === 'udp' && values[1] === 8 && value) {
        mark();
        state.arm = null;
        return 0; // incorrectly deny a permitted request
      }
      if (method === 'consume_reply' && target && target === values[1] && !values[2] && value) {
        mark();
        target = state.arm = null;
        // The candidate has already consumed the real ticket. Trap before
        // the page can observe its result. Repeating the call would fail.
        trap();
      }
      return value;
    }}};
  };
  const rawPost = Worker.prototype.postMessage;
  window.Worker = class extends Worker {
    constructor(url,options) {
      super(url,options);
      const path = new URL(url,document.baseURI).pathname;
      const send = this.postMessage.bind(this);
      if (path.endsWith('/display.mjs')) {
        this.postMessage = (m,...args) => {
          if (m.op === 'save') {
            write = m;
            window.repeatWrite = () => rawPost.call(this,write);
          }
          if (state.arm === m.op && (m.op === 'save' || m.op === 'edit' && m.composing))
            target = m.id;
          return send(m,...args);
        };
        this.addEventListener('message',({data:m}) => {
          if (write && m.id === write.id) {
            if (m.error) state.refused++;
            else state.responses++;
            if (state.arm === 'wrong_revision') {
              state.trips.push(state.arm);
              state.arm = null;
              m.revision++; // only the receipt changes. Read back the actual database too.
            }
          }
        });
      }
      if (path.endsWith('/native-worker.mjs')) {
        this.postMessage = (m,...args) => {
          if (m.type === 'datagram') {
            if (oldRequest && state.stale === 0 && oldReply) {
              // A delivered request and an old reply cannot satisfy the new call.
              rawPost.call(this,oldRequest);
              this.onmessage({data:{...oldReply,bytes:Uint8Array.of(0)}});
              state.stale++;
            }
            oldRequest = m;
          }
          return send(m,...args);
        };
        this.addEventListener('message',({data:m}) => {
          if (m.type === 'datagram-reply') oldReply = m;
        });
      }
    }
  };
}
