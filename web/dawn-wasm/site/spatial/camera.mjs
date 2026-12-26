// The same Y-up, −Z-forward perspective drives GPU drawing, software
// projection, touch selection and annotated observations.
const { cos, sin, min } = Math;

export function camera({ x, y, z, pitch, yaw, distance, half, roll=0, aperture=.94, far=680, near=.045 }, width, height) {
  const cx = cos(pitch), sx = sin(pitch), cy = cos(yaw), sy = sin(yaw);
  const focal = min(width*aperture, height/(2*half));
  const horizontal = [cy,0,sy], vertical = [sx*sy,cx,-sx*cy], forward = [cx*sy,-sx,-cx*cy];
  const right=horizontal.map((k,i)=>k*cos(roll)+vertical[i]*sin(roll));
  const up=vertical.map((k,i)=>k*cos(roll)-horizontal[i]*sin(roll));
  const eye = [x-forward[0]*distance, y-forward[1]*distance, z-forward[2]*distance];
  const hx=width/(2*focal), hy=height/(2*focal);
  const c=(far+near)/(far-near), b=2*far*near/(far-near);
  const basis=[...right.map(k=>k*hx),...up.map(k=>k*hy),...forward];
  const offset = a => -(a[0]*eye[0]+a[1]*eye[1]+a[2]*eye[2]);
  const screen = [];
  for(let i=0;i<3;i++) screen.push(right[i]/hx,up[i]/hy,c*forward[i],forward[i]);
  screen.push(offset(right)/hx,offset(up)/hy,c*offset(forward)-b,offset(forward));
  function project([a, b, c]) {
    const dx = a - x, dy = b - y, dz = c - z;
    const along = sy * dx - cy * dz;
    const depth = distance + cx * along - sx * dy;
    if (depth < .2 || depth>far) return null;
    const scale = focal / depth;
    return {
      x: width / 2 + (right[0]*dx+right[1]*dy+right[2]*dz) * scale,
      y: height / 2 - (up[0]*dx+up[1]*dy+up[2]*dz) * scale, depth, scale
    };
  }
  return { project, yaw, pitch, distance, width, height, focal, eye, right, up, forward, basis, screen };
}


// Change the actual eye and tilt during entry. Don't change the user's
// orbit, even if a flight is interrupted and reversed half way through.
export function approachView(view,remaining=0) {
  if (!remaining) return view;
  return {...view,distance:view.distance+remaining*min(18,view.distance*.46),
    pitch:view.pitch+remaining*.11,roll:(view.roll??0)-remaining*.07};
}
