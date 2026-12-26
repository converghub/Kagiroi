import {workspaceSession} from './workspace-continuity.mjs';


function openDatabase() {
  return new Promise((resolve, reject) => {
    const req = indexedDB.open('kagiroi-dawn-notes-v1', 1);
    req.onupgradeneeded = () => req.result.createObjectStore('workspace');
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
    req.onblocked = () => reject(new Error('以前のタブを閉じてください。'));
  });
}

// shell.conf uses the same writer lease and durable transaction as notes.
function shellConfig(db, write, config, expected) {
  return new Promise((resolve, reject) => {
    const tx = db.transaction(
      'workspace',
      write ? 'readwrite' : 'readonly',
      write ? { durability: 'strict' } : undefined
    );
    const store = tx.objectStore('workspace');
    let value, error;
    tx.oncomplete = () => resolve(value);
    tx.onabort = () =>
      reject(error || tx.error || Error('shell.conf を保存できません。'));
    const read = store.get('shell.conf');
    read.onsuccess = () => {
      try {
        value = read.result || { config: '', version: 0 };
        if (
          typeof value.config !== 'string' ||
          new TextEncoder().encode(value.config).length > 8192 ||
          !Number.isSafeInteger(value.version) ||
          value.version < 0
        )
          throw Error('shell.conf が不正です。');
        if (write) {
          if (
            expected !== value.version ||
            value.version >= Number.MAX_SAFE_INTEGER
          )
            throw Error('別の保存版があるため保存できません。');
          if (
            typeof config !== 'string' ||
            !config.length ||
            new TextEncoder().encode(config).length > 8192
          )
            throw Error('shell.conf が不正です。');
          value = { config, version: value.version + 1 };
          store.put(value, 'shell.conf');
        }
      } catch (e) {
        error = e;
        tx.abort();
      }
    };
  });
}

self.onmessage = async ({ data: { port, module, id, variant, readerOnly, resumeWriter, writerId, initialHead } }) => {
  self.onmessage = null;
  try {
    let { exports: api } = await WebAssembly.instantiate(module);
    const runtime = variant && await (await import('./runtime-pair.mjs')).bindService(api,variant);
    if (runtime) api = runtime.api;
    const db = await openDatabase();
    const session = async lock => {
      const [nonce] = crypto.getRandomValues(new BigUint64Array(1));
      const epoch = nonce || 1n;
      if (!api.open_session(epoch, Number(Boolean(lock)))) throw new Error('保存セッションを開始できません。');
      const access = workspaceSession(db,Boolean(lock),writerId,resumeWriter ? {initialHead} : null);
      let seq = 0;
      let queue = Promise.resolve();
      function admit(op) {
        if (!api.admit(epoch, ++seq, op)) throw new Error('このタブは読み取り専用です。書き込み中のタブを閉じて開き直してください。');
      }
      function connect(endpoint) {
        endpoint.onmessage = ({data}) => {
          if (port !== endpoint) return;
          queue = queue.then(() => handle(endpoint,data));
        };
        endpoint.start();
      }
      async function handle(endpoint,data) {
        if (port !== endpoint) return;
        const {id, op, config, expected} = data;
        let committed = false;
        try {
          if(op==='config-read' || op==='config-write'){
            const write=op==='config-write';
            admit(write?1:0);if(write)admit(2);
            const result=await shellConfig(db,write,config,expected);
            endpoint.postMessage({id,...result,writable:Boolean(lock)});return;
          }
          const write = ['save','restore','documents','checkpoint','discard-draft'].includes(op);
          if (!write && !['open','list-documents'].includes(op)) throw new Error('未知の保存操作です。');
          admit(write ? 1 : 0);
          if (write) admit(2);
          const saved = await access(data);
          committed = write;
          endpoint.postMessage({ id, ...saved, writable: Boolean(lock) && !saved.blocked });
        } catch (err) {
          endpoint.postMessage({ id, error: err.message,
            rejectedBeforeCommit:!committed && ['save','restore','documents'].includes(op) });
        }
      }
      self.onmessage = ({data}) => {
        // A liveness check must not queue behind a durable commit.
        if (data.op==='probe') { self.postMessage({id:data.id,alive:true}); return; }
        queue = queue.then(() => {
          try {
            // Only the page's supervisor link can rebind. Drain earlier
            // transactions, never route their results to a new display.
            if (data.op === 'rebind-display' && data.port instanceof MessagePort) {
              port.close();
              port = data.port;
              connect(port);
              self.postMessage({id:data.id});
              return;
            }
            if (!runtime || data.op !== 'runtime-handoff') throw Error('未知の保存操作です。');
            self.postMessage({id:data.id, exchange:runtime.exchange(data.action,data.generation)});
          } catch (err) { self.postMessage({id:data.id, error:err.message}); }
        });
      };
      connect(port);
      self.postMessage({id});
      // Worker termination (including closing the tab) releases this writer lease.
      await new Promise(() => {});
    };
    // A reader never takes the writer lease on restart. A writer must
    // acquire it again, then the editor verifies the durable version.
    if (readerOnly) await session(null);
    else await navigator.locks.request('kagiroi.dawn.note.writer.v1',
      resumeWriter ? {} : { ifAvailable: true }, session);
  } catch (err) { self.postMessage({id,error:err.message}); port.postMessage({ fatal: err.message }); }
};
