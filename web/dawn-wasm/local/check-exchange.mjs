// Read six saved city letters offline. No atlas, browser profile or private key is read.
import { bindLetterBundle, bounded } from './letter-bundle.mjs';
import { pathToFileURL } from 'node:url';
import { checkBuild, compareLineage, readToken, requireCard, urlLimit, verifyLetter } from '../site/city/letters-wire.mjs';

export async function checkExchange(build, inputs, directory) {
  checkBuild(build);
  requireCard(inputs.length===6,'元の提案、後継の提案、再現報告と、同じ順の撤回が必要です。');
  const {displaySHA256}=await bindLetterBundle(build,directory);
  const cards=await Promise.all(inputs.map(input=>verifyLetter(readToken(input),build)));
  const [source,child,receipt]=cards;
  requireCard(source.kind==='offer' && !source.origin && child.kind==='offer' && child.origin &&
    receipt.kind==='receipt' && receipt.parent===child.digest && receipt.plan===child.plan,
    '提案と再現報告の対応が違います。');
  const live=cards.slice(0,3);
  requireCard(new Set(live.map(c=>c.id)).size===3 && new Set(live.map(c=>c.trial.run)).size===3 &&
    live.every(c=>c.trial.samples===132),'異なる3つの署名鍵と各132操作の別々の測定が必要です。');
  for (const [i,card] of live.entries()) {
    const end=cards[i+3];
    requireCard(end.kind==='withdraw' && end.parent===card.digest && end.id===card.id && end.seq===card.seq+1,
      '撤回の対象か署名した街、履歴の順序が違います。');
  }
  const {parentWidth,childWidth}=await compareLineage(child,inputs[0],build);
  return {
    role:'diagnostic_fallback',acceptance_eligible:false,release_proof:false,
    build,displaySHA256,signatures:6,ownersVerified:false,regionsVerified:false,remoteTimingsVerified:false,
    parent:child.origin.parent,child:child.origin.child,parentWidth,childWidth,
    records:live.map(({id,kind,digest,trial},i)=>({id,kind,digest,trial,withdrawnBy:cards[i+3].digest}))
  };
}

async function readLetter(path) {
  return new TextDecoder('utf-8',{fatal:true}).decode(await bounded(path,urlLimit));
}

if (process.argv[1] && import.meta.url===pathToFileURL(process.argv[1]).href) {
  const [build,...files]=process.argv.slice(2);
  try {
    requireCard(files.length===6,'使い方　node check-exchange.mjs 配布世代 A B C A撤回 B撤回 C撤回');
    checkBuild(build);
    console.log(JSON.stringify(await checkExchange(build,await Promise.all(files.map(readLetter))),null,2));
  } catch (error) {
    console.error(error.message);
    process.exitCode=1;
  }
}
