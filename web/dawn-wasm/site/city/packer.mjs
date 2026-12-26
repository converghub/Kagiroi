// S3 rechecks the guest's generated Rust and byte equality of signed KEX.
// Here we can independently recount every descriptor in the projection.
import { proofChecks } from './morning-model.mjs';
import { paperElements } from './morning-view.mjs';

const {evidenceHash,consistent,whole,sha256String,sameValue}=proofChecks;
const {part,group,button,band,disclosure,line}=paperElements;
const encoders=['encode_segment_desc','encode_header','encode_hash_desc'];
const labels=['セグメント記述子','ヘッダー','ハッシュ記述子'];
const seconds=ns=>(ns/1e9).toFixed(1)+' 秒';

function count(products,depth) {
  const records=products.length,segments=products.reduce((sum,p)=>sum+p[1],0);
  const numbers=[segments,records,records], lengths=[40*segments,104*records,12*records];
  const sum=a=>a.reduce((n,v)=>n+v,0);
  return [sum(numbers.slice(depth)),sum(lengths.slice(depth)),sum(lengths)];
}

export async function checkPacker(envelope) {
  consistent(typeof envelope.content==='string' && envelope.content.length<=100000 &&
    await evidenceHash(envelope.content)===envelope.digest);
  const data=JSON.parse(envelope.content);
  const {stages,elapsed,queued,boots}=data;
  consistent(data.schema==='kagiroi.dawn.packer.v1' && data.role==='diagnostic_fallback'
    && data.acceptance_eligible===false && data.release_proof===false && data.direct_merge===false
    && typeof data.commit==='string' && /^[a-f0-9]{40}$/.test(data.commit)
    && [data.lineage,data.trial].every(sha256String) && whole(elapsed,1) && whole(queued,0,elapsed-1)
    && Array.isArray(stages) && whole(stages.length,3,4) && data.tasks===stages.length
    // Each rebuild adds two parent health boots and two lineage boots.
    && data.challenges===stages.length && boots===stages.length+4*(stages.length-1));
  const seen=new Set(),sources=new Set(),inventions=[];
  for (const [index,s] of stages.entries()) {
    const prev=stages[index-1], replay=index===stages.length-1, depth=index+Number(!replay);
    consistent(s.replay===replay && s.change===encoders[depth-1] && !seen.has(s.boot)
      && [s.encoder,s.before,s.previous,s.tree,s.boot,s.capture,s.image,s.kernel,s.program].every(sha256String)
      && typeof s.diff==='string' && s.diff.length<=12000 && await evidenceHash(s.diff)===s.diffHash
      && Array.isArray(s.products) && s.products.length===18);
    seen.add(s.boot);
    const names=new Set();
    for(const [name,n,elf,signed] of s.products) {
      consistent(typeof name==='string' && /^[a-z0-9_]+\.kex$/.test(name) && !names.has(name) &&
        whole(n,1,65535) && sha256String(elf) && sha256String(signed));
      names.add(name);
    }
    consistent(sameValue(s.totals,[0,depth-1,depth].map(d=>count(s.products,d))));
    if(prev) {
      consistent(s.previous===prev.tree && s.before===prev.encoder &&
        sameValue(s.products.map(p=>p.slice(0,2)),prev.products.map(p=>p.slice(0,2))) &&
        ['tree','encoder','kernel','image','program'].every(k=>(s[k]===prev[k])===replay));
    }
    if(replay) {
      consistent(!s.diff && sameValue(s.products,prev.products) && sameValue(s.totals,prev.totals));
    } else {
      consistent(s.tree!==s.previous && !sources.has(s.tree) && s.encoder!==s.before
        && s.diff.startsWith('--- a/xtask/src/cmd/kex/encoding.rs\n+++ b/xtask/src/cmd/kex/encoding.rs\n')
        && s.diff.includes('+fn '+s.change+'(') && s.diff.includes('+    let mut bytes = [0u8;'));
      sources.add(s.tree);
      inventions.unshift({kind:'packer',id:s.tree,generation:depth,index});
    }
  }
  return {data,inventions,id:envelope.digest};
}

function renovation(data,depth) {
  const steps=data.stages.slice(0,-1);
  const graph=group('workshop');
  const original=steps[0].totals[0];
  const series=[original,...steps.map(s=>s.totals[2])];
  graph.append(part('h3','一時バッファの確保容量'));
  for (const [i,[count,bytes]] of series.entries()) {
    const bar=part('i');
    bar.style.width=bytes/original[1]*100+'%';
    const row=group('journey',part('span',i?'第'+i+'世代':'初期版'),group('rail',bar),
      part('b',bytes.toLocaleString('ja-JP')+' B'),part('small',count+' 個'));
    if (i===depth) row.dataset.chosen='true';
    graph.append(row);
  }
  graph.append(part('p','18本の KEX に書き出す記述子の合計は各回 '+original[2].toLocaleString('ja-JP')+
    ' B。グラフはその符号化用に確保した一時 Vec の合計です。ビルド全体の速度や最大メモリは比較していません。','hint'));
  return graph;
}

function buildStep(record,index,land) {
  const {stages}=record.data;
  const s=stages[index],latest=stages.at(-1);
  const depth=index+Number(!s.replay);
  const change=s.replay?stages[index-1]:s;
  const [old,before,after]=s.totals;
  const panel=group('focus');
  panel.append(group('kicker',part('span',s.replay?'再現試験':'第'+depth+'世代'),part('span',s.change)),
    part('h2',s.replay?'同じソースから再び構築':labels[index]+'を固定長に'),
    part('p',s.replay?'新しい起動でソースを引き継いで構築し、直前の実行ファイル、カーネル、起動イメージと全18本の KEX が一致しました。':
      'ゲストがソースからフィールドの幅と順序を読み、必要な長さの配列に直接書く Rust コードを生成しました。'),
    renovation(record.data,depth),
    line('確保した個数　初期 ／ 前 ／ 新',[old,before,after].map(v=>v[0]).join(' ／ ')),
    line('各入力で比較した実装','初期版・前の版・変更版'),
    line('署名後の全バイトと識別子','18 本一致'),
    part('p','各回で同じ ELF を3つの実装に渡し、出力が一致したものを使います。ソース変更で入力の ELF 自体が変わるため、異なる世代の KEX が同じかは最終の再現試験で判定します。','hint'),
    group('links',button('組立工房へ飛ぶ',()=>land(s.tree),'accent')),
    disclosure('実ゲストが書いた Rust の差分',part('pre',change.diff,'code'),
      part('small','符号化ソースの SHA-256 ・ 変更前／変更後'),part('code',change.before),part('code',change.encoder)));
  const products=disclosure('18本の入力と署名済み出力');
  for (const [name,n,elf,signed] of s.products) {
    products.append(disclosure(name+'　'+n+' セグメント',line('記述子の長さ',n*40+104+12+' B'),
      part('small','入力 ELF'),part('code',elf),part('small','署名済み KEX'),part('code',signed)));
  }
  panel.append(products,disclosure('ビルドと再検証の記録',
    line('ゲストの起動',record.data.boots+' 回'),line('ビルドの依頼',record.data.tasks+' 回'),
    line('全体の経過時間',seconds(record.data.elapsed)),line('うち実行枠の待ち時間',seconds(record.data.queued)),
    ...[['元のコミット',record.data.commit],['生成ソースのツリー',s.tree],['梱包プログラム',s.program],
      ['起動時の観測',s.capture],['カーネルの ELF',s.kernel],['起動イメージ',s.image],
      ['最終再現の起動イメージ',latest.image],['継承の記録',record.data.lineage]].flatMap(([name,hash])=>[part('small',name),part('code',hash)]),
    part('p','試験を行ったチェックアウトで原本を照合します。手順は Web Dawn README にあります。'),
    part('pre','python3 -I -S -B scripts/kagiroi_guest_updater_trial.py verify --objective packer --artifact-dir <試験フォルダ>','code')));
  return panel;
}

export function showPacker(container,record,{index,back,close,land}) {
  const {stages}=record.data;
  const shell=group('paper');
  const latest=stages.at(-1).totals;
  const rail=part('nav',undefined,'log'),focus=group('study');
  rail.setAttribute('aria-label','ビルド履歴');
  function select(i) {
    for (const item of rail.children) item.setAttribute('aria-current',String(Number(item.dataset.step)===i));
    focus.replaceChildren(buildStep(record,i,land));
  }
  for (const [i,row] of stages.entries()) {
    const b=button('',()=>{select(i);focus.scrollIntoView({block:'start'});},'event');
    b.dataset.step=i;
    b.append(part('small','構築 '+(i+1)+' ／ '+stages.length),part('strong',row.replay?'最終再現':labels[i]),
      part('span',row.replay?'一致を確認':row.totals[1][1]+' → '+row.totals[2][1]+' B'));
    rail.append(b);
  }
  shell.append(group('tools',button('朝報に戻る',back)),
    group('intro',part('small','AArch64　／　OS の自己ビルド ・ ゲストで残した記録'),
      part('h1','一時バッファを'+latest[0][0]+'個から'+latest[2][0]+'個に。'),
      part('p','OS が自分を組み立てる道具を'+(stages.length-1)+'回書き換え、最後に同じものを作り直しました。')),
    group('body',group('list',part('h3','ビルド履歴'),rail),focus),
    group('footer',part('span','ローカル開発診断　／　リリース判定の対象外'),part('span','記録 '+record.id.slice(0,14))));
  container.replaceChildren(band('組立工房',close),shell);
  select(index??stages.length-2);
}
