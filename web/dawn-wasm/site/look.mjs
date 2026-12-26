// The page's side of the look Dawn is drawn in. DisplayOS writes its theme
// as the settings file does, one `name value` a line, and everything the
// page draws itself (its windows in CSS, the plates and words on the city's
// canvases) takes its colors from here. A theme, or one color the user set,
// therefore reaches the page as it reaches the shell.
const part=v=>Math.round(Math.min(255,Math.max(0,v))).toString(16).padStart(2,'0');
const css=(rgb,alpha)=>'#'+rgb.map(part).join('')+(alpha===undefined || alpha>=1?'':part(alpha*255));
const mix=(a,b,t)=>a.map((v,i)=>v+(b[i]-v)*t);
function light(rgb) {
  const [r,g,b]=rgb.map(v=>(v/=255)<=.04045?v/12.92:((v+.055)/1.055)**2.4);
  return .2126*r+.7152*g+.0722*b;
}
export function contrast(a,b) {
  const [x,y]=[light(a),light(b)];
  return (Math.max(x,y)+.05)/(Math.min(x,y)+.05);
}

export function readLook(text) {
  const tokens=new Map(text.trim().split('\n').map(line=>line.split(' ')));
  const color=name=>{
    const hex=tokens.get(name);
    if (!/^[0-9a-f]{6}$/.test(hex)) throw Error('テーマの色 '+name+' を読めません。');
    return [0,2,4].map(i=>parseInt(hex.slice(i,i+2),16));
  };
  const number=name=>{
    const value=tokens.get(name);
    if (!/^\d{1,3}$/.test(value)) throw Error('テーマの値 '+name+' を読めません。');
    return Number(value);
  };
  const ground=color('ground'), card=color('card'), line=color('line'), ink=color('ink');
  const mark=color('brand'), radius=number('radius'), strength=number('line_alpha')/255;
  const bright=ground[0]+ground[1]+ground[2]>=384;
  const hair=share=>css(line,share);
  return {
    scheme:bright?'light':'dark',
    vars:{
      ground:css(ground),
      sheet:css(card),
      // Two steps from the sheet: a key or a heading above it, a field in it.
      'sheet-raised':css(mix(card,line,.04)),
      well:css(mix(card,ground,.4)),
      // A plate over a picture hides it more than a panel hides the light.
      plate:css(card,Math.max(number('card_alpha')/255,.94)),
      line:hair(Math.min(.6,strength*1.15)),
      'line-strong':hair(Math.min(.85,strength*2.2)),
      tint:hair(Math.min(.12,strength*.65)),
      'tint-strong':hair(Math.min(.22,strength*1.2)),
      ink:css(ink),
      'ink-soft':css(color('ink_soft')),
      'ink-faint':css(color('ink_faint')),
      'term-ink':css(color('term_ink')),
      cool:css(color('accent')),
      ok:css(color('ok')),
      // Warm words, and the warm fill with the ink that is read on it. The
      // two differ where the sheet is light.
      warm:css(color('attention')),
      mark:css(mark),
      'mark-ink':css(contrast(ink,mark)>=contrast(ground,mark)?ink:ground),
      shade:bright?'#0004':'#000b',
      radius:(radius?radius+2:0)+'px',
      'radius-small':radius+'px'
    },
    mono:tokens.get('font')==='mono'
  };
}

// What the canvases of the page draw plates and words with. Filled from the
// same tokens; the values here are those of the look the shell starts in.
export const plate={
  light:false, ground:'#15151af0', well:'#101014', line:'#ffffff2a', ink:'#ededef', soft:'#a1a1ac',
  live:'#7aa8ff', ok:'#5bd6a0', warm:'#f5b454', mark:'#f5b454', markInk:'#09090b', radius:6
};

let written;
// Returns whether the page has changed.
export function wearLook(text,root=document.documentElement) {
  if (!text || text===written) return false;
  const look=readLook(text), {vars}=look;
  written=text;
  root.dataset.look=look.scheme;
  for (const [name,value] of Object.entries(vars)) root.style.setProperty('--'+name,value);
  if (look.mono) root.style.setProperty('--face','var(--mono)'); else root.style.removeProperty('--face');
  document.querySelector('meta[name=theme-color]')?.setAttribute('content',vars.ground);
  Object.assign(plate,{
    light:look.scheme==='light', ground:vars.plate, well:vars.well, line:vars['line-strong'], ink:vars.ink, soft:vars['ink-soft'], live:vars.cool,
    ok:vars.ok, warm:vars.warm, mark:vars.mark, markInk:vars['mark-ink'], radius:parseInt(vars['radius-small'])
  });
  return true;
}
