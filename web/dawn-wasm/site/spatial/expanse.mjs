import { dayDecks, nightDecks, strides, arcPieces, orbitPieces, fibrePieces } from './expanse-plan.mjs';
import { frustum } from './cull.mjs';
import { footprint, strandVertex, strandFragment } from './filter.mjs';

// Draw the outer world in the space of the native scene, after its opaque
// parts and before its glass. Every pattern is evaluated on the surface and
// filtered by its own footprint, so a tower keeps its windows close by and
// settles into an even glow at a kilometre instead of shimmering.
const DECKS=10;
const common=`#version 300 es
precision highp float;
precision highp int;
uniform mat4 screen;
uniform vec3 eye;
uniform vec2 resolution;
uniform float focal,time,day,memory;
uniform vec3 anchor;
uniform vec4 decks[${DECKS}];
uniform vec3 rims[${DECKS}];
// The way up from a deck, and for a ring on its edge its axis and radius.
uniform vec4 frames[${DECKS}];
uniform float born;
const float TAU=6.28318531;
const vec3 paints[8]=vec3[8](vec3(.16,.66,1.),vec3(.2,.42,1.),vec3(.52,.33,1.),vec3(1.,.3,.62),
  vec3(1.,.6,.19),vec3(.26,.96,.7),vec3(.56,.76,1.),vec3(1.,.36,.2));
const vec3 inks[8]=vec3[8](vec3(.05,.47,.74),vec3(.13,.29,.72),vec3(.41,.25,.68),vec3(.83,.2,.42),
  vec3(.86,.47,.07),vec3(.05,.56,.42),vec3(.24,.3,.42),vec3(.8,.22,.12));
vec3 paint(float i){return mix(paints[int(i)&7],inks[int(i)&7],day);}
float hash(float n){n=fract(n*.1031);n*=n+33.33;n*=n+n;return fract(n);}
float hash2(vec2 p){
  vec3 q=fract(p.xyx*vec3(.1031,.103,.0973));
  q+=dot(q,q.yzx+33.33);
  return fract((q.x+q.y)*q.z);
}
float deckTurn(int ring,float turn){return TAU*turn+decks[ring].y*time;}
vec3 place(int ring,float angle,float radius,float y){
  vec4 d=decks[ring];
  vec2 p=vec2(cos(angle),sin(angle))*radius;
  return anchor+vec3(p.x,d.x+y+d.z*dot(p,vec2(cos(d.w),sin(d.w))),p.y);
}
void stand(int ring,float angle,float r,out vec3 at,out vec3 along,out vec3 up,out vec3 side){
  vec4 f=frames[ring];
  float c=cos(angle),s=sin(angle);
  if(f.w>0.){
    vec3 u=normalize(vec3(f.z,0.,-f.x)),v=cross(f.xyz,u),out_=u*c+v*s;
    at=anchor+vec3(0.,decks[ring].x,0.)+out_*f.w+f.xyz*(r-f.w);
    along=v*c-u*s;up=-out_;side=f.xyz;
  } else {
    at=place(ring,angle,r,0.);
    along=vec3(-s,0.,c);up=vec3(0.,f.y,0.);side=vec3(c,0.,s);
  }
}
// The world rises from its middle outward when it is first seen.
float risen(int ring,float r){
  float far=frames[ring].w>0.?frames[ring].w*.9:r;
  float k=clamp(born*.85-far*.0019,0.,1.);
  k=1.-k;
  return 1.-k*k*k;
}
// Through thin air the great arches stay visible across the sky.
float clear(int ring){return frames[ring].w>0.?.52:1.;}
// Aerial perspective toward the sky of the same scene, so the farthest
// deck dissolves into the horizon behind it.
vec3 horizon(vec3 v){
  float h=v.y+.057;
  float east=pow(clamp(dot(v.xz,vec2(-.486,-.874)),0.,1.),12.);
  vec3 night=vec3(.016,.056,.148)+mix(vec3(.02,.105,.17),vec3(.37,.2,.1),east)*exp2(-9.*abs(h));
  vec3 dawn=mix(vec3(.75,.7,.735),vec3(1.,.93,.86),smoothstep(-.5,.16,v.y));
  return mix(night,dawn,day);
}
// Stepping back to take in the whole thins the air in proportion.
float veil(float d){
  float back=max(0.,length(eye-anchor)-70.);
  return 1.-exp2(-pow(d/(mix(500.,560.,day)+1.5*back),1.4));
}
// How far something lies behind what the eye is on, 0 to 1. The lens
// softens by it, and small things give up their light by it.
float remote(float d){
  float back=max(0.,length(eye-anchor)-70.);
  return smoothstep(50.+.62*back,340.+1.08*back,d);
}
float sharp(float d){return 1.-.96*remote(d);}
vec3 air(vec3 c,vec3 v,float d){
  c=mix(c,horizon(v),veil(d)*.94);
  return mix(c,vec3(dot(c,vec3(.3,.59,.11)))*vec3(1.,.975,.946),memory*.81);
}
// One slow front of light leaves the core and crosses every deck.
float front(float radius){
  float r=mod(time*46.,1150.);
  float d=(radius-r)/(5.+.05*r);
  return exp(-d*d)*(1.-r/1150.);
}
`;

const blockVertex=`
layout(location=0) in float turn;
layout(location=1) in float radius;
layout(location=2) in vec4 size;
layout(location=3) in vec4 look;
uniform float limit;
out vec3 at;
out vec2 wall;
out float rise;
flat out vec3 normal;
flat out vec4 kind;
flat out vec4 form;
flat out float solid;
void main(){
  int ring=int(look.x), face=gl_VertexID/6;
  int k=int[6](0,1,2,2,1,3)[gl_VertexID%6];
  vec2 corner=vec2(k&1,k>>1)*2.-1.;
  float angle=deckTurn(ring,turn/65536.), r=radius/32.;
  if(look.w==4.){
    // Trains: the seed they share sets their pace and direction.
    float seed=look.z/255.;
    angle+=(fract(seed*127.5)<.25?-1.:1.)*(9.+22.*seed)*time/(frames[ring].w>0.?frames[ring].w:r);
  }
  vec3 extent=vec3(size.x/512.,size.z/256.,size.y/512.);
  float base=size.w/128.;
  // Too small to matter from here: sink into the ground before being left out.
  float measure=max(max(size.x,size.y)*.5,size.z)*(look.w==2.?.35:1.);
  float lift=risen(ring,r)*(limit>0.?smoothstep(limit,limit*1.6+1.,measure):1.);
  extent.y*=lift;base*=lift;
  vec3 foot,along,up,side;
  stand(ring,angle,r,foot,along,up,side);
  vec3 c=foot+up*(base+extent.y+.05);
  // Thinner than a pixel, a tower breaks up into dashes. Keep it a pixel
  // wide and let the air shine through instead.
  float away=max(distance(c,eye),.1), least=.62*away/focal;
  vec2 grown_=max(vec2(1.),least/max(extent.xz,vec2(.0001)));
  solid=pow(1./max(grown_.x,grown_.y),look.w==2.?1.:.7);
  extent.xz*=grown_;
  // From afar the cars of a train close up to one band.
  if(look.w==4.)extent.x*=1.+.34*remote(away);
  // Only the three faces turned to the eye leave the vertex stage.
  vec3 to=eye-c;
  vec3 turned=vec3(dot(to,along)<0.?-1.:1.,dot(to,up)<0.?-1.:1.,dot(to,side)<0.?-1.:1.);
  vec3 p,n;
  float half_;
  if(face==0){p=vec3(turned.x,corner.y,corner.x);n=along*turned.x;wall=vec2(p.z*extent.z,0.);half_=extent.z;}
  else if(face==1){p=vec3(corner.x,turned.y,corner.y);n=up*turned.y;wall=vec2(p.x*extent.x,p.z*extent.z);half_=extent.x;}
  else {p=vec3(corner.x,corner.y,turned.z);n=side*turned.z;wall=vec2(p.x*extent.x,0.);half_=extent.x;}
  vec3 q=p*extent;
  at=c+along*q.x+up*q.y+side*q.z;
  rise=base+extent.y*(1.+p.y);
  if(face!=1)wall.y=rise;
  normal=n;
  // Half width of the face, roof or wall, clear air, distance from the core.
  form=vec4(half_,face==1?1.:0.,clear(ring),frames[ring].w>0.?frames[ring].w:r);
  // Paint, seed, kind, and the height of the roof the face belongs to.
  kind=vec4(look.y,look.z/255.,look.w,base+2.*extent.y);
  gl_Position=lift<=.001?vec4(2.,2.,2.,1.):screen*vec4(at,1.);
}
`;
const blockFragment=footprint+`
in vec3 at;
in vec2 wall;
in float rise;
flat in vec3 normal;
flat in vec4 kind;
flat in vec4 form;
flat in float solid;
out vec4 result;
// Rooms of one scale: lit or dark by a stable hash, area-filtered.
vec2 rooms(vec2 p,vec2 cell,vec2 fill,float seed,float share){
  vec2 st=p/cell, w=max(fwidth(st),vec2(.0001));
  vec2 id=floor(st);
  float h=hash2(id+seed*vec2(71.,113.));
  vec2 c=clamp((fill*.5-abs(fract(st)-.5))/w+.5,0.,1.);
  float seen=1.-smoothstep(.3,1.05,max(w.x,w.y));
  float mean=fill.x*fill.y*share*1.12;
  return vec2(mix(mean,c.x*c.y*step(1.-share,h)*(.35+.65*fract(h*7.13)),seen),h*seen);
}
// A wall of moving pictures on the tall towers: bars, waves or signs.
float picture(vec2 p,float seed){
  float t=time*(.4+seed);
  if(seed<.34){
    vec2 g=p*vec2(1.1,1.), id=floor(g), w=fwidth(g);
    float level=.5+.5*sin(id.x*1.7+t*2.+sin(id.x*.7-t));
    vec2 c=clamp((.4-abs(fract(g)-.5))/max(w,vec2(.001))+.5,0.,1.);
    return mix(.3,c.x*c.y*step(fract(id.y*.0714),level),1.-smoothstep(.3,1.,max(w.x,w.y)));
  }
  if(seed<.67){
    float a=sin(p.x*.9+t*2.3)+sin(p.y*.31-t*1.7)+sin((p.x+p.y)*.23+t);
    return smoothstep(.2,1.4,a)*.8+.12;
  }
  vec2 g=vec2(p.x*.8,p.y*.36-t*1.4), id=floor(g), q=fract(g)*7.-1., w=fwidth(g);
  vec2 cell=floor(q);
  if(min(q.x,q.y)<0.||max(q.x,q.y)>=5.)return 0.;
  cell.x=min(cell.x,4.-cell.x);
  return mix(.3,step(.45,hash2(cell+id*7.+seed*19.)),1.-smoothstep(.1,.4,max(w.x,w.y)));
}
void main(){
  vec3 v=at-eye;
  float d=length(v);
  v/=d;
  vec3 tint=paint(kind.x), n=normal;
  float seed=kind.y, wave=front(form.w);
  float key=max(0.,dot(n,normalize(vec3(-.37,.67,.52))));
  float graze=1.-abs(dot(n,v));
  graze*=graze;
  vec3 c;
  if(kind.z==2.){
    c=mix(tint*.9+.1,tint,day);
    float blink=.5+.5*sin(time*2.1+seed*40.);
    c+=(1.-day)*tint*smoothstep(kind.w-.6,kind.w,rise)*blink*2.;
  } else if(kind.z==4.){
    // A train: one bright band of windows on a dark shell.
    float band=form.y>.5?.25:1.;
    float pane=stripe(wall.x*2.3/max(form.x,.1),.72,fwidth(wall.x)*2.3/max(form.x,.1));
    c=mix(vec3(.02,.05,.12)+mix(tint,vec3(1.,.9,.74),.3)*band*(.2+.75*pane),mix(vec3(.97),tint,.25+.6*band*pane),day);
  } else if(form.y>.5){
    // Roofs carry plant, tracks and a lit parapet.
    vec2 g=rooms(wall+seed*17.,vec2(.47),vec2(.72),seed,.5);
    float track=lattice(wall/1.7+seed,.6);
    vec3 night=mix(vec3(.01,.022,.058),tint*.1,.5)+tint*(.26*g.x+.2*track)+tint*.04;
    vec3 noon=mix(vec3(.945,.93,.905),tint,.07+.34*g.x+.15*track);
    c=mix(night,noon,day);
  } else {
    float sunk=clamp(rise/7.,0.,1.);
    vec2 fine=rooms(vec2(wall.x+seed*31.,wall.y),vec2(.31,.42),vec2(.58,.5),seed,.34+.3*seed);
    vec2 hall=rooms(vec2(wall.x+seed*11.,wall.y),vec2(1.9,3.1),vec2(.86,.8),seed+.37,.3);
    vec3 warm=mix(tint,vec3(1.,.74,.42),step(.66,fract(fine.y*13.7)));
    float band=exp2(-14.*abs(fract(wall.y*.055-time*.05*(.4+seed)+seed)-.5));
    float ledge=stripe(wall.y/3.1+.5,.07,fwidth(wall.y)/3.1);
    float crown=exp2(-1.6*max(0.,kind.w-rise));
    // Light runs down the corners of every third tower.
    float px=max(fwidth(wall.x),.0001), corner=clamp((.07+.6*px-(form.x-abs(wall.x)))/px+.5,0.,1.)*min(1.,.16/px);
    corner*=step(.62,fract(seed*7.7))*step(2.,kind.w);
    // Far away the windows are an even glow. Shade it by the turn of the
    // wall and its height, so a tower keeps its shape at any distance.
    float shape=mix(.4,1.12,key)*(.42+.58*clamp(rise/max(kind.w,3.),0.,1.));
    vec3 body=mix(vec3(.006,.015,.045),tint*.07,.45)*(.55+.9*key)+vec3(.012,.03,.066)*graze*2.;
    vec3 night=body+warm*fine.x*(.6+.7*seed)*shape*1.35+tint*hall.x*.17*shape;
    night+=tint*(ledge*.24+band*.13+crown*.5+corner*.95);
    if(kind.z==5.){
      float in_=smoothstep(0.,.3,form.x-abs(wall.x)-.12*form.x)*smoothstep(1.2,2.2,rise)*smoothstep(.4,1.4,kind.w-rise);
      float shown=picture(vec2(wall.x*2.2/max(.6,form.x)*1.4,rise*2.6/max(.6,form.x)),seed);
      night=mix(night,tint*.1+mix(tint,vec3(1.),.22)*shown*1.15,in_*.92);
    }
    // Streets glow upward into the lowest floors.
    night+=mix(tint,vec3(.2,.5,1.),.5)*.3*exp2(-rise*.75);
    night+=horizon(reflect(v,n))*graze*.85;
    vec3 noon=mix(vec3(.76,.81,.93),vec3(1.,.985,.955),smoothstep(0.,.6,key+.12))*(.9+.1*sunk);
    noon=mix(noon,mix(vec3(.42,.53,.72),tint,.42),fine.x*.62);
    noon=mix(noon,tint,clamp(ledge*.5+crown*.45+hall.x*.2+corner*.7,0.,1.));
    if(kind.z==5.)noon=mix(noon,tint,.5*picture(vec2(wall.x*3./max(.6,form.x),rise*2.6/max(.6,form.x)),seed)*smoothstep(1.2,2.2,rise));
    noon*=mix(.87,1.,sunk);
    c=mix(night,noon,day);
  }
  c+=wave*mix(tint*.75+vec3(.05,.16,.2),vec3(.16,.09,.02),day);
  float off=d*form.z, gone=remote(off);
  // Lit edges and signs sink into the tone of their wall.
  c=mix(c,mix(vec3(dot(c,vec3(.3,.59,.11))),c,.72)*mix(.86,1.,day),gone*(kind.z==4.?.7:.4));
  result=vec4(mix(horizon(v),air(c,v,off),solid),sharp(off));
}
`;

// Four strips close each deck: its floor, its underside and both edges.
const deckVertex=`
const int PIECES=192;
out vec3 at;
out vec2 polar;
flat out int part;
flat out int ring;
void main(){
  ring=gl_InstanceID;
  int quad=gl_VertexID/6;
  part=quad/PIECES;
  int k=int[6](0,1,2,2,1,3)[gl_VertexID%6];
  float t=float(quad%PIECES+(k&1))/float(PIECES), s=float(k>>1);
  vec2 rim=rims[ring].xy;
  float arch=frames[ring].w, thick=.012*(rim.y-rim.x)+(arch>0.?4.:.5);
  float open=risen(ring,rim.x);
  float r=part<2?mix(rim.x,rim.y,s*open):part==2?rim.x:mix(rim.x,rim.y,open);
  float y=part==0?0.:part==1?-thick:-thick*s;
  polar=vec2(t,part<2?r:s);
  vec3 along,up,side;
  stand(ring,deckTurn(ring,t),r,at,along,up,side);
  at+=up*y;
  gl_Position=open<=.001?vec4(2.,2.,2.,1.):screen*vec4(at,1.);
}
`;
const deckFragment=footprint+`
in vec3 at;
in vec2 polar;
flat in int part;
flat in int ring;
out vec4 result;
void main(){
  vec3 v=at-eye;
  float d=length(v);
  v/=d;
  vec2 rim=rims[ring].xy;
  float width=min(rim.y-rim.x,240.), scale=width/28.;
  vec3 tint=paint(rims[ring].z);
  vec3 c;
  if(part<2){
    float r=polar.y, arc=polar.x*TAU*rim.x;
    vec2 st=vec2(arc,r-rim.x)/scale;
    float fine=lattice(st*1.9,.55), block=lattice(st/2.6,.8), broad=lattice(st/9.4,1.2);
    vec2 cell=floor(st*.95), w=fwidth(st*.95);
    float h=hash2(cell+float(ring)*17.);
    float chip=step(.7,h)*(1.-smoothstep(.35,1.1,max(w.x,w.y)))*fract(h*9.1);
    float edge=exp2(-abs(min(r-rim.x,rim.y-r))*3.2/scale);
    float run=pow(.5+.5*cos(TAU*(polar.x*36.-time*.11*(mod(float(ring),2.)*2.-1.))),24.);
    float line=.16*fine+.34*block+.62*broad+.24*chip+edge*(.8+1.4*run);
    // The back of a deck is hull: ribs, few lights, no streets.
    if(part==1)line=.1*fine+.3*broad+.34*stripe(polar.x*240.,.1,fwidth(polar.x)*240.)+edge*(.6+1.4*run);
    if(part==1){
      vec2 plate=st*5.5, port=floor(plate), near=fwidth(plate);
      float g=hash2(port+float(ring)*31.);
      vec2 inside=clamp((vec2(.3,.17)-abs(fract(plate)-.5))/max(near,vec2(.001))+.5,0.,1.);
      line+=mix(.05,inside.x*inside.y*step(.8,g)*(.5+1.6*fract(g*17.)),1.-smoothstep(.4,1.1,max(near.x,near.y)))+.16*lattice(plate/2.,.5);
    }
    vec3 night=vec3(.007,.017,.046)+tint*line*.62+vec3(.02,.07,.15)*.35;
    vec3 noon=mix(vec3(.915,.895,.862),tint,clamp(line*.62,0.,.9));
    c=mix(night,noon,day)+front(r)*mix(tint*.8,vec3(.12,.07,.02),day);
  } else {
    float lamps=stripe(polar.x*(ring<2?420.:640.),.34,fwidth(polar.x)*(ring<2?420.:640.));
    float bright=exp2(-6.*abs(polar.y-.32));
    c=mix(vec3(.01,.03,.08)+tint*(.25+1.1*lamps)*bright,mix(vec3(.86,.83,.79),tint,lamps*bright),day);
  }
  result=vec4(air(c,v,d*clear(ring)),sharp(d*clear(ring)));
}
`;

// The bottom of the world: a plane of cells under everything.
const floorVertex=`
out vec3 at;
void main(){
  int k=int[6](0,1,2,2,1,3)[gl_VertexID];
  vec2 p=(vec2(k&1,k>>1)*2.-1.)*2600.;
  at=anchor+vec3(p.x,-298.,p.y);
  gl_Position=screen*vec4(at,1.);
}
`;
const floorFragment=footprint+`
in vec3 at;
out vec4 result;
void main(){
  vec3 v=at-eye;
  float d=length(v);
  v/=d;
  vec2 p=at.xz-anchor.xz;
  float r=length(p);
  vec2 st=p/21.;
  float grid=lattice(st,.7), avenue=lattice(st/6.,1.4);
  float rings=stripe(r/64.-time*.02,.03,fwidth(r)/64.);
  // Etched traces run cell to cell; some carry a moving packet of light.
  vec2 q=p/5.25, id=floor(q), f=fract(q), w=max(fwidth(q),vec2(.0001));
  float h=hash2(id), k=hash2(id+91.);
  vec2 bars=clamp((vec2(.045)-abs(f.yx-.5))/w.yx+.5,0.,1.);
  vec2 have=vec2(step(.36,hash2(vec2(id.y,floor(id.x/5.)))),step(.44,hash2(vec2(id.x+57.,floor(id.y/5.)))));
  vec2 go=pow(.5+.5*cos(TAU*(q/vec2(9.,11.)+vec2(k*.2)-time*(vec2(.12,.09)+.1*vec2(hash(id.y),hash(id.x))))),vec2(20.));
  float traces=dot(bars*have,vec2(.34)+go*1.5);
  float node=clamp((.17-length(f-.5))/max(w.x,w.y)+.5,0.,1.)*step(.8,h);
  float far=smoothstep(.25,.9,max(w.x,w.y));
  float lamp=mix(traces+node*(.6+.4*sin(time*1.7+k*40.)),.075,far);
  float mist=smoothstep(2500.,900.,r);
  vec3 tint=mix(vec3(.1,.42,1.),vec3(.52,.3,1.),.5+.5*sin(r*.011+atan(p.y,p.x)*2.));
  vec3 c=vec3(.008,.022,.062)+tint*(.2*grid+.5*avenue+.62*lamp+.3*rings)+tint*front(r)*.7;
  result=vec4(mix(horizon(v),air(c,v,d*.8),mist),sharp(d));
}
`;

const laneVertex=strandVertex+`
layout(location=0) in float turn;
layout(location=1) in float radius;
layout(location=2) in vec2 course;
layout(location=3) in vec4 look;
void main(){
  int ring=int(look.x);
  float r=radius/32., speed=course.y/128., run=look.z/8.;
  float around=frames[ring].w>0.?frames[ring].w:r, y=course.x/128.+.12;
  float a=deckTurn(ring,turn/65536.)+speed*time/around;
  vec3 p,q,along,up,side;
  stand(ring,a,r,p,along,up,side);
  p+=up*y;
  stand(ring,a-sign(speed)*run/around,r,q,along,up,side);
  q+=up*y;
  vec4 head=screen*vec4(p,1.), tail=screen*vec4(q,1.);
  vec3 c=look.y<.5?vec3(.62,.93,1.):vec3(1.,.42,.17);
  c=mix(c,look.y<.5?vec3(.07,.35,.75):vec3(.84,.24,.1),day);
  float off=head.w*clear(ring), w=.11*focal/max(head.w,.1);
  float far=(1.-veil(off)*.9)*(1.-.45*remote(off))*risen(ring,r)*clamp(w/.9,.3,1.);
  w=max(.9,w);
  w=min(w,.0042*resolution.y);
  strand(head,tail,vec2(w,max(.8,w*.35)),vec4(c,.95*far),vec4(c,.0));
}
`;
const arcVertex=strandVertex+`
layout(location=0) in float turn;
layout(location=1) in float radius;
layout(location=2) in float lift;
layout(location=3) in vec4 look;
uniform vec4 hub;
void main(){
  int ring=int(look.x);
  float a=deckTurn(ring,turn/65536.), r=radius/64., phase=look.w/255.;
  vec3 end=place(ring,a,r,0.);
  vec3 start=hub.xyz+normalize(vec3(cos(a),.35*sign(lift),sin(a)))*hub.w;
  vec2 u=vec2(look.y,look.y+1.)/${arcPieces}.;
  vec3 p=mix(start,end,u.x)+vec3(0.,sin(u.x*3.14159)*lift/64.,0.);
  vec3 q=mix(start,end,u.y)+vec3(0.,sin(u.y*3.14159)*lift/64.,0.);
  vec4 s=screen*vec4(p,1.), e=screen*vec4(q,1.);
  vec2 run=fract(u-time*(.05+.05*phase)-phase);
  vec2 glow=pow(run,vec2(14.));
  vec3 c=paint(look.z);
  vec2 alpha=(.075+.85*glow)*(1.-.8*vec2(veil(s.w),veil(e.w)));
  if(decks[ring].x<-5000.)alpha=vec2(0.);
  alpha*=smoothstep(vec2(9.),vec2(34.),vec2(s.w,e.w));
  vec2 wide=clamp(.034*focal/max(vec2(s.w,e.w),vec2(.1)),vec2(1.),vec2(.0022*resolution.y));
  strand(s,e,wide*(1.+.7*glow),vec4(c,alpha.x),vec4(c,alpha.y));
}
`;
// Great circles around the axis: a frame for the eye at every distance.
const orbitVertex=strandVertex+`
layout(location=0) in float piece;
layout(location=1) in vec2 look;
vec3 orbit(float ring,float line,float k){
  float size=mix(108.,196.,day)*pow(1.62,ring)*(1.+.011*(line-1.));
  float a=TAU*k/${orbitPieces}.+time*.013*(mod(ring,2.)*2.-1.);
  float lean=.62+.31*ring, node=1.1+ring*1.9;
  vec3 x=vec3(cos(node),0.,sin(node)), y=vec3(-sin(node)*cos(lean),sin(lean),cos(node)*cos(lean));
  return anchor+vec3(0.,12.,0.)+(x*cos(a)+y*sin(a))*size;
}
void main(){
  float ring=look.x, line=look.y;
  vec3 p,q;
  float mark=1.;
  if(line<3.){p=orbit(ring,line,piece);q=orbit(ring,line,piece+(line==1.?.5:1.));}
  else {
    // Ticks across the band, long at every tenth.
    mark=mod(piece,10.)<.5?1.:.45;
    p=orbit(ring,line<4.?-.6*mark-.4:2.4,piece);
    q=orbit(ring,line<4.?0.:2.4+1.2*mark,piece);
  }
  vec4 s=screen*vec4(p,1.), e=screen*vec4(q,1.);
  float comet=pow(fract(piece/${orbitPieces}.-time*.028-ring*.37),30.);
  vec3 c=mix(mod(ring,2.)<.5?paint(0.):paint(4.),vec3(1.),comet*.5*(1.-day));
  float alpha=((line==1.?.6:.34)*mark+comet)*mix(1.,.8,day);
  strand(s,e,clamp(.09*focal/max(vec2(s.w,e.w),vec2(.1)),vec2(1.),vec2(.002*resolution.y)),
    vec4(c,alpha*(1.-.85*veil(s.w))),vec4(c,alpha*(1.-.85*veil(e.w))));
}
`;

const residentVertex=`
layout(location=0) in float turn;
layout(location=1) in float radius;
layout(location=2) in vec2 course;
layout(location=3) in vec4 look;
out float diameter;
flat out vec3 tint;
flat out vec3 trait;
out float seen;
void main(){
  float phase=look.w/255.*TAU, r=radius/64., speed=course.y/1024.;
  float a=TAU*turn/65536.+speed*time/r;
  r+=.5*sin(time*.5+phase);
  vec3 p=anchor+vec3(cos(a)*r,course.x/64.+.55*sin(time*.83+phase*3.),sin(a)*r);
  gl_Position=screen*vec4(p,1.);
  float size=look.z/160.;
  float true_=size*2.*focal/max(gl_Position.w,.1), gone=remote(gl_Position.w);
  diameter=clamp(true_,2.6,150.);
  // Nobody may stand in front of the lens.
  // A crowd far off is a shimmer over the streets, not a handful of confetti.
  seen=smoothstep(2.2,6.,gl_Position.w)*(1.-.88*veil(gl_Position.w))*(1.-.68*gone)*min(1.,true_*true_/6.8);
  gl_PointSize=diameter;
  tint=mix(paint(look.x),mix(vec3(.3,.5,.8),vec3(.62,.6,.68),day),.45*gone);
  trait=vec3(look.y,look.w/255.,.13*sin(time*1.3+phase));
}
`;
// Eight small silhouettes, folded rather than drawn: ears, wings, lantern
// caps and fins are straight cuts. Far away each is a dot of its own light.
const residentFragment=`
in float diameter;
in float seen;
flat in vec3 tint;
flat in vec3 trait;
out vec4 result;
float box(vec2 p,vec2 b,float r){vec2 q=abs(p)-b+r;return length(max(q,0.))+min(max(q.x,q.y),0.)-r;}
float tri(vec2 p,vec2 a,vec2 b,vec2 c){
  vec2 e=b-a,f=c-b,g=a-c;
  vec2 x=p-a,y=p-b,z=p-c;
  vec2 u=x-e*clamp(dot(x,e)/dot(e,e),0.,1.),v=y-f*clamp(dot(y,f)/dot(f,f),0.,1.),w=z-g*clamp(dot(z,g)/dot(g,g),0.,1.);
  float s=sign(e.x*g.y-e.y*g.x);
  vec2 d=min(min(vec2(dot(u,u),s*(x.x*e.y-x.y*e.x)),vec2(dot(v,v),s*(y.x*f.y-y.y*f.x))),vec2(dot(w,w),s*(z.x*g.y-z.y*g.x)));
  return -sqrt(d.x)*sign(d.y);
}
float body(vec2 p,int shape){
  vec2 m=vec2(abs(p.x),p.y);
  float round_=length((p+vec2(0.,.12))/vec2(1.08,1.))-.5;
  if(shape==0)return min(round_,tri(m,vec2(.02,.16),vec2(.56,-.02),vec2(.45,.8)));
  if(shape==1)return min(box(p+vec2(0.,.18),vec2(.42,.42),.16),box(m-vec2(.22,.5),vec2(.1,.36),.1));
  if(shape==2)return min(tri(p,vec2(-.82,.36),vec2(.1,-.46),vec2(.18,.2)),tri(p,vec2(.82,.52),vec2(-.1,-.46),vec2(-.18,.2)));
  if(shape==3)return min(box(p,vec2(.44,.5),.24),box(m-vec2(0.,0.),vec2(.24,.66),.05));
  if(shape==4)return abs(p.x)*.8+abs(p.y)*.72-.52;
  if(shape==5)return min(length((p-vec2(.1,0.))/vec2(1.3,.9))-.42,tri(p,vec2(-.36,0.),vec2(-.86,.4),vec2(-.86,-.4)));
  if(shape==6)return min(box(p+vec2(0.,.12),vec2(.46,.4),.1),max(box(p-vec2(0.,.5),vec2(.05,.24),.04),-1.));
  return min(length(p+vec2(.24,.1))-.36,min(length(p-vec2(.3,-.08))-.32,length(p-vec2(.02,.16))-.42));
}
void main(){
  vec2 p=(gl_PointCoord*2.-1.)*vec2(1.,-1.);
  if(diameter<9.){
    float r2=dot(p,p);
    float soft=exp(-3.4*r2)*(1.-smoothstep(.7,1.,r2));
    result=vec4(mix(tint*1.04+.08,tint,day),seen*soft*mix(.9,.74,day));
    return;
  }
  float c=cos(trait.z),s=sin(trait.z);
  p=mat2(c,s,-s,c)*p*1.06;
  int shape=int(trait.x)&7;
  float d=body(p,shape), px=2.1/diameter;
  float cover=clamp(.5-d/px,0.,1.);
  float line=clamp(.5+(d+.055)/px,0.,1.);
  vec2 q=vec2(abs(p.x-(shape==5?.26:0.))-(shape==5?.0:.17),p.y+.08);
  float eyes=shape==2||shape==4?0.:clamp(.5+(.062-length(q*vec2(1.,.68)))/px,0.,1.);
  float belly=smoothstep(.34,.22,length((p+vec2(0.,.34))*vec2(1.,1.25)))*step(float(shape),1.5);
  float light=.72+.34*p.y+.12*step(0.,p.x);
  vec3 skin=mix(tint*light+.16,mix(tint,vec3(1.),.14)*(.8+.24*light),day);
  vec3 color=mix(skin,mix(vec3(1.),vec3(1.,.99,.96),day),line*.94);
  color=mix(color,mix(vec3(1.,.98,.95),tint,.2),belly*.8);
  color=mix(color,vec3(.02,.03,.09),eyes);
  result=vec4(color,cover*seen);
}
`;

const panelVertex=`
layout(location=0) in float turn;
layout(location=1) in float radius;
layout(location=2) in float height;
layout(location=3) in vec4 look;
layout(location=4) in vec2 last;
out vec2 st;
out float seen;
flat out vec2 size;
flat out vec3 tint;
flat out vec2 trait;
void main(){
  int k=int[6](0,1,2,2,1,3)[gl_VertexID];
  vec2 c=vec2(k&1,k>>1)*2.-1.;
  float seed=look.w/255., r=radius/64.;
  float a=TAU*turn/65536.+last.y*.00002*time;
  vec3 out_=vec3(cos(a),0.,sin(a)), along=vec3(-out_.z,0.,out_.x);
  size=look.xy/3.;
  // Curve the sheet around the axis; keep the writing legible on both sides.
  float bend=c.x*.5*size.x/r;
  vec3 n=vec3(cos(a+bend),0.,sin(a+bend));
  vec3 p=anchor+n*r+vec3(0.,height/64.+c.y*.5*size.y+.5*sin(time*.31+seed*TAU),0.);
  float front=dot(eye-(anchor+out_*r),out_);
  st=vec2(front>0.?-c.x:c.x,c.y)*.5+.5;
  trait=vec2(look.z,seed);
  tint=paint(last.x);
  gl_Position=screen*vec4(p,1.);
  float d=gl_Position.w;
  float part=size.x*focal/max(d,.1)/resolution.y;
  seen=(1.-.88*veil(d))*(1.-.42*remote(d))*(1.-smoothstep(.2,.36,part));
  if(d<.1)seen=0.;
}
`;
const panelFragment=footprint+`
in vec2 st;
in float seen;
flat in vec2 size;
flat in vec3 tint;
flat in vec2 trait;
out vec4 result;
float bar(vec2 p,vec2 lo,vec2 hi,vec2 w){
  vec2 c=clamp((min(p-lo,hi-p))/w+.5,0.,1.);
  return c.x*c.y;
}
// Rows of marks on a 5 by 5 body, mirrored so that each reads as a sign.
float script(vec2 p,float rows,float seed){
  vec2 g=p*vec2(rows*size.x/size.y,rows), w=fwidth(g);
  vec2 id=floor(g), q=fract(g);
  float row=hash2(vec2(id.y,seed*91.));
  float on=step(id.x,(.25+.7*row)*rows*size.x/size.y)*step(.08,hash2(id+seed*37.));
  vec2 b=(q-.14)/.72*5.;
  if(min(b.x,b.y)<0.||max(b.x,b.y)>=5.)return 0.;
  vec2 cell=floor(b);
  cell.x=min(cell.x,4.-cell.x);
  float bit=step(.46,hash2(cell+id*7.+floor(time*.4+row*9.)*step(.93,row)+seed*13.));
  float seen=1.-smoothstep(.12,.42,max(w.x,w.y));
  return on*mix(.3,bit,seen);
}
void main(){
  vec2 w=max(fwidth(st),vec2(.00002)), a=vec2(size.x/size.y,1.);
  float kind=trait.x, seed=trait.y, t=time*(.2+.3*seed);
  float edge=min(min(st.x,1.-st.x)*a.x,min(st.y,1.-st.y));
  float line=clamp((.012-abs(edge-.012))/max(w.y,.0001)+.5,0.,1.);
  float head=bar(st,vec2(0.,.87),vec2(1.,1.),w);
  float title=script((st-vec2(.04,.885))/vec2(1.,1.),11.,seed)*bar(st,vec2(.04,.89),vec2(.7,.98),w);
  vec2 p=(st-vec2(.05,.07))/vec2(.9,.76);
  float inside=bar(p,vec2(0.),vec2(1.),w), ink=0.;
  if(kind<.5)ink=script(p,9.,seed);
  else if(kind<1.5){
    float n=22., i=floor(p.x*n), h=.12+.8*pow(hash(i+seed*99.),1.4)*(.7+.3*sin(t*3.+i*1.7));
    ink=bar(vec2(fract(p.x*n),p.y),vec2(.16,0.),vec2(.84,h),vec2(w.x*n/.9,w.y));
  } else if(kind<2.5){
    float y=.5+.2*sin(p.x*17.+t*5.)*sin(p.x*3.1+seed*9.)+.11*sin(p.x*41.-t*3.);
    ink=clamp((.016-abs(p.y-y))/w.y+.5,0.,1.)+.22*step(p.y,y)*stripe(p.x*60.,.3,w.x*66.)+.3*lattice(p*vec2(8.,4.),.5);
  } else if(kind<3.5){
    vec2 q=(p-vec2(.5))*vec2(a.x,1.);
    float r=length(q), g=atan(q.y,q.x)/TAU+.5;
    ink=stripe(r*9.-.2,.3,fwidth(r)*9.)*step(r,.46)*step(hash(floor(r*9.)+seed*50.)*.8+.2,fract(g+t*.12*(hash(floor(r*9.))-.5)*4.)+.1);
    ink+=.7*script(p,7.,seed)*step(.72,p.x);
  } else if(kind<4.5){
    vec2 c=p*vec2(26.,13.), id=floor(c);
    float h=hash2(id+floor(t+hash2(id)*4.)+seed*70.);
    vec2 q=clamp((.4-abs(fract(c)-.5))/max(fwidth(c),vec2(.001))+.5,0.,1.);
    ink=q.x*q.y*h*h;
  } else {
    float lane=floor(p.y*7.), len=.25+.65*hash(lane+seed*31.), go=fract(hash(lane)+t*.25);
    ink=.35*bar(vec2(p.x,fract(p.y*7.)),vec2(0.,.42),vec2(1.,.58),w*vec2(1.,7.));
    ink+=bar(vec2(p.x,fract(p.y*7.)),vec2(go*len,.25),vec2(go*len+.16,.75),w*vec2(1.,7.));
  }
  float glass=.1+.05*st.y;
  float alpha=clamp(glass+line*.85+head*.22+title*.9+ink*inside*.78,0.,1.);
  vec3 c=mix(tint*(1.1+.5*ink),tint*.72,day);
  result=vec4(mix(c,mix(vec3(1.),tint*.6,day),title*.7),alpha*seen*mix(.86,.9,day));
}
`;

const beamVertex=`
layout(location=0) in float turn;
layout(location=1) in float radius;
layout(location=2) in vec4 look;
out vec2 st;
flat out vec3 tint;
flat out float seed;
out float seen;
void main(){
  int ring=int(look.x), k=int[6](0,1,2,2,1,3)[gl_VertexID];
  vec2 c=vec2(float(k&1)*2.-1.,k>>1);
  vec3 foot=place(ring,deckTurn(ring,turn/65536.),radius/32.,0.);
  vec3 to=eye-foot;
  vec3 side=normalize(vec3(-to.z,0.,to.x)+vec3(.0001,0.,0.));
  float wide=look.w/8.*.5;
  vec3 p=foot+side*c.x*wide+vec3(0.,c.y*(120.+wide*46.),0.);
  st=c;
  seed=look.z/255.;
  tint=paint(look.y);
  gl_Position=screen*vec4(p,1.);
  seen=(1.-.85*veil(gl_Position.w))*smoothstep(4.,16.,length(to.xz))*risen(ring,radius/32.);
}
`;
const beamFragment=footprint+`
in vec2 st;
in float seen;
flat in vec3 tint;
flat in float seed;
out vec4 result;
void main(){
  float across=exp(-7.*st.x*st.x), core=exp(-140.*st.x*st.x);
  float y=st.y*34.-time*(.7+seed), packet=pow(.5+.5*cos(TAU*(y+seed*7.)),18.)*visibleDetail(fwidth(y)*1.6);
  float fade=pow(1.-st.y,1.5)*smoothstep(0.,.004,st.y);
  result=vec4(tint,(across*.16+core*(.42+1.3*packet))*fade*seen*mix(1.,.7,day));
}
`;

// The tree of light. One path for its fibres, its leaves and its roots.
const treePath=`
uniform vec4 hub;
vec3 fibre(float turn,float spread,float phase,float down,float u){
  float wind=sin(time*.21+phase*TAU)*.05+sin(time*.13+turn*TAU*2.)*.04;
  float a=TAU*turn+(down>.5?-1.1:1.5)*u+wind*u*(1.+spread*.01), r, y;
  if(down<.5){
    float open=smoothstep(.2,1.,u);
    r=mix(hub.w*.56,hub.w*.34,smoothstep(0.,.2,u))*(.35+.65*phase)+spread*open*mix(open,1.,.35);
    y=hub.y+hub.w*.5+TREE_HEIGHT*(1.-pow(1.-u,1.5))*(.62+.38*phase)-spread*.42*pow(u,5.);
  } else {
    r=hub.w*.34*(.4+.6*phase)+spread*u*u*u;
    y=mix(hub.y-hub.w*.6,TREE_GROUND,1.-pow(1.-u,1.7));
  }
  return vec3(hub.x,y,hub.z)+vec3(cos(a)*r,0.,sin(a)*r);
}
// Grows after the city has risen around it.
float grown(float u){return smoothstep(u-.12,u+.02,born*.42-.12);}
`;
const pathFor=day=>treePath.replace('TREE_HEIGHT',day?'318.':'296.').replace('TREE_GROUND',day?'-74.':'-296.');
const fibreVertex=day=>pathFor(day)+strandVertex+`
layout(location=0) in float turn;
layout(location=1) in float spread;
layout(location=2) in vec4 look;
void main(){
  float phase=look.z/255., down=look.y;
  vec2 u=vec2(look.x,look.x+1.)/${fibrePieces}.;
  vec4 s=screen*vec4(fibre(turn/65536.,spread/64.,phase,down,u.x),1.);
  vec4 e=screen*vec4(fibre(turn/65536.,spread/64.,phase,down,u.y),1.);
  vec2 run=fract((down>.5?-1.:1.)*(u-time*(.05+.07*phase))-phase*7.);
  if(down<.5)run=fract(phase*7.-u+time*(.05+.07*phase));
  vec2 pulse=pow(1.-run,vec2(16.));
  vec3 trunk=mix(vec3(.3,.7,1.),vec3(.72,.5,.28),day);
  vec3 tip=mix(mix(vec3(.62,.42,1.),vec3(1.,.5,.78),step(1.5,look.w)),mix(vec3(.62,.4,.34),vec3(.88,.5,.55),step(1.5,look.w)),day);
  if(down>.5)tip=mix(vec3(.2,.55,1.),vec3(.6,.5,.38),day);
  vec3 c=mix(trunk,tip,smoothstep(.2,.85,u.x));
  c=mix(c,mix(vec3(1.),vec3(.95,.6,.2),day),pulse.x*.6);
  vec2 far=1.-.8*vec2(veil(s.w),veil(e.w));
  vec2 true_=mix(.085,.13,day)*(1.7-u)*focal/max(vec2(s.w,e.w),vec2(.1));
  vec2 wide=clamp(true_,vec2(1.),vec2(.0022*resolution.y));
  vec2 alpha=(mix(.17,.3,day)+mix(.8,.5,day)*pulse)*mix(vec2(.42),vec2(1.),smoothstep(vec2(.12),vec2(.55),u))*far;
  alpha*=clamp(true_,vec2(.3),vec2(1.))*smoothstep(vec2(5.),vec2(26.),vec2(s.w,e.w))*vec2(grown(u.x),grown(u.y));
  strand(s,e,wide*(1.+.6*pulse),vec4(c,min(alpha.x,1.)),vec4(c,min(alpha.y,1.)));
}
`;
const leafVertex=day=>pathFor(day)+`
layout(location=0) in float turn;
layout(location=1) in float spread;
layout(location=2) in vec4 look;
layout(location=3) in vec3 offset;
out float diameter;
flat out vec3 tint;
flat out float spin;
out float seen;
void main(){
  float u=look.x/255., phase=look.z/255., big=look.w/255.;
  vec3 p=fibre(turn/65536.,spread/64.,fract(phase*5.3),0.,u);
  vec3 o=offset/127.;
  p+=o*(9.+spread/64.*.24);
  // One petal in five has let go and drifts down to the city.
  float fall=0.;
  if(phase<.2){
    fall=fract(time*(.012+.02*big)+phase*37.);
    p.y-=fall*${day?'240.':'300.'};
    p.xz+=vec2(sin(time*.5+phase*90.),cos(time*.43+phase*70.))*(3.+16.*fall);
  } else p+=sin(time*vec3(.7,.9,.6)+phase*vec3(40.,60.,80.))*.7;
  gl_Position=screen*vec4(p,1.);
  float w=max(gl_Position.w,.1);
  float true_=(.7+2.5*big*big)*${day?'1.45':'1.2'}*focal/w;
  diameter=clamp(true_,2.2,.026*resolution.y);
  gl_PointSize=diameter;
  float glint=.62+.38*sin(time*(1.+2.*big)+phase*50.);
  seen=(1.-.72*veil(w))*(1.-.34*remote(w))*min(1.,true_*true_/4.8)*glint*smoothstep(3.,9.,w)*grown(u*.92)*smoothstep(0.,.05,fall+step(.2,phase))*(1.-smoothstep(.8,1.,fall));
  spin=phase*TAU*3.+time*(.4+big);
  float hue=fract(look.y*.31+phase*.6);
  vec3 night=hue<.46?vec3(1.,.44,.72):hue<.72?vec3(.72,.5,1.):hue<.9?vec3(1.,.7,.86):vec3(.46,.86,1.);
  // Lit from within: the heart of the crown is brighter than its rim.
  night=mix(night*.72,min(night*1.25+.06,vec3(1.)),smoothstep(1.,.45,length(o)+.4*u));
  vec3 noon=hue<.5?vec3(.97,.6,.68):hue<.85?vec3(.985,.76,.79):vec3(.9,.42,.5);
  tint=mix(night,noon,day);
}
`;
const leafFragment=`
in float diameter;
in float seen;
flat in vec3 tint;
flat in float spin;
out vec4 result;
void main(){
  vec2 p=gl_PointCoord*2.-1.;
  float r2=dot(p,p);
  if(diameter<5.){
    float soft=exp(-2.6*r2)*(1.-smoothstep(.7,1.,r2));
    result=vec4(tint,soft*seen*.95);
    return;
  }
  // A notched petal, seen turning.
  float c=cos(spin),s=sin(spin);
  vec2 q=mat2(c,s,-s,c)*p*vec2(1.,1.1+.5*sin(spin*1.7));
  float d=length(q*vec2(1.5,1.))-.78+.35*smoothstep(.34,0.,abs(q.x))*smoothstep(.3,.9,q.y);
  float cover=clamp(.5-d*diameter*.5,0.,1.);
  float glow=mix(exp(-3.*r2)*(1.-smoothstep(.6,1.,r2))*.35,0.,day);
  result=vec4(mix(tint,vec3(1.),.35*smoothstep(-.7,.7,q.y)),max(cover*.86,glow)*seen);
}
`;

// Falls of light over the edges of the decks.
const fallVertex=`
layout(location=0) in float turn;
layout(location=1) in float radius;
layout(location=2) in float drop;
layout(location=3) in vec4 look;
out vec2 st;
out float seen;
flat out vec4 tint;
flat out float columns;
void main(){
  int ring=int(look.y), piece=gl_VertexID/6, k=int[6](0,1,2,2,1,3)[gl_VertexID%6];
  vec2 c=vec2(float(piece+(k&1))/8.,float(k>>1));
  float r=radius/32., wide=look.x/3., depth=drop/64.;
  float a=deckTurn(ring,turn/65536.)+(c.x-.5)*wide/r;
  vec3 p=place(ring,a,r,0.);
  // Spreads a little and swings outward on the way down.
  vec3 out_=vec3(cos(a),0.,sin(a));
  p+=out_*c.y*c.y*3.*sin(time*.3+look.w)-vec3(0.,c.y*depth,0.);
  gl_Position=screen*vec4(p,1.);
  st=vec2(c.x,c.y);
  columns=wide*1.7;
  tint=vec4(paint(look.z),look.w/255.);
  float w=max(gl_Position.w,.1);
  seen=(1.-.86*veil(w))*smoothstep(6.,38.,w)*risen(ring,r);
}
`;
const fallFragment=footprint+`
in vec2 st;
in float seen;
flat in vec4 tint;
flat in float columns;
out vec4 result;
float streaks(float n,float speed,float seed){
  float x=st.x*n, id=floor(x), h=hash(id+seed*91.), k=hash(id*1.7+seed*53.);
  float across=clamp((.34*k+.12-abs(fract(x)-.5))/max(fwidth(x),.001)+.5,0.,1.);
  float run=fract(st.y*(1.1+k)-time*speed*(.5+h)+h*9.);
  return mix(.16,across*pow(run,5.)*(.4+h),1.-smoothstep(.4,1.4,fwidth(x)));
}
void main(){
  float edge=smoothstep(0.,.08,st.x)*smoothstep(0.,.08,1.-st.x);
  float light=1.3*streaks(columns,.34,tint.a)+1.1*streaks(columns*2.3,.52,tint.a+.4);
  float veil_=.085+.1*sin(st.x*9.+time*.2+tint.a*40.)*.5;
  float fade=pow(1.-st.y,.9)*smoothstep(0.,.012,st.y);
  float lip=exp2(-st.y*46.);
  vec3 c=mix(tint.rgb,mix(vec3(1.),tint.rgb*.8,day),clamp(light*.7+lip*.6,0.,1.));
  result=vec4(c,clamp((light+veil_+lip*.7)*fade*edge,0.,1.)*seen*mix(1.,.8,day));
}
`;

// Folded paper cranes: nine flat faces, the wings hinged along the back.
const birdVertex=`
layout(location=0) in vec2 who;
layout(location=1) in float lag;
layout(location=2) in vec3 offset;
layout(location=3) in float paper;
layout(location=4) in float size;
out vec3 at;
out vec3 bary;
flat out vec4 look;
flat out float seen;
const vec3 shape[27]=vec3[27](
  vec3(.05,.07,.24),vec3(.05,.1,0.),vec3(1.,.1,-.12), vec3(.05,.1,0.),vec3(.05,.07,-.24),vec3(1.,.1,-.12),
  vec3(-.05,.07,.24),vec3(-.05,.1,0.),vec3(-1.,.1,-.12), vec3(-.05,.1,0.),vec3(-.05,.07,-.24),vec3(-1.,.1,-.12),
  vec3(.055,.0,.2),vec3(-.055,.0,.2),vec3(0.,.5,.74), vec3(0.,.5,.74),vec3(0.,.4,.68),vec3(0.,.35,.96),
  vec3(.055,.02,-.2),vec3(-.055,.02,-.2),vec3(0.,.42,-.84),
  vec3(0.,-.16,0.),vec3(.06,.08,.27),vec3(.06,.08,-.27), vec3(0.,-.16,0.),vec3(-.06,.08,.27),vec3(-.06,.08,-.27));
vec3 course(float f,float t,bool big){
  float p=f*2.399+(big?1.1:0.), r=big?150.+34.*f:mix(46.,300.,fract(f*.618+.09));
  float a=p+(mod(f,2.)*2.-1.)*(big?13.:17.)/r*t;
  float high=big?74.+44.*f:10.+58.*fract(f*.377+.2);
  return anchor+vec3(cos(a)*r*(1.+.16*sin(a*2.+p)),high+(big?14.:20.)*sin(a*3.+p),sin(a)*r*(1.+.16*cos(a*3.-p)));
}
void main(){
  bool big=size/512.>9.;
  float f=who.x, phase=who.y/255., s=size/512., t=time-lag/4096.;
  vec3 c=course(f,t,big), ahead=normalize(course(f,t+.5,big)-c);
  vec3 side=normalize(cross(ahead,vec3(0.,1.,0.))), up=cross(side,ahead);
  if(!big){
    // The flock breathes: it draws out, folds over itself and gathers.
    vec3 o=offset/127.;
    float swell=.72+.4*sin(time*.27+f*1.7), wide=15.+3.*mod(f,3.);
    vec3 w=o*vec3(1.7,.6,1.15)*swell;
    w+=.36*vec3(sin(time*.63+o.y*5.+f),.7*sin(time*.81+o.x*5.+f*2.),cos(time*.47+o.z*4.));
    c+=(side*w.x+up*w.y+ahead*w.z)*wide;
    ahead=normalize(ahead+.28*vec3(sin(time*.7+o.x*4.),.6*sin(time*.9+o.z*4.),cos(time*.6+o.y*5.)));
    side=normalize(cross(ahead,vec3(0.,1.,0.)));up=cross(side,ahead);
  }
  float roll=.3*sin(t*(big?.25:.9)+phase*6.);
  vec3 lean=side*cos(roll)+up*sin(roll);up=up*cos(roll)-side*sin(roll);side=lean;
  float beat=time*(big?1.5:7.+3.*phase)+phase*TAU, glide=smoothstep(-.3,.6,sin(time*(big?.31:.7)+phase*30.));
  vec3 v=shape[gl_VertexID];
  if(gl_VertexID<12)v.y+=abs(v.x)*(.3+.62*sin(beat)*mix(1.,.16,glide));
  at=c+(side*v.x+up*v.y+ahead*v.z)*s;
  int k=gl_VertexID%3;
  bary=vec3(k==0,k==1,k==2);
  look=vec4(paper,phase,big?1.:0.,gl_VertexID<12?1.:0.);
  gl_Position=screen*vec4(at,1.);
  float near=distance(c,eye);
  // Below a pixel or two a crane is a fleck of the air around it.
  seen=(1.-.8*remote(near))*clamp(s*focal/near*.3,0.,1.);
  // Nobody flies through the lens.
  if(near<s*2.4+2. || born<1.2)gl_Position=vec4(2.,2.,2.,1.);
}
`;
const birdFragment=footprint+`
in vec3 at;
in vec3 bary;
flat in vec4 look;
flat in float seen;
out vec4 result;
void main(){
  vec3 n=normalize(cross(dFdx(at),dFdy(at))), v=at-eye;
  float d=length(v);
  v/=d;
  if(dot(n,v)>0.)n=-n;
  float key=.5+.5*dot(n,normalize(vec3(-.37,.67,.52))), through=.5-.5*dot(n,vec3(0.,1.,0.));
  vec3 sheet=look.x<.5?vec3(1.,.76,.34):look.x<1.5?vec3(1.,.97,.92):vec3(1.,.42,.3);
  if(look.z>.5)sheet=look.x<.5?vec3(.42,.86,1.):look.x<1.5?vec3(1.,.72,.36):vec3(1.,.55,.82);
  vec3 b=max(fwidth(bary),vec3(.0001));
  vec3 e=clamp(1.4-bary/b,0.,1.);
  float fold=max(e.x,max(e.y,e.z));
  vec3 c;
  if(look.z>.5){
    // The great ones are lanterns of paper: ribs, waves and a lit edge.
    vec2 q=vec2(bary.z*14.,(bary.x-bary.y)*6.);
    float scale=.5*stripe(length(vec2(fract(q.x)-.5,fract(q.y+.5*floor(q.x))-.0))*3.,.24,fwidth(q.x)*3.);
    vec3 night=sheet*(.1+.24*key+.16*through)+sheet*(scale*.5+fold*1.2+.35*lattice(q*.5,.7));
    c=mix(night,mix(vec3(1.,.985,.96)*(.72+.3*key),sheet*.8,clamp(scale*.7+fold,0.,1.)),day);
  } else c=mix(sheet*(.34+.72*key)+sheet*through*.22,mix(sheet,vec3(1.),.35)*(.7+.36*key),day)+fold*mix(.16,.05,day);
  c=air(c,v,d*.8);
  result=vec4(look.z>.5?c:mix(horizon(v),c,.25+.75*seen),sharp(d*(look.z>.5?.6:1.)));
}
`;

// Motes that hang in the air around the eye. At speed they draw out.
const moteVertex=strandVertex+`
uniform vec3 drift;
void main(){
  float i=float(gl_InstanceID), box=46.;
  vec3 h=fract(vec3(hash(i+3.),hash(i*1.37+71.),hash(i*2.11+151.))+vec3(i*.61803,i*.41421,i*.7548));
  vec3 cell=mod(h*box-eye,vec3(box))-box*.5;
  vec3 p=eye+cell+.4*sin(time*.4+h*40.);
  float speed=length(drift), stretch=min(speed*.024,9.);
  vec3 q=p+(speed>.01?drift/speed:vec3(0.,1.,0.))*(.02+stretch);
  vec4 s=screen*vec4(p,1.), e=screen*vec4(q,1.);
  float near=length(cell), seen=smoothstep(box*.5,box*.24,near)*smoothstep(1.2,4.,near);
  float quick=smoothstep(14.,120.,speed);
  float alpha=seen*mix(.2,.62,quick)*(i<220.?1.:quick);
  vec3 c=mix(mix(vec3(.6,.9,1.),vec3(1.,.8,.55),step(.8,h.x)),vec3(.36,.3,.42),day);
  float w=clamp(.035*focal/max(s.w,.2),1.,.0024*resolution.y);
  if(alpha<.004){gl_Position=vec4(2.,2.,2.,1.);endpoints=vec4(0.);radii=vec2(0.);threadColor=vec4(0.);return;}
  strand(s,e,vec2(w,w*.5),vec4(c,alpha),vec4(c,alpha*.1));
}
`;

const {cos,sin,hypot,max,min,floor,PI}=Math;
// Grow in a worker. A browser without module workers grows here instead.
function harvest(day) {
  const here=()=>import('./expanse-plan.mjs').then(m=>m.growExpanse(day));
  let worker;
  try { worker=new Worker(new URL('./expanse-worker.mjs',import.meta.url),{type:'module',name:day?'day':'night'}); }
  catch { return here(); }
  return new Promise((resolve,reject)=>{
    worker.onmessage=e=>resolve(e.data);
    worker.onerror=e=>{e.preventDefault();reject(Error('worker'));};
  }).catch(here);
}

export function makeExpanse(device,{anchor,hub,day=false}) {
  const {gl}=device, program=device.programs(common), decks=day?dayDecks:nightDecks;
  const pad=(list,n)=>{const all=new Float32Array(DECKS*n);all.set(list.flat());return all;};
  const poses=pad(decks.map(d=>d.arch?[d.y,d.speed,0,0]:[d.y,d.speed,d.lean,d.heading]),4);
  // The ground has a floor of its own and needs no deck.
  const rims=pad(decks.map(d=>d.bands?[0,0,0]:[d.inner,d.outer,d.pool[0]]),3);
  const frames=pad(decks.map(d=>d.arch?[cos(d.heading)*cos(d.lean),sin(d.lean),sin(d.heading)*cos(d.lean),(d.inner+d.outer)/2]:
    [0,d.flip?-1:1,0,0]),4);
  // A deck that would cross the corridor is folded to nothing there.
  const folded=poses.slice();
  decks.forEach((d,i)=>{if(d.close) folded[4*i]=-9000;});
  const {FLOAT,SHORT,UNSIGNED_SHORT:WORD,UNSIGNED_BYTE:BYTE,BYTE:SIGNED}=gl;
  const make=(vertex,fragment,stride,data,...fields)=>
    program(vertex,fragment,fields.map(([n,type,offset])=>[n,type,stride,offset,1]),data);
  const dots=(vertex,fragment,stride,data,...fields)=>
    program(vertex,fragment,fields.map(([n,type,offset])=>[n,type,stride,offset]),data);
  const quads=n=>gl.drawArraysInstanced(gl.TRIANGLES,0,6,n);
  const blockFields=[[1,WORD,0],[1,WORD,2],[4,WORD,4],[4,BYTE,12]];
  const brick=data=>make(blockVertex,blockFragment,strides.block,data,...blockFields);
  // The programs and their data, in the order they are prepared.
  const recipes={
    floors:()=>program(deckVertex,deckFragment),
    ground:()=>program(floorVertex,floorFragment),
    motes:()=>program(moteVertex,strandFragment),
    blocks:w=>brick(w.blocks),
    trains:w=>brick(w.trains),
    lanes:w=>make(laneVertex,strandFragment,strides.lane,w.lanes,[1,WORD,0],[1,WORD,2],[2,SHORT,4],[4,BYTE,8]),
    arcs:w=>make(arcVertex,strandFragment,strides.arc,w.arcs,[1,WORD,0],[1,WORD,2],[1,SHORT,4],[4,BYTE,6]),
    orbits:w=>make(orbitVertex,strandFragment,strides.orbit,w.orbits,[1,WORD,0],[2,BYTE,2]),
    people:w=>dots(residentVertex,residentFragment,strides.resident,w.residents,[1,WORD,0],[1,WORD,2],[2,SHORT,4],[4,BYTE,8]),
    panes:w=>make(panelVertex,panelFragment,strides.panel,w.panels,[1,WORD,0],[1,WORD,2],[1,SHORT,4],[4,BYTE,6],[2,SIGNED,10]),
    beams:w=>make(beamVertex,beamFragment,strides.beam,w.beams,[1,WORD,0],[1,WORD,2],[4,BYTE,4]),
    fibres:w=>make(fibreVertex(day),strandFragment,strides.fibre,w.fibres,[1,WORD,0],[1,WORD,2],[4,BYTE,4]),
    leaves:w=>dots(leafVertex(day),leafFragment,strides.leaf,w.leaves,[1,WORD,0],[1,WORD,2],[4,BYTE,4],[3,SIGNED,8]),
    falls:w=>make(fallVertex,fallFragment,strides.fall,w.falls,[1,WORD,0],[1,WORD,2],[1,WORD,4],[4,BYTE,6]),
    birds:w=>make(birdVertex,birdFragment,strides.bird,w.birds,[2,BYTE,0],[1,WORD,2],[3,SIGNED,4],[1,BYTE,7],[1,WORD,8])
  };
  const names=Object.keys(recipes), ready={}, count={};
  let world=null,start=0,share=1,drawn=0,recorded=false,calm=false;
  const last={eye:null,at:0,drift:new Float32Array(3),speed:0};
  harvest(day).then(w=>{
    world=w;
    for(const [k,stream] of Object.entries({block:'blocks',train:'trains',lane:'lanes',resident:'residents',panel:'panels',arc:'arcs',
      orbit:'orbits',beam:'beams',fibre:'fibres',leaf:'leaves',fall:'falls',bird:'birds'})) count[k]=w[stream].length/strides[k==='train'?'block':k];
    requestAnimationFrame(prepare);
  },error=>{console.warn('外側の街を省いて表示します。',error.message);});
  // One program and its data per frame: arriving must not cost a stutter.
  // It runs beside the drawing, so that a picture at rest, or a slow device,
  // is drawn once more at the end and not once for every part.
  function prepare() {
    if(device.closed || gl.isContextLost()) return;
    const next=names.find(n=>!ready[n]);
    try { ready[next]=recipes[next](world); }
    catch(error) {
      // A driver that rejects one of these still draws all it drew before.
      console.warn('外側の街の一部を省いて表示します。',next,error.message);
      ready[next]={none:true};
    }
    if(names.every(n=>ready[n])) {
      start=performance.now();
      for(const k of Object.keys(recipes)) if(k!=='blocks') delete world[k];
      delete world.residents;delete world.panels;delete world.blocks;
      device.invalidate();
    } else requestAnimationFrame(prepare);
  }
  const whole=()=>start>0;
  const has=name=>ready[name] && !ready[name].none;
  function set(bind,cam,time,shut) {
    const u=bind(cam,time,recorded);
    if(u.anchor) gl.uniform3fv(u.anchor,anchor);
    if(u.day) gl.uniform1f(u.day,day?1:0);
    if(u.born) gl.uniform1f(u.born,calm||recorded?100:(performance.now()-start)/1000);
    if(u.hub) gl.uniform4fv(u.hub,hub);
    if(u['decks[0]']) gl.uniform4fv(u['decks[0]'],shut?folded:poses);
    if(u['rims[0]']) gl.uniform3fv(u['rims[0]'],rims);
    if(u['frames[0]']) gl.uniform4fv(u['frames[0]'],frames);
    return u;
  }
  // The middle of a district and the ball around it, where it stands now.
  function ball({ring,turn,half,near,far,top},time) {
    const d=decks[ring], a=2*PI*turn+d.speed*time, r=(near+far)/2, c=cos(a), s=sin(a), arc=2*PI*half;
    if(d.arch) {
      const R=frames[4*ring+3], nx=frames[4*ring], ny=frames[4*ring+1], nz=frames[4*ring+2], n=hypot(nz,nx);
      const ux=nz/n, uz=-nx/n, vx=ny*uz, vy=nz*ux-nx*uz, vz=-ny*ux, k=R-top/2;
      const side=r-R;
      return [anchor[0]+(ux*c+vx*s)*k+nx*side,anchor[1]+d.y+vy*s*k+ny*side,anchor[2]+(uz*c+vz*s)*k+nz*side,
        hypot(R*arc,(far-near)/2,top/2)+2];
    }
    return [anchor[0]+c*r,anchor[1]+d.y+(d.flip?-1:1)*top/2,anchor[2]+s*r,
      hypot(far*arc,(far-near)/2,top/2)+Math.abs(d.lean)*far+2];
  }
  function city(cam,time,shut) {
    const u=set(ready.blocks,cam,time,shut), seen=frustum(cam), scale=cam.focal*gl.drawingBufferHeight/cam.height;
    const pixels=2.3/(share*share), {chunks,sizes}=world;
    drawn=0;
    for(const chunk of chunks) {
      if(shut && decks[chunk.ring].close) continue;
      const [x,y,z,r]=ball(chunk,time);
      if(!seen(x,y,z,r)) continue;
      const away=max(1,hypot(x-cam.eye[0],y-cam.eye[1],z-cam.eye[2])-r);
      const limit=min(60000,128*pixels*away/scale);
      // Sizes fall within a district: find the last block worth drawing.
      let lo=0, hi=chunk.count;
      while(lo<hi) {const m=(lo+hi)>>1;if(sizes[chunk.first+m]>limit) lo=m+1;else hi=m;}
      if(!lo) continue;
      ready.blocks.part(chunk.first);
      gl.uniform1f(u.limit,limit);
      gl.drawArraysInstanced(gl.TRIANGLES,0,18,lo);
      drawn+=lo;
    }
  }
  function follow(cam) {
    // The speed of the eye, from where it was a frame ago. A cut is no speed.
    const now=performance.now(), dt=(now-last.at)/1000;
    if(last.eye && dt>0 && dt<.12 && !calm) {
      const v=cam.eye.map((n,i)=>(n-last.eye[i])/dt), fast=hypot(...v);
      const k=1-Math.exp(-dt*11);
      if(fast<2600) for(let i=0;i<3;i++) last.drift[i]+=(v[i]-last.drift[i])*k;
    } else last.drift.fill(0);
    last.eye=[...cam.eye];last.at=now;
    last.speed=hypot(...last.drift);
  }
  return {
    count,get drawn(){return drawn;},
    solid(cam,time,shut=false,still=false) {
      recorded=still;calm=Boolean(cam.calm);
      share+=(device.share-share)*.08;
      if(!whole()) return;
      device.distant(true);
      if(has('birds') && !still) {
        set(ready.birds,cam,time,shut);
        gl.drawArraysInstanced(gl.TRIANGLES,0,27,floor(count.bird*share));
      }
      if(has('blocks')) city(cam,time,shut);
      if(has('trains') && !still) {
        gl.uniform1f(set(ready.trains,cam,time,shut).limit,0);
        gl.drawArraysInstanced(gl.TRIANGLES,0,18,count.train);
      }
      if(has('floors')) {
        set(ready.floors,cam,time,shut);
        gl.drawArraysInstanced(gl.TRIANGLES,0,4*192*6,decks.length);
      }
      if(!day && has('ground')) {
        set(ready.ground,cam,time,shut);
        gl.drawArrays(gl.TRIANGLES,0,6);
      }
      device.distant(false);
    },
    glow(cam,time,shut=false) {
      if(!whole()) return;
      follow(cam);
      device.translucent(!day,true);
      const strands=(name,n)=>{if(has(name)) {set(ready[name],cam,time,shut);quads(n);}};
      strands('beams',count.beam);
      strands('lanes',floor(count.lane*share));
      device.translucent(!day);
      strands('orbits',count.orbit);
      strands('arcs',count.arc);
      strands('fibres',count.fibre);
      if(has('falls')) {
        set(ready.falls,cam,time,shut);
        gl.drawArraysInstanced(gl.TRIANGLES,0,48,count.fall);
      }
      strands('panes',count.panel);
      if(has('motes')) {
        gl.uniform3fv(set(ready.motes,cam,time,shut).drift,last.drift);
        quads(last.speed>14?900:220);
      }
      device.translucent(false);
      // Petals cover each other, so the crown keeps its colors where light
      // that adds up would turn it white.
      if(has('leaves')) {
        set(ready.leaves,cam,time,shut);
        gl.drawArrays(gl.POINTS,0,floor(count.leaf*share));
      }
      if(has('people')) {
        device.translucent(false,true);
        set(ready.people,cam,time,shut);
        gl.drawArrays(gl.POINTS,0,floor(count.resident*share));
      }
    },
    // For the lens: where the light of the core stands in the picture, and
    // how fast it is flown. Turning the view or stepping back moves the eye
    // as far, but the hand is looking then: only `rush` blurs the picture.
    optics(cam) {
      const [x,y,z]=hub, m=cam.screen, w=m[3]*x+m[7]*y+m[11]*z+m[15];
      const fx=(m[0]*x+m[4]*y+m[8]*z+m[12])/w*.5+.5, fy=(m[1]*x+m[5]*y+m[9]*z+m[13])/w*.5+.5;
      const off=max(0,Math.abs(fx-.5)-.5,Math.abs(fy-.5)-.5);
      const shine=w>0?max(0,1-off*2.2):0;
      const quick=calm?0:(cam.rush??0)*min(1,max(0,(last.speed-70)/330));
      return {focus:[fx,fy],shine:shine*(day?.3:.42),rush:quick*quick*(3-2*quick),
        // The softest edge is as wide on every screen.
        reach:.0012*gl.drawingBufferHeight};
    }
  };
}

// The native city doesn't depend on its surroundings. A driver that rejects
// one of these programs still draws everything it drew before.
export function outerWorld(device,options) {
  try { return makeExpanse(device,options); }
  catch(error) {
    console.warn('外側の街を省いて表示します。',error.message);
    return {count:{},drawn:0,solid(){},glow(){},optics(){return null;}};
  }
}
