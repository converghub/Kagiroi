// Binary stdout is never inserted into a note or interpreted as markup.
// Preview bounded static PNGs only. Preserve the program's original bytes
// (including ancillary chunks) for an explicit, local save.
export function pngSize(bytes) {
  if (!(bytes instanceof Uint8Array) || bytes.length<45 || bytes.length>1024*1024) return null;
  const d=new DataView(bytes.buffer,bytes.byteOffset,bytes.length);
  if (d.getUint32(0)!==0x89504e47 || d.getUint32(4)!==0x0d0a1a0a ||
      d.getUint32(8)!==13 || d.getUint32(12)!==0x49484452) return null;
  const width=d.getUint32(16),height=d.getUint32(20);
  if (!width || width>1024 || !height || height>1024) return null;
  let data=false;
  for (let i=8;i+12<=bytes.length;) {
    const length=d.getUint32(i),kind=d.getUint32(i+4);
    if (kind===0x6163544c || (i!==8 && kind===0x49484452)) return null;
    if (kind===0x49444154) data=true;
    i+=12+length;
    if (kind===0x49454e44) return length===0 && data && i===bytes.length ? {width,height}:null;
  }
  return null;
}

export async function preview(canvas,bytes,label) {
  const size=pngSize(bytes);
  if (!size) return false;
  let bitmap;
  try {
    bitmap=await createImageBitmap(new Blob([bytes],{type:'image/png'}));
    if (bitmap.width!==size.width || bitmap.height!==size.height) return false;
    canvas.width=size.width;
    canvas.height=size.height;
    canvas.getContext('2d').drawImage(bitmap,0,0);
    canvas.setAttribute('role','img');
    canvas.setAttribute('aria-label',label+'  '+size.width+' × '+size.height);
    canvas.hidden=false;
    return true;
  } catch { return false; }
  finally { bitmap?.close(); }
}

export function binaryOutput(element,button) {
  const root=element('section');
  root.id='foreign-binary';
  root.hidden=true;
  function clear() {
    root.hidden=true;
    root.replaceChildren();
  }
  async function show(bytes) {
    clear();
    if (!bytes?.length) return;
    const canvas=element('canvas');
    canvas.hidden=true;
    const row=element('div',null,'toolbar');
    const label=element('span',bytes.length.toLocaleString('ja-JP')+' バイト');
    let png=false;
    const save=button('出力を保存','download',()=>{
      const url=URL.createObjectURL(new Blob([bytes],{type:png?'image/png':'application/octet-stream'}));
      const link=element('a');
      link.download=png?'kagiroi-output.png':'kagiroi-output.bin';
      link.href=url;
      link.click();
      setTimeout(()=>URL.revokeObjectURL(url),15000);
    });
    row.append(label,save);
    root.append(canvas,row);
    root.hidden=false;
    png=await preview(canvas,bytes,'プログラムの出力');
    if (png) {
      label.textContent='PNG　'+canvas.width+' × '+canvas.height+'　·　'+label.textContent;
      save.textContent='PNG を保存';
    }
  }
  return {root,show,clear};
}
