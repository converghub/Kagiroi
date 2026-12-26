// One integer score per (search program, candidate). Browser WebGPU maps
// to Metal on Apple hardware. Frames, notes and executables never enter the
// buffers. The caller independently checks the scores before selection.
const source = `
struct Row { lo: vec4i, hi: vec4i }
@group(0) @binding(0) var<storage,read> features: array<Row>;
@group(0) @binding(1) var<storage,read> rules: array<Row>;
@group(0) @binding(2) var<storage,read_write> scores: array<i32>;
@compute @workgroup_size(64)
fn rank(@builtin(global_invocation_id) id: vec3u) {
  let count = arrayLength(&features);
  if (id.x >= count || id.y >= arrayLength(&rules)) { return; }
  let f = features[id.x];
  let r = rules[id.y];
  scores[id.y*count+id.x] = dot(f.lo,r.lo) + dot(f.hi,r.hi);
}`;

export async function openRanker() {
  const adapter=await globalThis.navigator?.gpu?.requestAdapter();
  if(!adapter || adapter.info?.isFallbackAdapter || adapter.isFallbackAdapter ||
      /swiftshader|llvmpipe/i.test(adapter.info?.description??'')) return null;
  const device=await adapter.requestDevice();
  const {vendor='',architecture=''}=adapter.info??{};
  const queue=device.queue;
  let pipeline;
  try {
    pipeline=await device.createComputePipelineAsync({layout:'auto',
      compute:{module:device.createShaderModule({code:source}),entryPoint:'rank'}});
  } catch(e) { device.destroy();throw e; }
  async function rank(features,programs) {
    const n=features.length/8,m=programs.length/8;
    if(!(features instanceof Int32Array && programs instanceof Int32Array &&
        Number.isInteger(n) && n>0 && n<=32768 && Number.isInteger(m) && m>0 && m<=256 &&
        features.every(x=>Math.abs(x)<=65535) && programs.every(x=>Math.abs(x)<=31)))
      throw Error('GPU に渡す候補が上限を超えました。');
    const buffers=[];
    function buffer(size,usage,data) {
      const b=device.createBuffer({size,usage});
      buffers.push(b);
      if(data) queue.writeBuffer(b,0,data);
      return b;
    }
    const {STORAGE,COPY_DST,COPY_SRC,MAP_READ}=GPUBufferUsage;
    device.pushErrorScope('validation');
    try {
      const a=buffer(features.byteLength,STORAGE|COPY_DST,features);
      const b=buffer(programs.byteLength,STORAGE|COPY_DST,programs);
      const out=buffer(n*m*4,STORAGE|COPY_SRC);
      const reply=buffer(n*m*4,MAP_READ|COPY_DST);
      const bind=device.createBindGroup({layout:pipeline.getBindGroupLayout(0),
        entries:[a,b,out].map((buffer,binding)=>({binding,resource:{buffer}}))});
      const encoder=device.createCommandEncoder(),pass=encoder.beginComputePass();
      pass.setPipeline(pipeline);
      pass.setBindGroup(0,bind);
      pass.dispatchWorkgroups(Math.ceil(n/64),m);
      pass.end();
      encoder.copyBufferToBuffer(out,0,reply,0,n*m*4);
      queue.submit([encoder.finish()]);
      await reply.mapAsync(GPUMapMode.READ);
      const values=new Int32Array(reply.getMappedRange().slice(0));
      reply.unmap();
      return values;
    } finally {
      for(const b of buffers) b.destroy();
      const error=await device.popErrorScope();
      if(error) throw Error(error.message);
    }
  }
  return {vendor,architecture,rank,close:()=>device.destroy()};
}
