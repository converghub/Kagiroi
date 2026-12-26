import {windowTitle} from './dawn-parts.mjs';
import {documentSearch} from './document-search.mjs';
import {maxDocuments} from './documents.mjs';

function node(tag,text,cls) {
  const n = document.createElement(tag);
  if (text) n.textContent = text;
  if (cls) n.className = cls;
  return n;
}
function button(label,fn,cls) {
  const b = node('button',label,cls);
  b.type = 'button';
  b.onclick = fn;
  return b;
}
function sheet(title,id) {
  const dialog = node('dialog',null,'dawn-window');
  dialog.id = id;
  dialog.setAttribute('aria-label',title);
  dialog.append(windowTitle(title,()=>dialog.close()));
  document.body.append(dialog);
  return dialog;
}
function protect(op) {
  const restore = op === 'restore';
  const dialog = sheet('未保存の変更があります','protect-note');
  dialog.append(node('p',restore ?
    'いまの下書きを別の書類に残し、このメモを前の保存版に戻します。' :
    'いまの変更を保存してから、新しい書類に読み込みます。'));
  const actions = node('div',null,'toolbar');
  const stop = button('取り消す',()=>dialog.close());
  actions.append(stop,button(restore ? '下書きを残して復元' : '保存して読み込む',
    ()=>dialog.close('yes'),'dawn-primary'));
  dialog.append(actions);
  return new Promise(resolve=>{
    dialog.onclose = ()=>{ dialog.remove(); resolve(dialog.returnValue === 'yes'); };
    dialog.showModal();
    stop.focus();
  });
}

export function documentWindow({note,status,change}) {
  function open(shelf,{writable,dirty}) {
    const dialog = sheet('書類','documents');
    const search = node('input');
    search.type = 'search';
    search.placeholder = '名前や本文を検索';
    search.autocomplete = 'off';
    search.maxLength = 120;
    search.id = 'document-search';
    search.setAttribute('aria-label',search.placeholder);
    const filter = node('select');
    filter.setAttribute('aria-label','書類を絞り込む');
    for (const [value,name] of [['all','すべて'],['pinned','ピン留め'],['pending','未完了'],['archive','保管中']])
      filter.add(new Option(name,value));
    const add = button(dirty ? '保存して新規作成' : '新規作成',()=>apply({kind:'create',title:''}));
    add.id = 'document-new';
    const tools = node('div',null,'row');
    tools.append(search,filter,add);
    const content = node('div',null,'document-content');
    const list = node('div',null,'document-list');
    list.setAttribute('aria-label','検索結果');
    list.setAttribute('role','group');
    const peek = node('section',null,'document-preview');
    peek.setAttribute('aria-label','書類の内容');
    content.append(list,peek);
    const notice = node('div',null,'dawn-status');
    notice.setAttribute('role','status');
    dialog.append(tools,content,notice);
    let focused, matches, waiting = false, current = shelf.documents[0];
    const close = dialog.querySelector('.window-close');
    dialog.oncancel = e=>{ if (waiting) e.preventDefault(); };
    dialog.onclose = ()=>dialog.remove();
    const leave = ()=>{ if (!waiting) dialog.close(); };
    const onRoute = ()=>{ if (location.hash !== '#notes') leave(); };
    window.addEventListener('hashchange',onRoute);
    dialog.addEventListener('close',()=>window.removeEventListener('hashchange',onRoute),{once:true});

    function locate(range) {
      dialog.close();
      note.focus();
      if (range) {
        note.setSelectionRange(...range);
        // Center wrapped lines as well as explicit newlines.
        const direction = range[1] < note.value.length/2 ? 'forward' : 'backward';
        note.setSelectionRange(...range,direction);
      }
    }
    async function apply(action,range) {
      if (waiting || !writable) return;
      waiting = true;
      dialog.setAttribute('aria-busy','true');
      tools.inert = content.inert = close.disabled = true;
      notice.textContent = '書類を更新しています…';
      const next = await change(shelf,{from:current.id,save:dirty,caret:note.selectionStart,...action});
      waiting = false;
      tools.inert = content.inert = close.disabled = false;
      dialog.removeAttribute('aria-busy');
      if (!next) {
        notice.dataset.issue = 'true';
        notice.textContent = status.textContent;
        return;
      }
      shelf = next;
      current = shelf.documents[0];
      if (['create','switch'].includes(action.kind)) {
        locate(range || [current.caret,current.caret]);
      } else {
        refresh(action.id);
        search.focus();
      }
    }
    const go = (match,range=match?.hit?.range)=>{
      if (!waiting && match && !match.entry.archived) {
        if (match.entry.id === current.id) locate(range);
        else if (writable) void apply({kind:'switch',id:match.entry.id},range);
      }
    };
    function preview(index) {
      focused = index;
      Array.from(list.children).forEach((b,i)=>b.setAttribute('aria-pressed',String(i===index)));
      peek.replaceChildren();
      if (index < 0) {
        peek.append(node('p','一致する書類がありません。','document-empty'));
        return;
      }
      const match = matches[index];
      const {entry,title,hit,pending} = match;
      const {id,pinned,archived} = entry;
      const active = id === current.id;
      const header = node('div',null,'row');
      const h = node('h3',title);
      h.dir = 'auto';
      header.append(h);
      if (!archived && (writable || active)) {
        const open = button(active ? '編集に戻る' : dirty ? '保存して開く' : '開く',()=>go(match),'dawn-primary');
        open.id = 'document-open';
        header.append(open);
      }
      const text = node('div',null,'document-paper');
      const body = entry.current.note;
      text.dir = 'auto';
      if (hit) {
        const [start,end] = hit.range;
        const mark = node('mark',body.slice(start,end));
        text.append(body.slice(0,start),mark,body.slice(end));
      } else {
        text.textContent = body || 'まだ本文がありません。';
      }
      const details = node('small',[active && (dirty ? '編集中・未保存' : '開いています'),
        entry.modified && new Date(entry.modified).toLocaleString('ja-JP',{dateStyle:'medium',timeStyle:'short'}),
        pending.length && ('未完了 ' + pending.length + ' 件'), entry.current.task && 'パネルあり'
      ].filter(Boolean).join('　'));
      peek.append(header,details,text);
      if (hit) {
        const mark = text.querySelector('mark');
        text.scrollTop = mark.getBoundingClientRect().top - text.getBoundingClientRect().top - text.clientHeight/3;
      }
      if (filter.value === 'pending') {
        const tasks = node('div',null,'document-tasks');
        for (const item of pending) {
          const b = button(item.line.trim().slice(5).trim() || '未完了の行',()=>go(match,item.range));
          b.disabled = !writable && !active;
          tasks.append(b);
        }
        peek.append(tasks);
      }
      if (!writable) return;
      const edit = node('div',null,'toolbar');
      if (!archived) {
        edit.append(button(pinned ? 'ピンを外す' : 'ピン留め',()=>apply({kind:'pin',id,value:!pinned})),
          button('名前を変更',()=>{
            const name = node('input');
            name.type = 'text';
            name.id = 'document-title';
            name.setAttribute('aria-label','書類の名前');
            name.value = entry.title || title;
            name.placeholder = '空欄で先頭の行を使用';
            name.maxLength = 80;
            const save = button('決定',()=>apply({kind:'rename',id,title:name.value}));
            name.onkeydown = event=>{
              if (event.isComposing) return;
              if (event.key === 'Enter') save.click();
              if (event.key === 'Escape') { event.preventDefault(); preview(index); }
            };
            edit.replaceChildren(name,save,button('取消',()=>preview(index)));
            name.focus(); name.select();
          }));
      }
      if (!active)
        edit.append(button(archived ? '一覧に戻す' : '保管する',()=>apply({kind:'archive',id,value:!archived})));
      peek.append(edit);
    }

    function refresh(selected) {
      const documents = shelf.documents.slice();
      const here = {...current,current:{...current.current,note:note.value}};
      documents[0] = here;
      matches = documentSearch(documents,filter.value,search.value);
      add.disabled = !writable || documents.length >= maxDocuments;
      list.replaceChildren();
      for (const [index,match] of matches.entries()) {
        const {entry,title,hit} = match;
        const b = button('',()=>preview(index));
        b.dataset.document = entry.id;
        b.dataset.active = String(entry === here);
        b.ondblclick = ()=>go(match);
        b.onkeydown = event=>{
          if (event.key === 'Enter') { event.preventDefault(); go(match); }
        };
        const label = node('span',title);
        label.dir = 'auto';
        const summary = hit?.line || entry.current.note.trim().split('\n').find(t=>t && t.trim()!==title);
        b.append(label,node('small',[entry.pinned && 'ピン留め',entry === here && '編集中',
          summary?.trim() || (!entry.current.note && '空のメモ')].filter(Boolean).join(' • ') || 'メモ ' + entry.id));
        list.append(b);
      }
      const defaultIndex = matches.findIndex(m=>m.entry.id === selected);
      preview(matches.length ? Math.max(0,defaultIndex) : -1);
      list.children[focused]?.scrollIntoView({block:'nearest'});
      notice.dataset.issue = 'false';
      notice.textContent = matches.length + ' 件　この端末の書類 ' + documents.length + ' / ' + maxDocuments +
        (writable ? dirty ? '　開くときに今のメモを保存します' : '　↑ ↓ で選択　Enter で開く' : '　読み取り専用');
    }
    search.oninput = filter.onchange = ()=>refresh();
    dialog.onkeydown = event=>{
      if (event.isComposing || waiting || !matches.length || (event.target !== search && !list.contains(event.target))) return;
      if (event.target === search && event.key === 'Enter') go(matches[focused]);
      if (!['ArrowUp','ArrowDown'].includes(event.key)) return;
      event.preventDefault();
      preview(Math.min(matches.length-1,Math.max(0,focused+(event.key === 'ArrowDown'?1:-1))));
      if (event.target !== search) list.children[focused].focus();
      list.children[focused].scrollIntoView({block:'nearest'});
    };
    dialog.showModal();
    refresh(current.id);
    search.focus();
  }
  return {open,protect};
}
