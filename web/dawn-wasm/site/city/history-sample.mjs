// An invented record, for a visitor who has none yet. It goes through the
// same reader as a chosen file and is called a sample wherever it is shown.
const hex=n=>n.toString(16).padStart(64,'0');
const services=[1,2,3,4,5,4102];
const load=[1400,5200,900,700,480,2600];
const points=[
  [21_000,[4103],1],[52_000,[4103,4104],2],[98_000,[4103,4104],3.1],
  [151_000,[4104,4105],4.4],[214_000,[4104,4105],5.6]
];
const rows=points.map(([at,apps,share],i)=>({
  number:String(i+1),parent:i?String(i):0,at,
  groups:[...services.map((id,k)=>[id,id===2?3:1,Math.round(load[k]*share)]),
    ...apps.map((id,k)=>[id,k+1,Math.round((900+1500*k)*share)])],
  active:apps,ram:hex(500+i),root:hex(100+i)
}));
const back=(point,tasks,ns,more={})=>({number:String(point),key:hex(99+point),tasks,ns,...more});
const returns=[
  back(2,[4104],412_000_000),
  back(3,[],1_858_000_000,{worker:true,attached:true}),
  back(4,[4105],655_000_000),
  back(4,[],2_340_000_000,{worker:true}),
  back(5,[],6_187_000_000)
];
export const sampleHistory=()=>new Blob([JSON.stringify({
  schema:'kagiroi.city.history.v1',name:'sample/dawn',rows,returns,
  role:'diagnostic_fallback',acceptance_eligible:false,release_proof:false
})],{type:'application/json'});
