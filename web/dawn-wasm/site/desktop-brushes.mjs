// Brush records are four float4s from DisplayOS, in device pixels. Draw into
// the retained desktop texture in guest row order, then the presenter blits
// it to canvas. The atlas stays on the GPU between frames; the guest hands
// over only the rows it added.
const vertex = `#version 300 es
precision highp float;
layout(location=4) in vec2 corner;
layout(location=0) in vec4 bounds;
layout(location=1) in vec4 geometry;
layout(location=2) in vec4 parameters;
layout(location=3) in vec4 ink;
uniform vec2 viewport;
flat out vec4 box, shape, brush, color;
void main(){
    box=bounds; shape=geometry; brush=parameters; color=ink;
    vec2 p=bounds.xy+corner*bounds.zw;
    if(parameters.x==8.0){
      p=corner.y>0.0?parameters.yz:(corner.x>0.0?geometry.zw:geometry.xy);
      brush.x=0.0;
    }
    gl_Position=vec4(2.0*p/viewport-1.0,0,1);
}`;
const fragment = `#version 300 es
precision highp float;
uniform highp sampler2D atlas;
flat in vec4 box,shape,brush,color;
out vec4 result;
float rounded(vec2 p,vec4 r,float radius){
    vec2 z=p-r.xy;
    if(any(lessThan(z,vec2(0)))||any(greaterThanEqual(z,r.zw)))return 0.0;
    float rad=max(0.0,min(radius,min(r.z,r.w)*0.5));
    rad=floor(rad);
    vec2 center=clamp(z,vec2(rad),r.zw-rad);
    if(any(equal(center,z)))return 255.0;
    return floor(255.0*clamp(rad-length(z-center)+0.5,0.0,1.0));
}
void main(){
    vec2 p=gl_FragCoord.xy;
    float a=color.a;
    int kind=int(brush.x);
    if(kind==1){
        vec4 r=shape;
        if(brush.z==1.0)r.w+=2.0*min(brush.y,floor(r.z*0.5));
        float cov=rounded(p,r,brush.y);
        // An outline is one CSS pixel wide: brush.w device pixels (0 means one).
        float line=max(brush.w,1.0);
        if(brush.z==2.0)cov-=rounded(p,r+vec4(line,line,-2.0*line,-2.0*line),max(0.0,brush.y-line));
        a=floor(cov*a/255.0);
    }else if(kind==2){
        vec2 delta=(brush.y==1.0?floor(p):p)-shape.xy;
        float d=length(delta);
        if(brush.y==1.0){
            float q=dot(delta,delta);
            if(q>5.0)discard;
            if(q==2.0)d=1.4142;else if(q==5.0)d=2.2361;
        }
        a=floor(clamp(shape.z-d+0.5,0.0,1.0)*a);
    }else if(kind==3){
        vec2 center=shape.xy;
        // The glow sways by rows of CSS pixels: brush.w device rows each (0 means one).
        center.x+=brush.y*sin(floor(floor(p.y)/max(brush.w,1.0))*0.11+brush.z);
        vec2 d=p-center;float rr=shape.z*shape.z;
        float t=max(0.0,rr-dot(d,d));
        a=floor(t*t*(a/(rr*rr)));
    }else if(kind==4){
        vec2 d=shape.zw-shape.xy;float l=dot(d,d);
        vec2 rel=p-shape.xy;
        float u=l==0.0?0.0:clamp(dot(rel,d)/l,0.0,1.0);
        a=floor(a*clamp(brush.y*0.5-length(rel-d*u)+0.5,0.0,1.0));
    }else if(kind==5){
        float d=length(p-shape.xy),halfWidth=shape.w*0.5;
        a=floor(a*clamp(shape.z+halfWidth-d+0.5,0.0,1.0)*clamp(d-shape.z+halfWidth+0.5,0.0,1.0));
    }else if(kind==6){
        a=floor(round(texelFetch(atlas,ivec2(shape.xy+floor(p-box.xy)),0).a*255.0)*a/255.0);
    }else if(kind==7){
        vec2 local=floor(p-box.xy);
        if(brush.y!=0.0)local.x=box.z-1.0-local.x;
        result=texelFetch(atlas,ivec2(shape.xy+floor(local*shape.zw/box.zw)),0).bgra;
        return;
    }
    a=clamp(a,0.0,255.0)/255.0;
    result=vec4(color.rgb*(a/255.0),a);
}`;

export function shellBrushRenderer(gl, width, height) {
    const program=gl.createProgram();
    for(const [type,source] of [[gl.VERTEX_SHADER,vertex],[gl.FRAGMENT_SHADER,fragment]]){
        const shader=gl.createShader(type);
        gl.shaderSource(shader,source);gl.compileShader(shader);
        if(!gl.getShaderParameter(shader,gl.COMPILE_STATUS))throw Error(gl.getShaderInfoLog(shader));
        gl.attachShader(program,shader);gl.deleteShader(shader);
    }
    gl.linkProgram(program);
    if(!gl.getProgramParameter(program,gl.LINK_STATUS))throw Error(gl.getProgramInfoLog(program));
    const vao=gl.createVertexArray(), records=gl.createBuffer(), atlas=gl.createTexture();
    gl.bindVertexArray(vao);gl.bindBuffer(gl.ARRAY_BUFFER,records);
    for(let i=0;i<4;i++){
        gl.enableVertexAttribArray(i);gl.vertexAttribPointer(i,4,gl.FLOAT,false,64,16*i);
        gl.vertexAttribDivisor(i,1);
    }
    const unit=gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER,unit);gl.bufferData(gl.ARRAY_BUFFER,new Float32Array([0,0,1,0,0,1,1,1]),gl.STATIC_DRAW);
    gl.enableVertexAttribArray(4);gl.vertexAttribPointer(4,2,gl.FLOAT,false,0,0);gl.vertexAttribDivisor(4,0);
    const viewport=gl.getUniformLocation(program,'viewport');
    gl.useProgram(program);gl.uniform2f(viewport,width,height);
    gl.uniform1i(gl.getUniformLocation(program,'atlas'),0);
    gl.activeTexture(gl.TEXTURE0);gl.bindTexture(gl.TEXTURE_2D,atlas);
    gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MIN_FILTER,gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MAG_FILTER,gl.NEAREST);
    let atlasWidth=0,atlasHeight=0;
    // Take the rows the guest added to its atlas since the frame before.
    function load(scene){
        gl.activeTexture(gl.TEXTURE0);gl.bindTexture(gl.TEXTURE_2D,atlas);
        if(scene.atlasWidth!==atlasWidth || scene.atlasHeight!==atlasHeight){
            ({atlasWidth,atlasHeight}=scene);
            gl.texImage2D(gl.TEXTURE_2D,0,gl.RGBA8,atlasWidth,atlasHeight,0,gl.RGBA,gl.UNSIGNED_BYTE,null);
        }
        const rows=scene.atlas;
        if(rows?.pixels.length) gl.texSubImage2D(gl.TEXTURE_2D,0,0,rows.y,atlasWidth,rows.pixels.length/4/atlasWidth,gl.RGBA,gl.UNSIGNED_BYTE,rows.pixels);
    }
    function draw(target, scene, w=width, h=height){
        gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER,target);gl.viewport(0,0,w,h);
        gl.useProgram(program);gl.uniform2f(viewport,w,h);gl.bindVertexArray(vao);gl.bindBuffer(gl.ARRAY_BUFFER,records);
        gl.bufferData(gl.ARRAY_BUFFER,scene.records,gl.DYNAMIC_DRAW);
        gl.activeTexture(gl.TEXTURE0);gl.bindTexture(gl.TEXTURE_2D,atlas);
        gl.disable(gl.DITHER);gl.enable(gl.BLEND);gl.blendFunc(gl.ONE,gl.ONE_MINUS_SRC_ALPHA);
        gl.clearColor(0,0,0,1);gl.clear(gl.COLOR_BUFFER_BIT);
        gl.drawArraysInstanced(gl.TRIANGLE_STRIP,0,4,scene.records.byteLength/64);
        gl.disable(gl.BLEND);gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER,null);
    }
    return {load,draw};
}
