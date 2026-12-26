// A 4K panel at 1x and a 1920 × 1080 panel at 2x have the same backing
// store. Keep CSS layout and physical resolution separate on smaller screens.
export const uhdWidth=3840, uhdHeight=2160, uhdPixels=uhdWidth*uhdHeight;

// Pick a single layout scale from the full desktop in CSS pixels, even
// when a sidebar is open. A HiDPI 1920 × 1080 viewport is already legible.
export function desktopScale(width,height) {
  return width>=3200 && height>=1800 ? 2 : 1;
}

// Canvas border boxes are the visible surfaces. A destination can be a
// logical UI plane (Dawn, city) or an application's own buffer (Wayland).
export function surfacePoint(event,rect,width,height) {
  return [(event.clientX-rect.left)*width/rect.width,(event.clientY-rect.top)*height/rect.height];
}

// A move between monitors can change pixel density without a CSS resize.
export function watchDensity(view,changed,signal) {
  const watch=()=>view.matchMedia(`(resolution: ${view.devicePixelRatio}dppx)`).addEventListener('change',()=>{
    watch();
    changed();
  },{once:true,signal});
  watch();
}

export function surfaceSize(width,height,ratio,limit=uhdPixels,max=8192) {
  const scale=Math.min(ratio||1,2,Math.sqrt(limit/(width*height)),max/width,max/height);
  const w=Math.max(1,Math.round(width*scale));
  const h=Math.max(1,Math.round(height*scale));
  return [w,Math.min(h,Math.floor(limit/w))];
}
