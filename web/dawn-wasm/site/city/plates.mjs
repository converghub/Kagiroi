import { plate } from '../look.mjs';

// The one label the city's canvases write: a small plate of Dawn with a dot
// for its kind. The scene behind it keeps its own light, and so do the lines
// that lead to a label; the plate and its words follow the look. `tone` is
// the name of a color in it.
export function chip(g,x,y,w,h,text,tone='live',{strong=false,arrow=false}={}) {
  g.save();
  g.beginPath();
  g.roundRect(x,y,w,h,Math.min(plate.radius,h/2));
  g.fillStyle=plate.ground;
  g.fill();
  g.strokeStyle=strong?plate[tone]:plate.line;
  g.lineWidth=strong?1.5:1;
  g.stroke();
  g.fillStyle=plate[tone];
  g.beginPath();
  g.arc(x+11,y+h/2,2.6,0,Math.PI*2);
  g.fill();
  g.fillStyle=plate.ink;
  g.textAlign='left';
  g.textBaseline='middle';
  g.fillText(text,x+19,y+h/2+.5,w-(arrow?38:26));
  if (arrow) {
    g.beginPath();
    g.moveTo(x+w-14,y+h/2-4);
    g.lineTo(x+w-10,y+h/2);
    g.lineTo(x+w-14,y+h/2+4);
    g.strokeStyle=plate.soft;
    g.lineWidth=1.4;
    g.stroke();
  }
  g.restore();
}
