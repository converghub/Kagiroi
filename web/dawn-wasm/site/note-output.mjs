// Freeze the text and its UTF-16 selection before a compiler or a foreign
// program starts. The application receives only input, never this ticket.
import {MAX_NOTE_BYTES} from './workspace.mjs';
import {bytes} from './document-search.mjs';

function valid(s) { return typeof s==='string' && s.isWellFormed() && !s.includes('\0'); }
export function capture({id,edit,text,start,end}) {
  const slice=text.slice(start,end);
  if (id===undefined || !Number.isInteger(edit) || !Number.isInteger(start) || !Number.isInteger(end) ||
      start<0 || end<start || end>text.length || !valid(text) || !valid(slice) || !valid(text.slice(0,start)))
    throw Error('文字の途中を避けて、もう一度選択してください。');
  return Object.freeze({id,edit,text,start,end,selected:start<end,input:start<end?slice:text});
}
export function changes(ticket,current,output,replace=false) {
  if (!ticket || ticket.id!==current.id || ticket.edit!==current.edit || ticket.text!==current.text)
    throw Error('元のメモが変わりました。現在の内容でやり直してください。');
  if (!valid(output) || !output) throw Error('テキストの出力だけ反映できます。');
  if (replace && !ticket.selected) throw Error('置き換える範囲が選ばれていません。');
  const {text}=ticket;
  const start=replace?ticket.start:text.length, end=replace?ticket.end:text.length;
  const insert=(!replace && text && !text.endsWith('\n')?'\n':'')+output.replace(/\r\n?/g,'\n');
  const next=text.slice(0,start)+insert+text.slice(end);
  if (bytes(next)>MAX_NOTE_BYTES)
    throw Error('メモが UTF-8 で 6,144 バイトを超えます。結果はこの画面でコピーできます。');
  return {start,end,insert,next};
}
