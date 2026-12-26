import { paintPaper } from './ink-paper.mjs';

// The shared wing hinges and the neck, chin and tail proportions of
// Soranowa native/core/Crane.cpp. Faces are projected after folding.
const { cos, sin, min, max, PI } = Math;

// Keep the curves in wing-local space; folding only changes the transform.
let pattern;
function wingPattern() {
  if(pattern)return pattern;
  const waves=new Path2D(),petals=[];
  for (let row = 0; row < 6; row++) {
    for (let col = 0; col < 8; col++) {
      const x = col*14+(row%2)*7, y = row*7;
      for (const r of [2,3.8,5.4,7]) {
        waves.moveTo(x-r,y);
        waves.arc(x,y,r,PI,PI*2);
      }
    }
  }
  for (const [x,y] of [[22,7],[52,9],[18,22]]) {
    for (let i=0; i<5; i++) {
      const phi=PI*2*i/5;
      const petal=new Path2D();
      petal.ellipse(x+2.16*cos(phi),y+2.16*sin(phi),1.95,1.57,phi,0,2*PI);
      petals.push(petal);
    }
  }
  pattern={waves,petals};
  return pattern;
}

function fold(g, a, b, c, paper, line, motif) {
  g.beginPath();
  g.moveTo(a.x,a.y); g.lineTo(b.x,b.y); g.lineTo(c.x,c.y); g.closePath();
  g.fillStyle = paper;
  g.fill();
  g.strokeStyle = '#ffebb0';
  g.lineWidth = line;
  g.stroke();
  if (!motif) return;
  const area=Math.abs((b.x-a.x)*(c.y-a.y)-(b.y-a.y)*(c.x-a.x));
  if(area<=140)return;
  g.save();
  g.clip();
  g.globalAlpha*=min(1,(area-140)/900);
  // Repeating seigaiha set in the wing's own plane. A moving wing carries
  // the pattern with it instead of sliding under a screen-space texture.
  g.transform((b.x-a.x)/84,(b.y-a.y)/84,(c.x-a.x)/29,(c.y-a.y)/29,a.x,a.y);
  const {waves,petals}=wingPattern();
  g.strokeStyle = '#fff3c5b8';
  g.lineWidth = .64;
  g.stroke(waves);
  g.fillStyle = '#fff3ddd6';
  for(const petal of petals) g.fill(petal);
  g.restore();
}


// Match DisplayOS spatial/guide.rs. A powered stroke accelerates the body
// first. The two rigid paper wings follow with a small delay, opposing the
// body's roll in a turn. Sample the playhead directly for reversible flight.
function stroke(time,bank) {
  const phase=2*PI*(time%6/6-.25),s=sin(phase),c=cos(phase);
  const thrust=(.5+.5*c)**4,drive=4*phase,wing=sin(drive-.44),drift=2*s*c;
  return {
    flutter:.046+.029*drift+thrust*(.086-.218*wing)-.018*wing,
    counter:-.067*bank*(1-.58*thrust),
    lift:.047*drift+.077*thrust*sin(drive),
    pitch:.014*c+.045*thrust*cos(drive),
    roll:.42*bank+.024*s
  };
}

// Keep the original authored hinge and camera pose for the ink film.
export function crane(cam, folds, pose, time, bank, touring, night=false) {
  const {width,height}=cam;
  // The bird keeps its place on the lens. Seen from far out it steps back,
  // so that it doesn't hide the world the visitor pulled away to see.
  const back=1/(1+max(0,(cam.distance??0)-90)/190);
  const k=(night ? .96 : min(1,.604*width/height))*back, m=pose.subarray(7);
  const motion=touring?{flutter:pose[6],counter:0,lift:0,pitch:0,roll:0}:stroke(time,bank);
  if(!night)motion.lift=0;
  return {
    paint:device=>paintPaper(device,cam,folds,m,!night,k,motion),
    fallback:g=>reference(g,cam,folds,m,night,k,motion)
  };
}

function reference(g,cam,folds,m,night,k,{flutter,counter,lift,pitch,roll}) {
  const {width,height,focal}=cam;
  const cp=cos(pitch),sp=sin(pitch),cr=cos(roll),sr=sin(roll);
  function project(i) {
    const side=folds[i+4],f=side*flutter+Math.abs(side)*counter;
    const h=folds[i+1]-Math.fround(.12);
    const x=folds[i]*cos(f)-h*sin(f);
    const raised=folds[i]*sin(f)+h*cos(f)+Math.fround(.12);
    const y=cp*raised-sp*folds[i+2],z=sp*raised+cp*folds[i+2];
    const a=(m[0]*x+m[4]*y+m[8]*z)*k, b=(m[1]*x+m[5]*y+m[9]*z)*k;
    const depth=-m[14]-(m[2]*x+m[6]*y+m[10]*z)*k;
    return {
      x:width/2+focal*(m[12]*k+a*cr-b*sr)/depth,
      y:height/2-focal*(m[13]+a*sr+b*cr+lift)/depth, depth
    };
  }
  const faces=[];
  for(let i=0;i<folds.length;i+=15){
    const a=project(i), b=project(i+5), c=project(i+10);
    const light=folds[i+3];
    let color=light>.97?'#ff6022':light>.87?'#fc4e18':light>.7?'#e84115':light>.45?'#d33114':'#982617';
    if(light>1) {
      const gradient=g.createLinearGradient(a.x,a.y,b.x,b.y);
      gradient.addColorStop(0,night?'#922022':'#af1a15');
      gradient.addColorStop(.4,night?'#f86e24':'#f63b12');
      gradient.addColorStop(.84,night?'#ffc458':'#ff6327');
      gradient.addColorStop(1,night?'#fff2bc':'#ffc578');
      color=gradient;
    } else if(night) {
      const gradient=g.createLinearGradient(a.x,a.y,c.x,c.y);
      gradient.addColorStop(0,light>.86?'#ffcd69':light>.55?'#f47a28':'#a43319');
      gradient.addColorStop(.52,light>.8?'#ff8538':'#bc3814');
      gradient.addColorStop(1,light>.7?'#ffc373':'#7a2119');
      color=gradient;
    }
    faces.push({a,b,c,color,depth:a.depth+b.depth+c.depth,wing:night?light>.44:folds[i+4]!==0 && light>.9});
  }
  for(const f of faces.sort((a,b)=>b.depth-a.depth))
    fold(g,f.a,f.b,f.c,f.color,max(.54,min(width,height)*.00132),f.wing);
}
