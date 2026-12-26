// WASI Preview 1 for the Dawn editor. Each invocation starts without a host
// directory, environment, or IPC. Only the two pinned compiler modules get
// a virtual root, read-only headers/libraries and a disposable object folder.
const codec = new TextEncoder();
const maxIO = 64*1024, maxFile = 16*1024*1024;
const BADF=8, EXIST=20, INVAL=28, IO=29, NOENT=44, NOTDIR=54, NOSYS=52, ROFS=69;
const STREAM=2, DIRECTORY=3, REGULAR=4;

function file(content,type=REGULAR) {
  return {bytes:content,size:content.length,type};
}

export function sources(sdk,source) {
  const entries = new Map();
  let allocated = 0;
  function insert(name,value) {
    entries.set(name,{inode:BigInt(entries.size+1),...value});
  }
  const folder = name=>insert(name,file(new Uint8Array(),DIRECTORY));
  for (const dir of ['/','/work','/tmp']) folder(dir);
  for (const [name,data] of sdk) {
    insert(name,file(data));
    let end = name.lastIndexOf('/');
    while (end>0 && !entries.has(name.slice(0,end))) {
      folder(name.slice(0,end));
      end = name.lastIndexOf('/',end-1);
    }
  }
  insert('/work/main.cpp',file(codec.encode(source)));
  function writable(name) {
    return /^\/(?:tmp|work)\/[^/]+$/.test(name) && name!=='/work/main.cpp';
  }
  return {
    entries,writable,
    create(name) {
      if (entries.size>9000) throw Error('作業ファイルが多すぎます。');
      insert(name,{...file(new Uint8Array()),scratch:true});
      return entries.get(name);
    },
    resize(node,n) {
      if (!node.scratch) return ROFS;
      if (!Number.isSafeInteger(n) || n<0 || n>maxFile) return INVAL;
      if (n>node.bytes.length) {
        const size = Math.max(node.bytes.length*2,n);
        const next = allocated+size-node.bytes.length;
        if (next>32*1024*1024) throw Error('作業ファイルは合計 32 MiB までです。');
        allocated = next;
        const data = new Uint8Array(size);
        data.set(node.bytes);
        node.bytes = data;
      }
      if (n<node.size) node.bytes.fill(0,n,node.size);
      node.size = n;
      return 0;
    },
    product(name) {
      const node = entries.get('/work/'+name);
      if (!node?.scratch || !node.size) throw Error('出力が作られませんでした。');
      return node.bytes.slice(0,node.size);
    }
  };
}

function normalized(path) {
  const parts = [];
  for (const part of path.split('/')) {
    if (!part || part==='.') continue;
    if (part==='..') parts.pop();
    else parts.push(part);
  }
  return '/'+parts.join('/');
}

export function execute(module,argv,input=new Uint8Array(),fs=null) {
  let memory, view, data;
  const refresh = ()=>{
    if (memory.buffer!==data?.buffer) {
      view = new DataView(memory.buffer);
      data = new Uint8Array(memory.buffer);
    }
  };
  const slice = (ptr,len)=>new Uint8Array(memory.buffer,ptr>>>0,len>>>0);
  const write32 = (p,n)=>view.setUint32(p,n,true);
  const write64 = (p,n)=>view.setBigUint64(p,BigInt(n),true);
  const read32 = p=>view.getUint32(p,true);
  const args = argv.map(s=>codec.encode(s+'\0'));
  const stdout = file(new Uint8Array(maxIO),STREAM);
  const stderr = file(new Uint8Array(maxIO),STREAM);
  stdout.size = stderr.size = 0;
  const descriptor = (node,offset=0)=>({node,offset});
  const open = new Map([[0,descriptor(file(input,STREAM))],[1,descriptor(stdout)],[2,descriptor(stderr)]]);
  if (fs) open.set(3,descriptor(fs.entries.get('/')));
  let next = 4;
  const decoder = new TextDecoder();
  function path(fd,p,n) {
    if (!fs || fd!==3 || !open.has(3) || n<1 || n>4096) return null;
    return normalized(decoder.decode(slice(p,n)));
  }
  function transfer(fd,vectors,count,stored,write,start=null) {
    const entry = open.get(fd);
    if (!entry || entry.node.type===DIRECTORY || write && !fd || !write && (fd===1 || fd===2)) return BADF;
    if (count<0 || count>1024) return INVAL;
    const {node} = entry;
    let total = 0;
    let offset = start===null ? entry.offset : Number(start);
    if (!Number.isSafeInteger(offset) || offset<0) return INVAL;
    for (let i=0;i<count;i++) {
      const target = slice(read32(vectors+i*8),read32(vectors+i*8+4));
      let size = target.length;
      if (write) {
        if (node.type===STREAM) {
          if (offset+size>maxIO) throw Error('出力が 64 KiB を超えました。');
          node.size = offset+size;
        } else {
          const rc = fs.resize(node,Math.max(offset+size,node.size));
          if (rc) return rc;
        }
        node.bytes.set(target,offset);
      } else {
        size = Math.min(size,Math.max(0,node.size-offset));
        if (size) target.set(node.bytes.subarray(offset,offset+size));
      }
      offset += size;
      total += size;
      if (size!==target.length) break;
    }
    if (start===null) entry.offset = offset;
    write32(stored,total);
    return 0;
  }
  function stat(node,ptr) {
    if (!node) return NOENT;
    slice(ptr,64).fill(0);
    write64(ptr,1);
    write64(ptr+8,node.inode??0);
    data[ptr+16] = node.type;
    write64(ptr+24,1);
    write64(ptr+32,node.size);
    return 0;
  }
  let status = 0;
  const exit = {};
  const calls = {
    args_sizes_get(n,len) {
      write32(n,args.length);
      write32(len,args.reduce((sum,item)=>sum+item.length,0));
      return 0;
    },
    args_get(ptr,p) {
      for (const arg of args) { write32(ptr,p); data.set(arg,p); ptr+=4; p+=arg.length; }
      return 0;
    },
    environ_sizes_get(n,len) { write32(n,0); write32(len,0); return 0; },
    environ_get() { return 0; },
    clock_time_get(clock,precision,out) {
      const t = clock===0 ? BigInt(Date.now())*1000000n : BigInt(Math.floor(performance.now()*1e6));
      write64(out,t);
      return 0;
    },
    random_get(p,n) {
      if (n<0 || n>65536) return INVAL;
      crypto.getRandomValues(slice(p,n));
      return 0;
    },
    fd_prestat_get(fd,out) {
      if (fd!==3 || !open.has(fd)) return BADF;
      write32(out,0); write32(out+4,1); return 0;
    },
    fd_prestat_dir_name(fd,p,n) {
      if (fd!==3 || !open.has(fd) || n<1) return BADF;
      data[p]=47;
      return 0;
    },
    fd_close(fd) { return open.delete(fd)?0:BADF; },
    fd_fdstat_get(fd,p) {
      if (!open.has(fd)) return BADF;
      slice(p,24).fill(0);
      data[p]=open.get(fd).node.type;
      const rights = fd===0 ? 2 : fd<3 ? 64 : 0x3fffffff;
      write64(p+8,rights);
      write64(p+16,fd===3?rights:0);
      return 0;
    },
    fd_filestat_get(fd,p) { return open.has(fd)?stat(open.get(fd).node,p):BADF; },
    fd_filestat_set_size(fd,size) {
      return fs && open.has(fd) ? fs.resize(open.get(fd).node,Number(size)) : BADF;
    },
    fd_seek(fd,off,from,p) {
      const entry=open.get(fd);
      if (fd<4 || !entry) return BADF;
      const end = [0,entry.offset,entry.node.size][from]+Number(off);
      if (!Number.isSafeInteger(end) || end<0 || end>maxFile) return INVAL;
      entry.offset=end;
      write64(p,end);
      return 0;
    },
    fd_tell(fd,p) { return calls.fd_seek(fd,0n,1,p); },
    fd_read(fd,i,n,out) { return transfer(fd,i,n,out,false); },
    fd_pread(fd,i,n,off,out) { return transfer(fd,i,n,out,false,off); },
    fd_write(fd,i,n,out) { return transfer(fd,i,n,out,true); },
    path_filestat_get(fd,flags,p,n,out) {
      const name=path(fd,p,n);
      return name ? stat(fs.entries.get(name),out) : BADF;
    },
    path_open(fd,lookup,p,n,flags,base,inherit,fdflags,result) {
      const name=path(fd,p,n);
      if (!name) return BADF;
      let node=fs.entries.get(name);
      if (node && (flags&5)===5) return EXIST;
      if (flags&9 && !fs.writable(name)) return ROFS;
      if (!node && flags&1) node=fs.create(name);
      if (!node) return NOENT;
      if (flags&2 && node.type!==DIRECTORY) return NOTDIR;
      if (flags&8 && fs.resize(node,0)) return IO;
      if (open.size>256) return IO;
      write32(result,next);
      open.set(next++,descriptor(node,fdflags&1?node.size:0));
      return 0;
    },
    path_rename(fd,a,n,to,b,m) {
      const from=path(fd,a,n), dest=path(to,b,m);
      if (!from || !dest) return BADF;
      const node=fs.entries.get(from);
      if (!node) return NOENT;
      if (!node.scratch || !fs.writable(dest)) return ROFS;
      fs.entries.delete(from);
      fs.entries.set(dest,node);
      return 0;
    },
    path_unlink_file(fd,p,n) {
      const name=path(fd,p,n);
      if (!name) return BADF;
      if (!fs.writable(name)) return ROFS;
      return fs.entries.delete(name)?0:NOENT;
    },
    proc_exit(n) { status=n; throw exit; }
  };
  const imports = Object.create(null);
  for (const item of WebAssembly.Module.imports(module)) {
    if (item.module!=='wasi_snapshot_preview1' || item.kind!=='function') throw Error('未対応の実行形式です。');
    imports[item.name] = Object.hasOwn(calls,item.name)
      ? (...args)=>{ refresh(); return calls[item.name](...args); } : ()=>NOSYS;
  }
  const instance = new WebAssembly.Instance(module,{wasi_snapshot_preview1:imports});
  memory = instance.exports.memory;
  if (!(memory instanceof WebAssembly.Memory) || !instance.exports._start) throw Error('起動手続きがありません。');
  try { instance.exports._start(); }
  catch (error) { if (error!==exit) throw error; }
  return {status,out:stdout.bytes.slice(0,stdout.size),err:stderr.bytes.slice(0,stderr.size)};
}
