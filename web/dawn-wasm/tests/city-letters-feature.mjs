// Offline reader. Does not import a city module, trust a recorded pass flag,
// execute a ticket, or require a private key or network connection.
// node web/dawn-wasm/tests/city-letters-feature.mjs BUILD A-proposal B-extension A-result [A-end B-end]
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { mkdtemp, open, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';

const tag='kagiroi.city.recovery.v2';
// The challenge is an existing recovery experiment. Only the transport
// and signature changed. Do not change what the two cities reproduce.
const probe='kagiroi.city.recovery.v1';
const openssl=process.env.KAGIROI_DAWN_OPENSSL ?? (process.platform==='darwin'
  ? (process.arch==='arm64'?'/opt/homebrew':'/usr/local')+'/opt/openssl@3/bin/openssl'
  : '/usr/bin/openssl');

// Use OpenSSL 3.5+ independently of both the Rust signer and the Wasm
// verifier. RFC 9881 id-ml-dsa-87, absent AlgorithmIdentifier parameters.
async function authenticate(point,signature,data) {
  assert.equal(point.length,2592);
  assert.equal(signature.length,4627);
  const spki=Buffer.from('30820a32300b060960864801650304031303820a2100','hex');
  const folder=await mkdtemp(join(tmpdir(),'dawn-city-verify-'));
  try {
    const key=join(folder,'public.der'), sig=join(folder,'card.sig'), message=join(folder,'card.msg');
    const options={mode:0o600,flag:'wx'};
    await writeFile(key,Buffer.concat([spki,point]),options);
    await writeFile(sig,signature,options);
    await writeFile(message,data,options);
    execFileSync(openssl,['pkeyutl','-verify','-pubin','-keyform','DER','-inkey',key,
      '-sigfile',sig,'-rawin','-in',message,'-pkeyopt','context-string:Kagiroi.Dawn.CityLetter.v2'],
      {stdio:'pipe',timeout:10000,maxBuffer:16384});
  } finally { await rm(folder,{recursive:true,force:true}); }
}
const sha=bytes=>createHash('sha256').update(bytes).digest('hex');
const domain=Array.from({length:255},(_,i)=>i+1);
const weight=x=>x.toString(2).replaceAll('0','').length;
const ticket=rows=>rows.length?'KGS3FX1:'+Buffer.from(rows).toString('hex'):'KGS3UP1:seed';

// Group data columns by their parity signatures. Any pair of different
// missing inputs with the same output makes the erasure ambiguous.
function inspect(rows) {
  const columns=Array.from({length:8},(_,i)=>rows.reduce((v,r)=>v*2+((r>>i)&1),0));
  const ambiguous=domain.filter(m=>columns.reduce((v,c,i)=>m&(1<<i)?v^c:v,0)===0);
  const covered=domain.filter(m=>!ambiguous.some(v=>(v&m)===v));
  const min=Math.min(...ambiguous.map(weight));
  const failures=ambiguous.filter(v=>weight(v)===min);
  const missing=failures[0];
  const score=row=>failures.filter(v=>weight(v&row)%2).length;
  const best=domain.filter(row=>weight(missing&row)%2)
    .sort((a,b)=>score(b)-score(a)||weight(a)-weight(b)||a-b)[0];
  const mask=covered.reduce((n,m)=>n+(1n<<BigInt(m)),0n).toString(16).padStart(64,'0');
  return {mask,count:covered.length,missing,best};
}

function expected(build,rows,challenge) {
  assert.match(challenge,/^[0-9a-f]{32}$/);
  const prior=rows.slice(0,-1);
  const before=inspect(prior),after=inspect(rows);
  const {missing,best}=before;
  assert.equal(rows.at(-1),best);
  const previous=ticket(prior),current=ticket(rows);
  const data=(purpose,program)=>Buffer.from([probe,build,purpose,challenge,program].join('/'));
  const output=data('successor',current);
  const width=Math.ceil(output.length/8);
  const retained=Buffer.alloc(width*8);
  output.copy(retained);
  for(let i=0;i<8;i++) if(missing&(1<<i)) retained.fill(0,i*width,(i+1)*width);
  const trace=[previous,current,missing,retained.toString('hex'),
    [[previous,'insufficient',previous],[current,'invalid',previous],[current,'verified',current]],
    [[previous,'verified',previous]],data('rollback',previous).toString('hex'),output.toString('hex')];
  return {challenge,missing,before:before.mask,after:after.mask,result:sha(JSON.stringify(trace))};
}

function decode(value) {
  const bytes=Buffer.from(value,'base64url');
  assert.equal(value,bytes.toString('base64url'));
  return bytes;
}

async function read(path) {
  const handle=await open(path,'r');
  try {
    const info=await handle.stat();
    assert(info.isFile() && info.size>0 && info.size<=13*1024);
    const buffer=Buffer.alloc(info.size+1);
    assert.equal((await handle.read(buffer)).bytesRead,info.size);
    const fields=buffer.subarray(0,info.size).toString('latin1').split('.');
    assert.equal(fields.length,2);
    const [data,signature]=fields.map(decode);
    const body=JSON.parse(data.toString('utf8'));
    assert(Array.isArray(body) && body.length===10);
    const point=decode(body[3]),seq=body[4];
    assert(Number.isSafeInteger(seq) && seq>=1);
    await authenticate(point,signature,data);
    return {body,data,id:sha(point),digest:sha(data),seq};
  } finally { await handle.close(); }
}

export async function checkFeatureFiles(build,paths) {
  assert.match(build,/^[a-f0-9]{64}$/);
  assert(paths.length>=3 && paths.length<=10);
  const cards=[];
  for (const path of paths) cards.push(await read(path));
  const closed=cards.at(-1).body[5]==='withdraw';
  const n=cards.length-(closed?2:0);
  assert(n>=3 && n<=8 && cards[0].id!==cards[1].id);
  const challenges=new Set(),rows=[],coverage=[],programs=[];
  for (const [i,card] of cards.entries()) {
    const withdrawal=i>=n;
    const actor=withdrawal?i-n:i%2;
    assert.equal(card.id,cards[actor].id);
    let parent,kind,program;
    const reports=[];
    if (withdrawal) {
      const target=cards[n-1-((n-1-actor)%2)];
      assert.equal(card.seq,target.seq+1);
      parent=target.digest;
      kind='withdraw';
      program=target.body[7];
    } else {
      assert.equal(card.seq,cards[actor].seq+Math.floor(i/2));
      parent=i===0?null:cards[i-1].digest;
      kind=i===0?'proposal':i%2?'extension':'result';
      rows.push(inspect(rows).best);
      program=ticket(rows);
      programs.push(program);
      coverage.push(inspect(rows).count);
      const stages=i?[rows.slice(0,-1),rows]:[rows];
      for (const [k,stage] of stages.entries()) {
        const {challenge}=card.body[8][k];
        assert(!challenges.has(challenge));
        challenges.add(challenge);
        reports.push(expected(build,stage,challenge));
      }
    }
    const canonical=[tag,'new_feature',build,card.body[3],card.seq,kind,parent,program,reports,
      i===0?null:cards[0].digest];
    assert(card.data.equals(Buffer.from(JSON.stringify(canonical))),'signed result does not match a reconstructed transition');
  }
  return {role:'diagnostic_fallback',acceptance_eligible:false,release_proof:false,
    ownersVerified:false,devicesVerified:false,regionsVerified:false,remoteExecutionVerified:false,
    authorityGranted:false,build,signatures:cards.length,withdrawalsVerified:closed,programs,coverage,
    distinctChallenges:challenges.size,source:cards[0].id,peer:cards[1].id,letters:cards.map(c=>c.digest)};
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href===import.meta.url) {
  try { console.log(JSON.stringify(await checkFeatureFiles(process.argv[2],process.argv.slice(3)),null,2)); }
  catch (error) { console.error(error.message); process.exitCode=1; }
}
