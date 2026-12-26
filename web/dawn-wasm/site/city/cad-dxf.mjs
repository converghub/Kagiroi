// Read only model-space planar geometry from a bounded text DXF. The same
// parser and multiset comparison run on the trial pair and the two files.
export const maxBytes=8*1024*1024;
const maxGroups=250000, maxParts=20000;
const malformed='DXF の構造か数値に誤りがあります。テキスト形式で書き出し直してください。';
const tooLarge='1枚あたり 8 MiB・25万組・2万図形までです。ポリラインは辺ごとに数えます。';
function require(ok,message=malformed) { if(!ok) throw Error(message); }

export async function readDrawing(file) {
  require(file instanceof File && /\.dxf$/i.test(file.name),'拡張子が .dxf の図面を選んでください。');
  require(file.size>0 && file.size<=maxBytes,tooLarge);
  let data;
  try { data=new Uint8Array(await file.arrayBuffer()); }
  catch { throw Error('図面を読めませんでした。選び直してください。'); }
  require(data.length===file.size && !data.includes(0),'バイナリ形式の DXF には対応していません。');
  try { return new TextDecoder('utf-8',{fatal:true}).decode(data); }
  catch {
    try { return new TextDecoder('shift_jis',{fatal:true}).decode(data); }
    catch { throw Error('UTF-8 または Shift_JIS で保存した図面を選んでください。'); }
  }
}

function* groups(text) {
  require(typeof text==='string' && text.length<=maxBytes,tooLarge);
  require(!text.includes('\0'),'バイナリ形式の DXF には対応していません。');
  let count=0, pos=text.charCodeAt(0)===0xfeff?1:0;
  function next() {
    const start=pos;
    while(pos<text.length && text[pos]!=='\r' && text[pos]!=='\n') pos++;
    require(pos-start<=4096,tooLarge);
    const s=text.slice(start,pos).trim();
    if(text[pos]==='\r') pos++;
    if(text[pos]==='\n') pos++;
    return s;
  }
  while(pos<text.length) {
    const code=next();
    if(!code && pos===text.length) break;
    require(/^\d{1,4}$/.test(code) && Number(code)<=1071 && pos<text.length);
    require(++count<=maxGroups,tooLarge);
    const value=next();
    if(Number(code)!==999) yield [Number(code),value];
  }
}

function number(value) {
  require(typeof value==='string' && value.length<=48 &&
    /^[+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?$/.test(value));
  const n=Number(value);
  require(Number.isFinite(n));
  return n;
}

function round(n) {
  require(Math.abs(n)<=1e9,'座標が大きすぎます。原点と単位を確認してください。');
  return Math.round(n*1e6)/1e6 || 0;
}

const scales=new Map([[0,1],[1,25.4],[2,304.8],[4,1],[5,10],[6,1000],[7,1e6],[10,914.4]]);
const kindFor=new Map([['LINE',1],['CIRCLE',2],['ARC',4],['LWPOLYLINE',8],['POLYLINE',8]]);
export function readGeometry(text) {
  const iterator=groups(text);
  const parts=[], omissions=new Map();
  let section=null, found=false, done=false, units=null, entity=null, polyline=null;
  function skip(reason) { omissions.set(reason,(omissions.get(reason)??0)+1); }
  function emit(kind,layer,handle,points) {
    require(parts.length<maxParts,tooLarge);
    if(kind===1 || kind===8) {
      const [x,y,u,v]=points;
      if(x>u || (x===u && y>v)) points=[u,v,x,y];
    }
    parts.push({kind,layer,handle,points});
  }
  function edges({points,closed,layer}) {
    require(points.length>=2);
    // Some exporters repeat the starting vertex and set the closed flag.
    const last=points.at(-1);
    const join=closed && (last[0]!==points[0][0] || last[1]!==points[0][1]);
    for(let i=1;i<points.length+Number(join);i++)
      emit(8,layer,null,[...points[i-1],...points[i%points.length]]);
  }
  function flush() {
    if(!entity) return;
    const {type,fields}=entity;
    entity=null;
    const get=(key,fallback)=>{
      const values=fields.get(key);
      if(!values) return fallback;
      require(values.length===1);
      return values[0];
    };
    const n=(key,fallback)=>number(get(key,fallback));
    const coord=value=>round(number(value)*scales.get(units??0));
    const point=(i=0)=>[coord(get(10+i)),coord(get(20+i))];
    const nonZero=key=>(fields.get(key)??[]).some(v=>number(v)!==0);
    const angled=()=>[30,31,38,39,210,220].some(nonZero) || n(230,'1')!==1;
    if(polyline) {
      require(type==='VERTEX' || type==='SEQEND');
      if(type==='VERTEX') {
        if(!polyline.omit) {
          if(angled() || [40,41,42,70].some(nonZero)) polyline.omit='幅・曲線・立体ポリライン';
          else polyline.points.push(point());
        }
      } else {
        if(polyline.omit) skip(polyline.omit);
        else edges(polyline);
        polyline=null;
      }
      return;
    }
    const kind=kindFor.get(type);
    if(!kind) { skip(type);return; }
    const layer=get(8,'0');
    require(layer.length>0 && layer.length<=255 && !/[\u0000-\u001f\u007f]/.test(layer));
    const handle=get(5,null);
    require(handle===null || /^[a-f\d]{1,16}$/i.test(handle));
    const omit=n(67,'0')!==0?'ペーパー空間':n(60,'0')!==0?'非表示':angled()?'3D・厚さ・傾斜面':null;
    if(kind===8) {
      const flags=n(70,'0');
      const poly={layer,points:[],closed:flags%2===1,
        omit:omit??(![0,1,128,129].includes(flags) || [40,41,42,43].some(nonZero)?'幅・曲線・立体ポリライン':null)};
      if(type==='POLYLINE') {polyline=poly;return;}
      if(poly.omit) {skip(poly.omit);return;}
      const x=fields.get(10),y=fields.get(20);
      require(x && y && x.length===y.length && n(90)===x.length);
      poly.points=x.map((v,i)=>[coord(v),coord(y[i])]);
      edges(poly);
      return;
    }
    if(omit) {skip(omit);return;}
    const points=point();
    if(kind===1) points.push(...point(1));
    else {
      const radius=coord(get(40));
      require(radius>0);
      points.push(radius);
      if(kind===4) {
        for(const code of [50,51]) {
          const a=round(n(code));
          points.push(round(((a%360)+360)%360)%360);
        }
        require(points[3]!==points[4]);
      }
    }
    emit(kind,layer,handle?.toUpperCase()??null,points);
  }

  for(const [code,value] of iterator) {
    require(!done);
    if(code===0) {
      flush();
      if(value==='ENDSEC') { require(section && !polyline);section=null;continue; }
      if(value==='EOF') { require(!section);done=true;continue; }
      if(value==='SECTION') {
        const next=iterator.next().value;
        require(!section && next?.[0]===2 && /^[A-Z0-9_]{1,32}$/.test(next[1]));
        section=next[1];
        if(section==='ENTITIES') { require(!found);found=true; }
        continue;
      }
      require(section);
      if(section==='ENTITIES') {
        require(/^[A-Z0-9_]{1,48}$/.test(value));
        entity={type:value,fields:new Map(),awaitingY:false};
      }
    } else if(section==='HEADER' && code===9 && value==='$INSUNITS') {
      const next=iterator.next().value;
      require(!found && units===null && next?.[0]===70);
      units=number(next[1]);
      require(scales.has(units),'使える図面単位は mm・cm・m・km・インチ・フィート・ヤードです。');
    } else if(section==='ENTITIES') {
      require(entity);
      if(entity.type==='LWPOLYLINE' && (code===10 || code===20)) {
        require(entity.awaitingY===(code===20));
        entity.awaitingY=code===10;
      }
      if(!entity.fields.has(code)) entity.fields.set(code,[]);
      entity.fields.get(code).push(value);
    } else require(section);
  }
  require(done && found);
  require(parts.length || !omissions.size,'対応する平面図形がありません。ブロックや曲線を分解してください。');
  return {parts,omissions:[...omissions],unit:units?'mm':'図面単位'};
}

const signature=part=>JSON.stringify([part.kind,part.layer,part.points]);
export function compareDrawings(before,after,paint) {
  const a=readGeometry(before), b=readGeometry(after);
  require(a.unit===b.unit,'片方の図面だけ単位が未設定です。両方の単位を指定してください。');
  // A multiset tolerates exporter reordering, different handles, and
  // reversed endpoints, without collapsing duplicate entities to one.
  const buckets=new Map();
  for(const old of a.parts) {
    const key=signature(old);
    if(!buckets.has(key)) buckets.set(key,[]);
    buckets.get(key).push(old);
  }
  const same=[],added=[],removed=[];
  let omitted=0;
  for(const part of b.parts) {
    const old=buckets.get(signature(part))?.pop();
    const style=paint(part.kind,Number(!!old),1);
    if(!style) omitted++;
    else if(old) same.push(part);
    else added.push({...part,style});
  }
  for(const queue of buckets.values()) for(const part of queue) {
    const style=paint(part.kind,1,0);
    if(style) removed.push({...part,style}); else omitted++;
  }
  // An unchanged DXF handle is only a navigation hint. Keep the old and
  // new counts even if a CAD exporter reused a handle for another object.
  const duplicates=new Set();
  for(const {parts} of [a,b]) {
    const seen=new Set();
    for(const {handle} of parts) {
      if(seen.has(handle)) duplicates.add(handle);
      seen.add(handle);
    }
  }
  const id=part=>part.kind+'-'+part.handle;
  const previous=new Map(removed.filter(p=>p.handle && !duplicates.has(p.handle)).map(p=>[id(p),p]));
  const paired=new Set();
  const details=added.map(current=>{
    const old=previous.get(id(current))??null;
    if(old) paired.add(old);
    return {old,current};
  });
  for(const old of removed) if(!paired.has(old)) details.push({old,current:null});
  return {same,added,removed,details,omitted,unit:a.unit,omissions:[a.omissions,b.omissions]};
}
