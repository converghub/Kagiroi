import {titleFor} from './documents.mjs';
import {MAX_NOTE_BYTES} from './workspace.mjs';

export const bytes = text=>new TextEncoder().encode(text).byteLength;
export function plainText(buffer) {
  if (buffer.byteLength > MAX_NOTE_BYTES)
    throw Error('読み込めるテキストは UTF-8 で 6,144 バイトまでです。');
  let text;
  try { text = new TextDecoder('utf-8',{fatal:true}).decode(buffer); }
  catch { throw Error('UTF-8 で保存されたテキストを選んでください。'); }
  if (text.includes('\0')) throw Error('バイナリを含むファイルは読み込めません。');
  return text.replace(/\r\n?/g,'\n');
}

// Fold only a search copy. Offsets sent to the textarea refer to the
// untouched UTF-16, including emoji, half-width kana and combining marks.
const fold = text => text.normalize('NFKC').toLowerCase()
  .replace(/[ァ-ヶ]/gu,c=>String.fromCharCode(c.charCodeAt(0)-96));
let graphemes;
function sourceRange(line, from, to) {
  graphemes ??= new Intl.Segmenter('ja',{granularity:'grapheme'});
  let position = 0, start = 0;
  for (const {segment,index} of graphemes.segment(line)) {
    if (position <= from) start = index;
    position += fold(segment).length;
    if (position >= to) return [start,index+segment.length];
  }
  return [0,line.length];
}
export function documentSearch(documents,scope,query) {
  const parts = fold(query).trim().split(/\s+/u).filter(Boolean);
  const results = [];
  for (const entry of documents) {
    if (entry.archived !== (scope === 'archive') || (scope === 'pinned' && !entry.pinned)) continue;
    const title = titleFor(entry), text = entry.current.note;
    const name = fold(title);
    const terms = parts.filter(part=>!name.includes(part));
    const body = fold(text);
    if (terms.some(part=>!body.includes(part))) continue;
    const pending = [];
    let offset = 0, hit;
    for (const line of text.split('\n')) {
      const lower = fold(line);
      const task = line.trimStart().startsWith('- [ ]');
      if (task && (scope !== 'pending' || terms.every(t=>lower.includes(t))))
        pending.push({line,range:[offset,offset+line.length]});
      if (!hit && parts.length) {
        const word = (terms.length ? terms : parts).find(t=>lower.includes(t));
        if (word) {
          const at = lower.indexOf(word);
          hit = {line,range:sourceRange(line,at,at+word.length).map(n=>offset+n)};
        }
      }
      offset += line.length+1;
    }
    if (scope === 'pending') {
      if (!pending.length) continue;
      hit = pending[0];
    }
    results.push({entry,title,pending,hit});
  }
  return results.sort((a,b)=>Number(b.entry.pinned)-Number(a.entry.pinned) ||
    b.entry.modified-a.entry.modified || b.entry.id-a.entry.id);
}
