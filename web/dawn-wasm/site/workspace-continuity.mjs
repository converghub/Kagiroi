// The persistent workspace is a projection of the services, never an image
// of a worker. Writer leases, tickets, modules and pending saves do not move.
import {continuityStore,recoveryGroup} from './continuity.mjs';
import {brief,changeShelf,openShelf,packShelf,shelfKey} from './documents.mjs';
import {validate} from './workspace.mjs';

const natural = v => Number.isSafeInteger(v) && v >= 0;
const exact = (value,n) => value && !Array.isArray(value) && Object.keys(value).length === n;
export const workspaceGroup = recoveryGroup('workspace',[
  {id:'storage',version:'1',validate:s=>Boolean(exact(s,2) && natural(s.id) && s.id && natural(s.revision))},
  {id:'display',version:'1',validate:s=>JSON.stringify(validate(s)) === JSON.stringify(s)},
  {id:'editor',version:'1',validate:s=>Boolean(exact(s,3) && natural(s.start) && natural(s.end) &&
    s.start <= s.end && ['forward','backward','none'].includes(s.direction))},
],({editor,display})=>editor.end <= display.note.length);

const keys = ['active',shelfKey];
function checkBase(shelf,{id,revision}) {
  if (id !== shelf.documents[0].id || revision !== shelf.revision)
    throw Error('復旧記録と書類の保存版が一致しません。');
}

function readShelf(db) {
  return new Promise((resolve,reject)=>{
    const tx = db.transaction('workspace','readonly');
    const store = tx.objectStore('workspace');
    const reads = keys.map(k=>store.get(k));
    tx.oncomplete = () => resolve(reads.map(r=>r.result));
    tx.onabort = () => reject(tx.error || Error('書類を開けません。'));
  }).then(values=>openShelf(...values));
}

// Calls are serialized by StorageOS, within one writer lease. A reader
// cannot even see an unsaved cut. A corrupt cut never replaces a saved row.
export function workspaceSession(db,writer,writerId,resume) {
  const journal = continuityStore(db,'workspace',workspaceGroup,writerId);
  let head;
  return async function access(request) {
    const {op,revision,action} = request;
    if (op === 'list-documents') return {shelf:await readShelf(db)};
    if (op === 'open') {
      head = undefined;
      if (writer) {
        try {
          const current = await journal.read(keys);
          // Another tab can commit a draft without advancing the saved
          // revision while our old worker is dead. Never overwrite its cut.
          if (resume && current.fingerprint !== resume.initialHead && current.source !== writerId)
            throw Error('別のタブで下書きが更新されました。');
          const shelf = openShelf(...current.related);
          if (current.states) checkBase(shelf,current.states.storage);
          head = current;
          const cut = current.states;
          return {...brief(shelf),fingerprint:current.fingerprint,draft:cut && {state:cut.display,selection:cut.editor,sequence:current.sequence}};
        } catch {
          return {...brief(await readShelf(db)),blocked:true};
        }
      }
      return brief(await readShelf(db));
    }
    if (!writer || !head) throw Error('このタブから復旧記録を更新できません。');
    if (op === 'checkpoint' || op === 'discard-draft') {
      const storage = {id:request.documentId,revision};
      const next = op === 'checkpoint'
        ? {storage,display:validate(request.state),editor:request.selection} : null;
      head = await journal.commit(head,next,keys,(_,values)=>checkBase(openShelf(...values),storage));
      return {sequence:head.sequence};
    }
    // A rename or pin advances the catalog while preserving the same draft.
    // Save, restore and switching documents replace it with a tombstone.
    const retain = head.states && op === 'documents' && ['rename','pin','archive'].includes(action?.kind);
    const next = retain ? {...head.states,storage:{id:action.from,revision:revision+1}} : null;
    head = await journal.commit(head,next,keys,(store,values)=>{
      const original = openShelf(...values);
      if (head.states) checkBase(original,head.states.storage);
      const shelf = changeShelf(original,request,Date.now());
      const packed = packShelf(shelf);
      store.put(packed.active,'active');
      store.put(packed.catalog,shelfKey);
      return op === 'documents' ? {...brief(shelf),shelf} : brief(shelf);
    });
    return head.related;
  };
}
