// Follow the device. When frames arrive late, the picture gives up some of
// its resolution and its smallest buildings, a step at a time, and only for
// as long as that helps. Words, keys and maps live on another surface and
// always stay sharp.
export const steps=[{scale:1,share:1},{scale:.86,share:.8},{scale:.72,share:.62},{scale:.6,share:.46},{scale:.5,share:.32},
  // Without a graphics processor: a sketch of the outer world.
  {scale:.4,share:.1}];

export function governor(start=0) {
  let level=start,last=0,sum=0,count=0,first=0,cuts=0,rest=0,patience=24,paused=false;
  const settle=()=>{sum=count=0;};
  function step(now) {
    const gap=now-last;
    last=now;
    if(!(gap>0)) return level;
    // One long gap is a pause, a hidden page or a new program. Two in a row
    // are a device that needs help at once.
    if(gap>150) {
      const again=paused;
      paused=true;
      if(!again || gap>2500) {if(gap>2500)paused=false;return level;}
    } else paused=false;
    sum+=Math.min(gap,400);
    count++;
    if(count<24 && !(sum>700 && count>4)) return level;
    const mean=sum/count;
    settle();
    if(rest>0 && mean<34) {rest--;return level;}
    if(mean>24) {
      if(!cuts) first=mean;
      // A display that simply runs at 30 Hz gains nothing from this.
      if(cuts>=2 && mean>first*.9 && mean<40) {level=0;cuts=0;rest=patience*=2;}
      else if(level<steps.length-1) {level=Math.min(steps.length-1,level+(mean>55?2:1));cuts++;}
    } else if(level && mean<17.6) {
      // Try the next step up now and then, less often each time.
      level--;
      if(!level) cuts=0;
      rest=patience;
      patience=Math.min(1200,patience*2);
    }
    return level;
  }
  // Not Object.assign: that would copy the level of this moment.
  return Object.defineProperty(step,'level',{get:()=>level});
}
