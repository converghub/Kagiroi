// Transfer references are not capabilities. Resolve each against the signed
// tape on the receiving device, never against a caller-supplied plan.
import { validPlan } from './updater-transfer.mjs';

const scope=new URL('../',import.meta.url).pathname;
export const updateKey='kagiroi.dawn.updater.v1:'+scope;
const build=scope.split('/').at(-2);
const stale='元の便りが撤回、更新、または削除されました。往来で最新の提案を確認してください。';
const id=value=>typeof value==='string' && /^[0-9a-f]{64}$/.test(value);

export function reference(offer) {
  if (offer?.retired) throw Error(stale);
  if (offer?.kind!=='offer' || !validPlan(offer.hint)) throw Error('更新器の提案がない便りです。');
  const {id,seq,digest,name}=offer;
  return Object.freeze({id,seq,digest,name});
}

export function resolveOffer(visits,ref,expected) {
  if (!ref || !id(ref.id) || !id(ref.digest) || !Number.isSafeInteger(ref.seq) ||
      typeof ref.name!=='string' || Object.keys(ref).length!==4) throw Error(stale);
  const offer=visits.find(e=>e.id===ref.id);
  if (!offer || offer.retired || offer.kind!=='offer' || offer.digest!==ref.digest || offer.name!==ref.name ||
      offer.seq!==ref.seq || !validPlan(offer.hint)) throw Error(stale);
  if (expected!==undefined && (!validPlan(expected) ||
      Object.entries(offer.hint).some(([key,value])=>expected[key]!==value))) throw Error(stale);
  return offer.hint;
}

export async function signedPlan(ref,expected) {
  const {openAtlas}=await import('./letters.mjs');
  const atlas=await openAtlas(build);
  return resolveOffer((await atlas.snapshot()).visits,ref,expected);
}

export function offeredVersion(version) {
  return version?.source==='peer' || version?.from!=null;
}

export async function verifySource(version) {
  if (!offeredVersion(version)) return;
  if (version.source!=='peer') throw Error(stale);
  await signedPlan(version.from,version.plan);
}

// Only the local owner can revoke a fully evaluated generation. Remember
// the closest externally proposed ancestor for credit on locally built forks.
export function sourceVersion(state) {
  if (!state) return null;
  return [state.active,state.previous,...state.ancestors.slice().reverse()].find(offeredVersion) ?? null;
}
