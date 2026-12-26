// The same directional irradiance moments, visibility and BRDF as the
// native edition. Geometry remains in its own Y-up coordinate system.
import { materials, lightSource } from './light-source.mjs';
import { verifiedBytes } from './data.mjs';

export function loadField(name,signal) {
  if(!Object.hasOwn(lightSource,name))throw Error('未登録の照明です。');
  return verifiedBytes(new URL('./'+name+'.light.gz',import.meta.url),lightSource[name],signal);
}

// Evaluate diffuse bounce and one area light in addition to sunlight.
// Coefficients are trilinearly filtered. Leave half a voxel at each end
// of a slab, so neighboring colors never bleed across the z boundary.
export const illumination=materials+`
uniform highp sampler3D probes;
vec3 unitVector(vec3 v) { return v*inversesqrt(max(dot(v,v),1.e-10)); }
vec4 slab(vec3 uv,float plane) {
  float z=(clamp(uv.z,.5/56.,1.-.5/56.)+plane)*.25;
  return texture(probes,vec3(uv.xy,z));
}
vec3 physical(vec3 pigment,float metal,float rough,vec3 point,vec3 normal,bool day) {
  vec3 v=unitVector(eye-point);
  vec3 n=unitVector(normal);
  if(dot(n,v)<0.)n=-n;
  vec3 base=clamp(pigment,0.,.992);
  vec3 uv=day?(point-vec3(-134.,-32.,-218.))/vec3(283.,116.,327.):
              (point-vec3(-88.,-48.,-149.))/vec3(199.,109.,197.);
  uv+=n*vec3(.008,.013,.007);
  vec3 border=min(uv,1.-uv);
  float edge=smoothstep(.001,.098,min(border.x,min(border.y,border.z)));
  vec3 visibility=mix(vec3(1.,1.,0.),clamp(slab(uv,3.).xyz,0.,1.),edge);
  vec4 moment=vec4(1.,n);
  vec3 bounce=max(vec3(0.),vec3(dot(slab(uv,0.),moment),
    dot(slab(uv,1.),moment),dot(slab(uv,2.),moment)))*edge;
  vec3 ground=day?vec3(.38,.263,.206):vec3(.039,.019,.057);
  vec3 sky=day?vec3(.742,.774,.932):vec3(.088,.144,.317);
  vec3 diffuse=mix(ground,sky,n.y*.5+.5)*(.34+.66*visibility.x);
  vec3 reflection=mix(ground,sky,reflect(-v,n).y*.5+.5);
  reflection=mix(reflection,diffuse,rough*rough)*(.63+.37*visibility.x)+bounce*.41;
  vec3 c=reflectedBRDF(base,metal,rough,max(0.,dot(n,v)),diffuse+bounce,reflection);
  vec3 sun=normalize(day?vec3(.76,.63,-.56):vec3(-.37,.67,.52));
  vec3 solar=day?vec3(4.07,3.23,2.44):vec3(.63,.81,1.47);
  float width=day?.083:.153;
  c+=directBRDF(base,metal,min(1.,sqrt(rough*rough+width*width)),n,v,sun,
    solar*(.085+.915*visibility.y));
  vec3 toward=(day?vec3(5.,15.37,-31.):vec3(-5.,14.,-98.))-point;
  float d=max(.001,length(toward));
  float range=day?29.:53., radius=day?4.07:6.18;
  if(d<range && dot(n,toward)>0.) {
    vec3 energy=vec3(.016,.147,1.)*(day?442.:1350.)*pointFalloff(d,radius,range);
    float spread=min(1.,sqrt(rough*rough+.42*radius/(radius+d)));
    c+=directBRDF(base,metal,spread,n,v,toward/d,energy*(1.-.9*visibility.z));
  }
  return max(c,vec3(0.));
}
// A soft shoulder retains hue in luminous paper and specular highlights.
vec3 developed(vec3 linearColor) {
  vec3 c=max(linearColor,vec3(0.));
  vec3 high=max(vec3(0.),c-.62);
  return sqrt(min(c,vec3(.62))+.38*high/(high+.38));
}
`;
