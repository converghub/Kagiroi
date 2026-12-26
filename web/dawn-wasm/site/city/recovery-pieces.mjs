// The picture of a protected note: eight pieces of the text and the spares
// beside them. A piece that is gone leaves its place, so what is missing can
// be seen without counting. With `press`, every piece can be broken by hand.
export function pieceBoard(total,{missing=[],press}={}) {
  const board=document.createElement('div');
  board.className='rk-board';
  // Whole rows at either width: three of them in a narrow window.
  board.style.setProperty('--wide',String(Math.ceil(total/2)));
  board.style.setProperty('--narrow',String(Math.ceil(total/3)));
  board.setAttribute('role',press?'group':'img');
  const pieces=Array.from({length:total},(_,i)=>{
    const piece=document.createElement(press?'button':'span');
    piece.className=i<8?'rk-piece rk-text':'rk-piece';
    if(i===8) piece.classList.add('rk-first');
    if(press) {
      piece.type='button';
      piece.setAttribute('aria-label',i<8?'本文の片 '+(i+1):'予備の片 '+(i-7));
      piece.onclick=()=>press(i);
    }
    board.append(piece);
    return piece;
  });
  const show=lost=>{
    const gone=new Set(lost);
    pieces.forEach((piece,i)=>{
      piece.dataset.lost=String(gone.has(i));
      if(press) piece.setAttribute('aria-pressed',String(gone.has(i)));
    });
    board.setAttribute('aria-label',total+' 片のうち '+gone.size+' 片が欠けています');
  };
  show(missing);
  return {board,show};
}
