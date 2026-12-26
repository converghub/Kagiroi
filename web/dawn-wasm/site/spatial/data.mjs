// Both geometry and light fields are bounded before decompression and
// checked against the digest of the exact packaged stream.
function demand(ok) {
  if(!ok)throw Error('街の描画データを照合できません。');
}

async function readExact(stream, size) {
  const bytes = new Uint8Array(size);
  const reader = stream.getReader();
  let offset = 0;
  for (;;) {
    const {done,value} = await reader.read();
    if (done) break;
    if (value.length > size-offset) {
      await reader.cancel();
      demand(false);
    }
    bytes.set(value,offset);
    offset += value.length;
  }
  demand(offset===size);
  return bytes;
}

export async function verifiedBytes(url, meta, signal) {
  const response = await fetch(url, {
    redirect:'error', credentials:'omit', cache:'force-cache', signal
  });
  demand(response.ok && response.body);
  // An explicit digest check also lets WebKit report an integrity failure
  // through this view instead of emitting a global access-control error.
  const packed = await readExact(response.body,meta.packed);
  const digest = new Uint8Array(await crypto.subtle.digest('SHA-256',packed));
  demand('sha256-'+btoa(String.fromCharCode(...digest))===meta.integrity);
  const stream = new Blob([packed]).stream().pipeThrough(new DecompressionStream('gzip'));
  return (await readExact(stream,meta.bytes)).buffer;
}
