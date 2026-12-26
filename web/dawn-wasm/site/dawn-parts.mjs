// One real Dawn sheet per visible receipt. Text stays in the document for
// copying, accessibility and older DisplayOS bundles. No screenshot or
// document content is sent to the painter.
export function windowTitle(title,dismiss) {
  const bar=document.createElement('div');
  bar.className='window-title';
  const heading=document.createElement('h2');
  heading.textContent=title;
  bar.append(heading);
  if (dismiss) {
    const close=document.createElement('button');
    close.type='button';
    close.className='window-close';
    close.textContent='閉じる';
    close.onclick=dismiss;
    bar.append(close);
  }
  return bar;
}

let paint,look=0,resize;
const mounted=new Set();

export function connectParts(send) {
  if (!paint) install();
  paint=send;
  refreshParts();
}
export function refreshParts() {
  look++;
  for (const item of mounted) item.refresh();
}
function install() {
  resize=new ResizeObserver(entries=>{
    for (const {target} of entries) target.refresh();
  });
  addEventListener('resize',()=>{for (const item of mounted) item.refresh();});

  class Comparison extends HTMLElement {
    #pending;
    #painting=false;
    #last;
    #canvas;
    connectedCallback() {
      mounted.add(this);
      resize.observe(this);
      this.refresh();
    }
    disconnectedCallback() {
      resize.unobserve(this);
      mounted.delete(this);
      this.#pending=this.#last=undefined;
    }
    refresh() {
      if (!paint || !this.values || !this.isConnected) return;
      const width=Math.floor(this.clientWidth);
      const density=devicePixelRatio>1?2:1;
      const key=[width,density,look,...this.values].join('/');
      if (key===this.#last) return;
      this.#last=key;
      this.#pending=undefined;
      if (!width) return;
      if (width<240 || width>864) return this.#fallback();
      this.#pending={key,width,density,values:this.values};
      if (!this.#painting) this.#draw();
    }
    #fallback() {
      this.removeAttribute('data-painted');
      this.#canvas?.remove();
    }
    async #draw() {
      this.#painting=true;
      try {
        while (this.#pending) {
          const {key,width,density,values}=this.#pending;
          this.#pending=undefined;
          try {
            const {pixels}=await paint({width,density,values});
            if (key!==this.#last || !this.isConnected) continue;
            if (!(pixels instanceof Uint8ClampedArray) || !pixels.length) {
              this.#fallback();continue;
            }
            const image=new ImageData(pixels,width*density);
            const canvas=this.#canvas??=document.createElement('canvas');
            canvas.setAttribute('aria-hidden','true');
            canvas.width=image.width;
            canvas.height=image.height;
            canvas.getContext('2d').putImageData(image,0,0);
            if (!canvas.isConnected) this.append(canvas);
            this.dataset.painted='dawn';
          } catch {
            if (key===this.#last) this.#fallback();
          }
        }
      } finally { this.#painting=false; }
    }
  }
  customElements.define('dawn-comparison',Comparison);
}

// All amounts are non-negative 32-bit counters. An unavailable metric,
// signed increase or partial set falls back to text. Never wrap to a gain.
export function comparison(list,header,first=[],second=[]) {
  const rows=[0,5].includes(header[0])?3:4;
  const valid=values=>values.length===(header[1]===0?0:rows) &&
    values.every(n=>Number.isInteger(n) && n>=0 && n<=0xffffffff);
  if (!valid(first) || !(header[0]===4 ? second.length===0 : valid(second))) return list;
  const pad=values=>Array.from({length:4},(_,i)=>values[i]??0);
  const table=document.createElement('dawn-comparison');
  table.values=[...header,...pad(first),...pad(second)];
  table.append(list);
  return table;
}
