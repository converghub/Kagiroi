// Linux system calls are synchronous. A separate I/O worker can await the
// response and WebCrypto while only the Linux worker sleeps, never the page.
self.onmessage = async ({data}) => {
  const {name, offset, length, size, integrity, buffer} = data;
  const status = new Int32Array(buffer,0,1);
  try {
    const end = offset + length - 1;
    const response = await fetch(new URL('../'+name,import.meta.url),{
      headers:{Range:'bytes='+offset+'-'+end},redirect:'error',
      cache:'no-store',signal:AbortSignal.timeout(45000)
    });
    if (response.status !== 206 ||
        response.headers.get('Content-Range') !== 'bytes '+offset+'-'+end+'/'+size)
      throw Error('invalid archive range');
    const bytes = new Uint8Array(await response.arrayBuffer());
    if (bytes.length !== length) throw Error('truncated archive range');
    const hash = new Uint8Array(await crypto.subtle.digest('SHA-256',bytes));
    if ('sha256-'+btoa(String.fromCharCode(...hash)) !== integrity) throw Error('archive file mismatch');
    new Uint8Array(buffer,4).set(bytes);
    Atomics.store(status,0,1);
  } catch {
    Atomics.store(status,0,-1);
  } finally { Atomics.notify(status,0); }
};

self.postMessage('ready');
