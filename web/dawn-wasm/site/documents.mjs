// The active row stays readable by the original Dawn editor. Keep the
// other documents in a second record, moved atomically under the same
// StorageOS lease. Neither the exported note nor a resident receives it.
import {initial, validate} from './workspace.mjs';

export const maxDocuments = 64;
export const shelfKey = 'documents.v1';
const valid = (condition, message = '書類の記録が壊れています。変更を中止しました。') => {
  if (!condition) throw Error(message);
};
const natural = value => Number.isSafeInteger(value) && value >= 0;
const fresh = (id, modified=0) => ({
  id, title:'', modified, pinned:false, archived:false, caret:0,
});
export function titleFor(entry) {
  return entry.title || entry.current.note.split('\n').find(s=>s.trim())?.trim().slice(0,80).toWellFormed()
    || '無題のメモ ' + entry.id;
}
function title(value) {
  valid(typeof value === 'string' && value.length <= 80 && !/\p{Cc}/u.test(value) && value.isWellFormed(),
    '名前は改行や制御文字を使わず、80文字以内にしてください。');
  return value.trim();
}
function textPair(row) {
  return { current:validate(row.current), previous:row.previous === null ? null : validate(row.previous) };
}
function parse(row) {
  valid(natural(row.id) && row.id > 0 && typeof row.archived === 'boolean' &&
    typeof row.pinned === 'boolean' && natural(row.modified) && row.modified <= 8640000000000000);
  const {current,previous} = textPair(row);
  valid(natural(row.caret) && row.caret <= current.note.length);
  return {id:row.id, title:title(row.title), modified:row.modified, pinned:row.pinned,
    archived:row.archived, caret:row.caret, current, previous};
}

export function openShelf(row, catalog) {
  const active = row === undefined ? {revision:0,current:initial(),previous:null} : row;
  valid(natural(active?.revision),'保存世代が不正です。');
  const {revision} = active;
  if (catalog === undefined)
    return {revision, documents:[parse({...fresh(1),...textPair(active)})]};
  valid(row !== undefined && catalog?.schema === 1 && natural(catalog.revision) &&
    catalog.revision <= revision && Array.isArray(catalog.others) && catalog.others.length < maxDocuments);
  const head = parse({...catalog.head,...textPair(active),
    // A v1 editor may have advanced this row without writing the catalog.
    ...(catalog.revision < revision && {caret:0, modified:0})});
  valid(!head.archived);
  const documents = [head,...catalog.others.map(parse)];
  const ids = new Set(documents.map(d=>d.id));
  valid(ids.size === documents.length && Math.max(...ids) === ids.size);
  return {revision,documents};
}
export function packShelf({revision,documents:[{current,previous,...head},...others]}) {
  return {active:{revision,current,previous},catalog:{schema:1,revision,head,others}};
}

export function brief({revision,documents:[head]}) {
  return {revision, state:head.current, canRestore:head.previous !== null,
    document:{id:head.id, name:titleFor(head), caret:head.caret}};
}
export function sameState(a,b) {
  return JSON.stringify(validate(a)) === JSON.stringify(validate(b));
}

// Switches are explicitly labelled "保存して開く" when the editor is
// dirty. Pin, archive and rename never commit the text under the cursor.
export function changeShelf(shelf, request, now) {
  const {revision} = shelf;
  valid(revision === request.revision && revision < Number.MAX_SAFE_INTEGER,
    '保存世代が変わりました。開き直してください。');
  const documents = shelf.documents.map(d=>({...d}));
  const head = documents[0];
  const {op,action,state} = request;
  function save(next) {
    head.previous = head.current;
    head.current = validate(next);
    head.modified = now;
    head.caret = 0;
  }
  if (op === 'save') save(state);
  else if (op === 'restore') {
    valid(head.previous !== null,'以前の保存版がありません。');
    save(head.previous);
  } else {
    valid(op === 'documents' && action?.from === head.id, '編集中の書類が変わりました。開き直してください。');
    const target = documents.find(d=>d.id === action.id);
    const switching = ['create','switch'].includes(action.kind);
    if (switching) {
      if (action.save === true) save(state);
      else valid(action.save === false && sameState(head.current,state),'未保存の変更があります。先に保存してください。');
      valid(natural(action.caret) && action.caret <= head.current.note.length);
      head.caret = action.caret;
    }
    switch (action.kind) {
      case 'create': {
        valid(documents.length < maxDocuments,'書類は保管分を含めて64件までです。');
        const current = validate({...initial(),side:head.current.side,light:head.current.light});
        documents.unshift({...fresh(documents.length+1,now), title:title(action.title),current,previous:null});
        break;
      }
      case 'protect-restore': {
        valid(documents.length < maxDocuments,'退避用の空きがありません。メモを書き出して確認してください。');
        valid(head.previous !== null,'以前の保存版がありません。');
        const copy = validate(state);
        valid(natural(action.caret) && action.caret <= copy.note.length);
        documents.splice(1,0,{...fresh(documents.length+1,now), title:'退避した下書き ' + (documents.length+1),
          current:copy, previous:null, caret:action.caret});
        save(head.previous);
        break;
      }
      case 'switch':
        valid(target && !target.archived && target !== head);
        documents.splice(documents.indexOf(target),1);
        documents.unshift(target);
        break;
      case 'rename':
        valid(target && !target.archived);
        target.title = title(action.title);
        break;
      case 'pin':
        valid(target && !target.archived && typeof action.value === 'boolean');
        target.pinned = action.value;
        break;
      case 'archive':
        valid(target && target !== head && typeof action.value === 'boolean',
          '開いている書類は保管に移せません。別の書類を開いてください。');
        target.archived = action.value;
        break;
      default: throw Error('未知の書類操作です。');
    }
  }
  if (op === 'save' && request.caret !== undefined) {
    valid(natural(request.caret) && request.caret <= head.current.note.length);
    head.caret = request.caret;
  }
  return {revision:revision+1,documents};
}

export function confirmsChange(expected, reply) {
  try {
    const {active,catalog} = packShelf(reply.shelf);
    const actual = openShelf(active,catalog);
    const clean = shelf=>shelf.documents.map(d=>({...parse(d), modified:0}));
    return actual.revision === expected.next.revision &&
      JSON.stringify(clean(actual)) === JSON.stringify(clean(expected.next)) &&
      reply.entry.id === actual.documents[0].id &&
      reply.canRestore === (actual.documents[0].previous !== null) &&
      sameState(reply.state,expected.editor);
  } catch { return false; }
}
