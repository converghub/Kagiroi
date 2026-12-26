// A local diagnostic package may carry a second compilation of the exact
// boot objects. Its pair of identities is covered by the bundle's modules.json.
// Section equality is an extra layout check, never authorization for a module.
const names = ['kernel', 'orchestrator', 'display', 'storage'];

function sections(bytes) {
  const header = [0,97,115,109,1,0,0,0];
  if (!header.every((b,i) => bytes[i] === b)) throw Error('Wasm ヘッダが不正です。');
  const result = [];
  let i = header.length;
  while (i < bytes.length) {
    const start = i, id = bytes[i++];
    let size = 0, shift = 0, byte;
    do {
      if (i >= bytes.length || shift > 28) throw Error('セクション長が不正です。');
      byte = bytes[i++];
      size += (byte & 127) * 2 ** shift;
      shift += 7;
    } while (byte & 128);
    i += size;
    if (i > bytes.length || id === 8) throw Error('交代用の構成ではありません。');
    result.push({id, data:bytes.subarray(start,i)});
  }
  return result;
}

export function checkCodeChange(before, after) {
  const a = sections(before), b = sections(after);
  if (a.length !== b.length || a.filter(item => item.id === 10).length !== 1)
    throw Error('交代用コードの構成が不正です。');
  for (const [i,{id,data}] of a.entries()) {
    const same = data.length === b[i].data.length && data.every((v,j) => v === b[i].data[j]);
    if (id !== b[i].id || same === (id === 10)) throw Error('実行コードだけの変更ではありません。');
  }
}

async function read(name, record) {
  if (!Number.isSafeInteger(record?.size) || record.size < 8 || record.size > 4*1024*1024 ||
      !/^sha256-[A-Za-z0-9+/]{43}=$/.test(record.integrity)) throw Error('実行形式の指定が不正です。');
  const response = await fetch('./'+name+'.wasm', { integrity:record.integrity, credentials:'omit',
    mode:'same-origin', redirect:'error', cache:'force-cache' });
  if (!response.ok) throw Error('実行形式を取得できません。');
  const bytes = new Uint8Array(await response.arrayBuffer());
  if (bytes.length !== record.size) throw Error('実行形式の長さが不正です。');
  return bytes;
}

export async function loadVariant(manifest) {
  const profile = manifest.local_handoff;
  if (location.hostname !== '127.0.0.1' || profile?.schema !== 'kagiroi.web.local_handoff.v1' ||
      profile.compiler !== 'binaryen-132-local' || manifest.linux_userland !== false)
    throw Error('この起動世代に検証用の実行形式はありません。');
  const identities = {};
  const [kernel,supervisor,display,storage] = await Promise.all(names.map(async name => {
    const source = manifest[name], candidate = profile[name];
    if (source.integrity !== candidate?.parent || source.integrity === candidate.integrity)
      throw Error('交代元の実行形式が一致しません。');
    const [original,next] = await Promise.all([read(name,source),read(name+'-local',candidate)]);
    checkCodeChange(original,next);
    identities[name] = { from:source.integrity, to:candidate.integrity };
    return WebAssembly.compile(next);
  }));
  return {kernel,supervisor,display,storage,identities};
}
