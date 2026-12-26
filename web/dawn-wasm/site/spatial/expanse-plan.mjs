// The outer world: rings of city around the native districts. Everything is
// grown here from one seed, so its size costs neither a download nor a file
// to keep in step. It is scenery: no record, count or resident is read.
const {PI,cos,sin,min,max,floor,round,abs,sqrt}=Math;
export const TAU=2*PI;

// A deck turns slowly about the world's axis. `close` decks would cross the
// corridor and are drawn only where that district is not. `flip` hangs the
// buildings under the deck. `arch` stands the ring on its edge: a band of
// city that rises out of the ground, crosses the sky and looks inward.
// Heights are the tallest towers of a deck; `pool` holds its lights.
export const nightDecks=[
  {inner:58,outer:86,y:-17,speed:.0062,lean:.012,heading:.6,cell:1.25,low:.8,high:9,pool:[0,0,6,1,5],close:true},
  {inner:100,outer:146,y:-37,speed:-.0041,lean:.02,heading:2.4,cell:1.8,low:1.2,high:21,pool:[0,1,2,0,3],close:true},
  {inner:176,outer:246,y:-82,speed:.0026,lean:.016,heading:4.1,cell:2.7,low:2,high:46,pool:[1,2,0,4,1]},
  {inner:286,outer:392,y:-122,speed:-.0017,lean:.022,heading:1.3,cell:4.1,low:3.2,high:100,pool:[1,0,2,4,3]},
  {inner:452,outer:640,y:-176,speed:.0011,lean:.018,heading:5.2,cell:6.9,low:5.4,high:190,pool:[1,2,1,0,4]},
  {inner:124,outer:156,y:118,speed:-.0051,lean:.05,heading:3.3,cell:2,low:1.2,high:16,pool:[2,3,0,3],flip:true},
  {inner:310,outer:396,y:412,speed:.0029,lean:.05,heading:.2,cell:4.1,low:2.6,high:58,pool:[1,2,0,2],flip:true},
  {inner:70,outer:2000,y:-297.6,speed:0,lean:0,heading:0,cell:7.4,low:2.4,high:70,pool:[1,1,0,2,4],bands:8},
  {inner:765,outer:875,y:-60,speed:.0014,lean:.2,heading:.75,cell:8,low:5,high:92,pool:[0,6,1,0],arch:true},
  {inner:1024,outer:1096,y:-90,speed:-.001,lean:-.42,heading:2.25,cell:9,low:4,high:58,pool:[2,3,1,4],arch:true}
];
// Around the calligraphy: farther out, above and below the cloud sea.
export const dayDecks=[
  {inner:214,outer:262,y:-58,speed:.0046,lean:.014,heading:.6,cell:2.6,low:1.6,high:34,pool:[0,6,5,0]},
  {inner:300,outer:392,y:-84,speed:-.0026,lean:.02,heading:2.4,cell:4,low:3,high:82,pool:[1,0,3,6]},
  {inner:452,outer:620,y:-118,speed:.0014,lean:.018,heading:4.1,cell:6.8,low:5.4,high:165,pool:[0,2,6,4]},
  {inner:176,outer:206,y:152,speed:-.0043,lean:.05,heading:3.3,cell:2.3,low:1.2,high:14,pool:[3,0,4],flip:true},
  {inner:312,outer:388,y:416,speed:.0024,lean:.045,heading:.2,cell:4.1,low:2.6,high:46,pool:[0,5,6],flip:true},
  {inner:720,outer:820,y:-70,speed:.0014,lean:.2,heading:.35,cell:7.6,low:5,high:86,pool:[0,6,1],arch:true},
  {inner:980,outer:1050,y:-90,speed:-.001,lean:-.4,heading:1.9,cell:9,low:4,high:56,pool:[3,4,6],arch:true}
];

function dice(seed) {
  let a=seed>>>0;
  return ()=>{
    a=(a+0x6d2b79f5)|0;
    let t=Math.imul(a^(a>>>15),1|a);
    t=(t+Math.imul(t^(t>>>7),61|t))^t;
    return ((t^(t>>>14))>>>0)/4294967296;
  };
}
// Bounded writers for the interleaved instance records.
function records(stride) {
  let bytes=new Uint8Array(stride*4096), view=new DataView(bytes.buffer), count=0;
  return {
    next() {
      if((count+1)*stride>bytes.length) {
        const more=new Uint8Array(bytes.length*2);
        more.set(bytes);
        bytes=more;
        view=new DataView(bytes.buffer);
      }
      const at=stride*count++;
      return {
        u8:(o,v)=>view.setUint8(at+o,max(0,min(255,round(v)))),
        i8:(o,v)=>view.setInt8(at+o,max(-127,min(127,round(v)))),
        u16:(o,v)=>view.setUint16(at+o,max(0,min(65535,round(v))),true),
        i16:(o,v)=>view.setInt16(at+o,max(-32767,min(32767,round(v))),true),
        turn:(o,t)=>view.setUint16(at+o,floor((t-floor(t))*65536),true)
      };
    },
    get bytes(){return bytes.slice(0,count*stride);}
  };
}
export const strides={block:16,lane:12,resident:14,panel:12,arc:14,orbit:8,beam:8,fibre:8,leaf:12,fall:12,bird:12};

// Avenues are left open between blocks of cells, both around the deck and
// across it, so every ring reads as streets from any height. On the ground
// (`bands`) the blocks grow with the distance, as far as the horizon.
export function layout({inner,outer,cell,bands}) {
  const rings=[], lanes=[], even=(outer-inner)/max(4,floor((outer-inner)/cell));
  for(let radius=inner;radius<outer-even*.5;) {
    const grown=bands?1+radius/420:1, pitch=min(even*grown,outer-radius), ring={radius:radius+pitch/2,pitch,cell:cell*grown};
    if(rings.length%5===4) lanes.push(ring);
    rings.push({...ring,open:rings.length%5===4});
    radius+=pitch;
  }
  lanes.unshift({radius:inner+.18*cell,cell});
  lanes.push({radius:outer-.18*rings.at(-1).cell,cell:rings.at(-1).cell});
  return {rings,lanes,sectors:max(24,round(TAU*inner/(cell*7)))};
}

// Kinds: tower, set-back or bridge, mast, landmark, train, screen tower.
function blockWriter(out,random) {
  return (ring,turn,radius,w,d,h,base,paint,kind,seed=random()*255)=>{
    const b=out.next();
    b.turn(0,turn);
    b.u16(2,radius*32);
    b.u16(4,w*256);
    b.u16(6,d*256);
    b.u16(8,h*128);
    b.u16(10,base*128);
    b.u8(12,ring);
    b.u8(13,paint);
    b.u8(14,seed);
    b.u8(15,kind);
  };
}
function city(decks,random) {
  const out=records(strides.block), put=blockWriter(out,random);
  decks.forEach((deck,ring)=>{
    const {rings,sectors}=layout(deck), {inner,outer,low,pool}=deck;
    const pick=()=>pool[floor(random()*pool.length)];
    // Neighborhoods share a height and a dominant light.
    const mood=Array.from({length:sectors},()=>({tall:random(),paint:pick()}));
    for(const [r,{radius,pitch,cell,open}] of rings.entries()) {
      if(open) continue;
      // On the ground the city climbs toward the horizon.
      const high=deck.high*(deck.bands?.45+2.4*(radius/outer)**1.5:1);
      const columns=max(4,floor(TAU*radius/sectors/cell));
      const span=1/sectors, step=span/columns*TAU*radius;
      for(let s=0;s<sectors;s++) {
        const here=mood[s];
        // A square, a park or a landing place instead of a row of buildings.
        if(random()<.055) continue;
        let last=0;
        for(let c=0;c<columns-1;c++) {
          if(random()<.09) {last=0;continue;}
          const turn=(s+(c+1)/columns)*span;
          const center=deck.bands?.8:1-abs((r+.5)/rings.length*2-1);
          const grow=random();
          const tall=here.tall**2.2*(.35+.65*center)*(.3+.7*grow*grow);
          let h=low+(high-low)*tall*(random()<.05?1.45:.82);
          const w=cell*(.56+.33*random()), d=pitch*(.56+.33*random());
          const paint=random()<.86?here.paint:pick(), first=h;
          put(ring,turn,radius,w,d,h,0,paint,h>high*.2 && random()<.2?5:0);
          // Two tall neighbors are joined high above the street.
          if(min(h,last)>high*.24 && random()<.42)
            put(ring,turn-.5*span/columns,radius,step*.62,d*.16,cell*.13,min(h,last)*(.45+.4*random()),paint,1);
          last=h;
          if(h>low*2.4 && random()<.62) {
            const more=h*(.18+.4*random());
            put(ring,turn,radius,w*(.42+.3*random()),d*(.42+.3*random()),more,h,paint,1);
            h+=more;
          }
          if(first>high*.3) put(ring,turn,radius,cell*.045,cell*.045,h*(.12+.22*random()),h,paint,2);
          else if(random()<.2) put(ring,turn+(random()-.5)*.35*span/columns,radius,w*.32,d*.32,cell*(.06+.1*random()),h,paint,1);
        }
      }
    }
    // Landmarks: a few needles rise far above their neighborhood. The
    // farthest ones on the ground are tall enough to break the horizon.
    const needles=deck.bands?64:3+floor(random()*3);
    for(let i=0;i<needles;i++) {
      const out_=deck.bands?.12+.86*random()**.7:.3+.4*random();
      const turn=(i+.3+.4*random())/needles, radius=inner+(outer-inner)*out_;
      const h=deck.bands?90+390*out_*out_*(.45+.55*random()):deck.high*(1.15+.55*random()), paint=pick();
      let base=0, w=deck.bands?13+44*out_*random():deck.cell*2.1;
      for(const [part,taper] of [[.42,1],[.3,.7],[.18,.45],[.1,.16]]) {
        put(ring,turn,radius,w*taper,w*taper,h*part,base,paint,3);
        base+=h*part;
      }
    }
  });
  return sorted(out.bytes,decks);
}

// What a block measures on the screen follows its larger side. Masts are
// thin and go early. The vertex shader works out the same number.
export function measure(view,at) {
  const wide=max(view.getUint16(at+4,true),view.getUint16(at+6,true))/2, tall=view.getUint16(at+8,true);
  return view.getUint8(at+15)===2?tall*.35:max(wide,tall);
}
// Cut every deck into districts that can be left out when they are out of
// view. Inside one, the large blocks come first: the far ones need no more.
function sorted(bytes,decks) {
  const stride=strides.block, n=bytes.length/stride, view=new DataView(bytes.buffer,bytes.byteOffset,bytes.length);
  let total=0;
  const cuts=decks.map(({inner,outer,bands=1})=>{
    const around=max(8,min(28,round(PI*(inner+outer)/(outer-inner)*bands**.5)));
    const cut={first:total,around,bands};
    total+=around*bands;
    return cut;
  });
  const chunks=Array.from({length:total},()=>({first:0,count:0,ring:0,turn:0,half:0,near:0,far:0,top:0}));
  decks.forEach(({inner,outer},ring)=>{
    const {first,around,bands}=cuts[ring];
    for(let b=0;b<bands;b++) for(let a=0;a<around;a++)
      Object.assign(chunks[first+b*around+a],{ring,turn:(a+.5)/around,half:.5/around,
        near:inner+(outer-inner)*b/bands,far:inner+(outer-inner)*(b+1)/bands});
  });
  const keys=new Float64Array(n);
  for(let i=0;i<n;i++) {
    const at=i*stride, ring=view.getUint8(at+12), {inner,outer}=decks[ring], {first,around,bands}=cuts[ring];
    const band=min(bands-1,floor((view.getUint16(at+2,true)/32-inner)/(outer-inner)*bands));
    const id=first+band*around+floor(view.getUint16(at,true)/65536*around);
    chunks[id].count++;
    chunks[id].top=max(chunks[id].top,(view.getUint16(at+8,true)+view.getUint16(at+10,true))/128);
    keys[i]=(id*65536+65535-min(65535,round(measure(view,at))))*262144+i;
  }
  if(n>=262144) throw Error('街の部品が多すぎます。');
  keys.sort();
  const blocks=new Uint8Array(bytes.length), sizes=new Uint16Array(n);
  for(let i=0;i<n;i++) {
    const from=keys[i]%262144;
    blocks.set(bytes.subarray(from*stride,(from+1)*stride),i*stride);
    sizes[i]=65535-floor(keys[i]/262144)%65536;
  }
  let first=0;
  for(const c of chunks) {c.first=first;first+=c.count;}
  return {blocks,sizes,chunks:chunks.filter(c=>c.count)};
}
// Cars of one train share a seed, and with it their pace and direction.
function railways(decks,random) {
  const out=records(strides.block), put=blockWriter(out,random);
  decks.forEach((deck,ring)=>{
    const {lanes}=layout(deck), {pool}=deck;
    for(const {radius,cell:block} of lanes) {
      // The blocks grow toward the horizon; a train stays a train.
      const cell=min(block,9), trains=max(2,min(9,round(TAU*radius/(cell*80))));
      for(let t=0;t<trains;t++) {
        const start=(t+.6*random())/trains, seed=floor(random()*255), paint=pool[floor(random()*pool.length)];
        const cars=7+floor(random()*9), long=cell*1.3;
        for(let k=0;k<cars;k++) put(ring,start+k*long*1.06/(TAU*radius),radius+cell*.3,long,cell*.3,cell*.34,cell*(1.1+.5*(seed%3)),paint,4,seed);
      }
    }
  });
  return out.bytes;
}
function shuffled(bytes,stride,random) {
  const n=bytes.length/stride, swap=new Uint8Array(stride);
  for(let i=n-1;i>0;i--) {
    const j=floor(random()*(i+1));
    swap.set(bytes.subarray(i*stride,(i+1)*stride));
    bytes.copyWithin(i*stride,j*stride,(j+1)*stride);
    bytes.set(swap,j*stride);
  }
  return bytes;
}

function traffic(decks,random) {
  const out=records(strides.lane);
  decks.forEach((deck,ring)=>{
    const {lanes}=layout(deck);
    for(const {radius,cell} of lanes) {
      const n=round(TAU*radius/(cell*1.55));
      for(let i=0;i<n;i++) {
        const ahead=random()<.5?1:-1, v=out.next();
        v.turn(0,random());
        v.u16(2,(radius+ahead*cell*.13)*32);
        v.i16(4,cell*(.12+.7*random()**3)*128);
        v.i16(6,ahead*(.55+random())*cell*1.7*128);
        v.u8(8,ring);
        v.u8(9,ahead>0?0:1);
        v.u8(10,cell*(.45+.8*random())*8);
        v.u8(11,random()*255);
      }
    }
  });
  return shuffled(out.bytes,strides.lane,random);
}

// Small folk in flocks: each flock shares an orbit, a height and a pace.
function residents({flocks,near,far,floorY,ceiling},random) {
  const out=records(strides.resident);
  for(let f=0;f<flocks;f++) {
    const reach=random()**1.6, radius=near+(far-near)*reach;
    const y=floorY+(ceiling-floorY)*random(), speed=(random()<.5?-1:1)*(.35+random())*1.5;
    const paint=floor(random()*8), shape=floor(random()*8), start=random();
    const n=26+floor(random()*46), spread=2.4+radius*.055;
    for(let i=0;i<n;i++) {
      const v=out.next(), lag=random()**1.7;
      v.turn(0,start-(speed>0?1:-1)*lag*(9+radius*.16)/(TAU*radius));
      v.u16(2,(radius+(random()+random()-1)*spread)*64);
      v.i16(4,(y+(random()+random()-1)*spread*.7)*64);
      v.i16(6,speed*1024);
      v.u8(8,random()<.62?paint:floor(random()*8));
      v.u8(9,random()<.5?shape:floor(random()*8));
      v.u8(10,(.17+.2*random()+radius*.0011)*160);
      v.u8(11,random()*255);
      v.u16(12,0);
    }
  }
  return shuffled(out.bytes,strides.resident,random);
}

// Windows of light stand in tiers around the axis and face it.
function panels({tiers},random) {
  const out=records(strides.panel);
  for(const [radius,y,rise,count,size] of tiers) for(let i=0;i<count;i++) {
    const p=out.next(), wide=size*(.7+.9*random());
    p.turn(0,(i+.7*random())/count);
    p.u16(2,radius*(.93+.16*random())*64);
    p.i16(4,(y+rise*(random()-.5))*64);
    p.u8(6,wide*3);
    p.u8(7,wide*(.42+.34*random())*3);
    p.u8(8,floor(random()*6));
    p.u8(9,random()*255);
    p.u8(10,[0,0,0,1,2,4,5,6][floor(random()*8)]);
    p.i8(11,(random()<.5?-1:1)*(20+80*random()));
  }
  return out.bytes;
}

// Links from the core to the decks, cut into short straight pieces.
export const arcPieces=26;
function arcs(decks,count,random) {
  const out=records(strides.arc);
  for(let i=0;i<count;i++) {
    const ring=floor(random()*decks.filter(d=>!d.arch && !d.bands).length), deck=decks[ring];
    const turn=random(), radius=deck.inner+(deck.outer-deck.inner)*random();
    const lift=(deck.flip?-1:1)*radius*(.1+.3*random()), paint=random()<.55?0:random()<.6?4:2, phase=random()*255;
    for(let k=0;k<arcPieces;k++) {
      const a=out.next();
      a.turn(0,turn);
      a.u16(2,radius*64);
      a.i16(4,lift*64);
      a.u8(6,ring);
      a.u8(7,k);
      a.u8(8,paint);
      a.u8(9,phase);
      a.u16(10,deck.close?1:0);
      a.u16(12,0);
    }
  }
  return out.bytes;
}
export const orbitPieces=220;
function orbits(count) {
  const out=records(strides.orbit);
  for(let ring=0;ring<count;ring++) for(let line=0;line<5;line++) for(let k=0;k<orbitPieces;k++) {
    const o=out.next();
    o.u16(0,k);
    o.u8(2,ring);
    o.u8(3,line);
    o.u16(4,0);
    o.u16(6,0);
  }
  return out.bytes;
}
function beams(decks,random) {
  const out=records(strides.beam);
  decks.forEach((deck,ring)=>{
    if(deck.flip || deck.arch) return;
    const n=deck.bands?22:7+floor(random()*4);
    for(let i=0;i<n;i++) {
      const b=out.next();
      b.turn(0,(i+random()*.8)/n);
      b.u16(2,(deck.inner+(deck.outer-deck.inner)*(.15+.7*random()))*32);
      b.u8(4,ring);
      b.u8(5,[0,0,2,4,5][floor(random()*5)]);
      b.u8(6,random()*255);
      b.u8(7,min(9,deck.cell)*8);
    }
  });
  return out.bytes;
}

// A tree of light grows from the core: fibres climb in a trunk, part into a
// crown over the hanging rings, and run down as roots into the ground.
export const fibrePieces=34;
function tree({crown,roots,spread,leaves},random) {
  const lines=records(strides.fibre), petals=records(strides.leaf);
  const limbs=Array.from({length:11},()=>[random(),.45+.55*random()]);
  const limb=()=>{
    // Fibres gather in limbs, so the crown has boughs and gaps of sky.
    const [turn,reach]=limbs[floor(random()*limbs.length)];
    return [turn+(random()+random()-1)*.055,spread*reach*(.42+.6*random())];
  };
  for(let i=0;i<crown+roots;i++) {
    const down=i>=crown, [turn,reach]=limb(), phase=random()*255, paint=floor(random()*4);
    for(let k=0;k<fibrePieces;k++) {
      const v=lines.next();
      v.turn(0,turn);
      v.u16(2,reach*(down?1.5:1)*64);
      v.u8(4,k);
      v.u8(5,down?1:0);
      v.u8(6,phase);
      v.u8(7,paint);
    }
  }
  for(let i=0;i<leaves;i++) {
    const v=petals.next(), [turn,reach]=limb();
    v.turn(0,turn);
    v.u16(2,reach*64);
    v.u8(4,255*(1-.5*random()**1.8));
    v.u8(5,random()*4);
    v.u8(6,random()*255);
    v.u8(7,30+225*random()**2.2);
    for(let k=0;k<3;k++) v.i8(8+k,(random()+random()+random()-1.5)*(k===1?62:84));
    v.u8(11,0);
  }
  return {fibres:lines.bytes,leaves:petals.bytes};
}
// Light spills over the edges of the decks, down to the next ones.
function cascades(decks,random) {
  const out=records(strides.fall);
  decks.forEach((deck,ring)=>{
    if(deck.bands || deck.arch) return;
    const {inner,outer,cell}=deck, n=deck.flip?9:7;
    for(let i=0;i<n;i++) {
      const v=out.next(), inside=random()<(deck.flip?.75:.4);
      v.turn(0,(i+.75*random())/n);
      v.u16(2,(inside?inner-.2:outer+.2)*32);
      v.u16(4,(deck.flip?110+30*random():34+(outer-inner)*.7)*64);
      v.u8(6,min(84,cell*(3+5*random()))*3);
      v.u8(7,ring);
      v.u8(8,[0,0,6,1,3][floor(random()*5)]);
      v.u8(9,random()*255);
      v.u16(10,0);
    }
  });
  return out.bytes;
}
// Paper cranes in flocks of a thousand, and three great ones.
export const great=3;
function cranes(flocks,each,random) {
  const out=records(strides.bird);
  const put=(flock,lag,offset,paint,size)=>{
    const v=out.next();
    v.u8(0,flock);
    v.u8(1,random()*255);
    v.u16(2,lag*4096);
    offset.forEach((n,k)=>v.i8(4+k,n*127));
    v.u8(7,paint);
    v.u16(8,size*512);
    v.u16(10,0);
  };
  for(let i=0;i<great;i++) put(i,0,[0,0,0],i,34+9*random());
  for(let f=0;f<flocks;f++) for(let i=0;i<each;i++) {
    // Dense in the middle, with a long tail behind.
    const a=TAU*random(), h=2*random()-1, r=random()**.6, q=sqrt(1-h*h)*r;
    put(f,3.2*random()**2.4,[cos(a)*q,h*r,sin(a)*q],random()<.7?0:random()<.6?1:2,.42+.5*random()**2);
  }
  return out.bytes;
}

export function growExpanse(day=false,seed=0x4b414749) {
  const random=dice(seed+(day?977:0)), decks=day?dayDecks:nightDecks;
  return {
    ...city(decks,random),
    trains:railways(decks,random),
    lanes:traffic(decks,random),
    residents:residents(day?{flocks:190,near:60,far:430,floorY:-46,ceiling:150}:
      {flocks:250,near:24,far:380,floorY:-52,ceiling:130},random),
    panels:panels({tiers:day?[[205,26,60,34,15],[330,54,150,44,26],[520,130,280,40,48]]:
      [[52,34,34,16,4.2],[96,22,66,38,7.2],[164,30,120,52,13],[272,40,220,56,22],[470,90,320,48,42]]},random),
    arcs:arcs(decks,day?70:104,random),
    orbits:orbits(day?3:4),
    beams:beams(decks,random),
    ...tree(day?{crown:300,roots:90,spread:206,leaves:24000}:{crown:380,roots:170,spread:206,leaves:26000},random),
    falls:cascades(decks,random),
    birds:cranes(6,day?900:1100,random)
  };
}
// Everything a worker hands over instead of copying.
export const buffers=world=>Object.values(world).filter(ArrayBuffer.isView).map(v=>v.buffer);
