// Aggregate counters, never text, file names, peers, socket payloads or secrets.
// These are browser observations of completed operations, not guest KLog2.
export function activity() {
  const counts=Array(28).fill(0);
  const rises = [];
  let kernel, sender=0, responses=0, faultCount=0;
  const ping = district => { counts[district]++; };
  const write = (event,ms) => {
    rises.push({event,ms});
    if (rises.length>32) rises.shift();
  };
  return {
    counts, rises, ping,
    start(token) { kernel=token; ping(0); },
    service(name) {
      const i = { storage:3, 'display.core':2, 'wayland.session':2, network:4, diagnostics:5 }[name];
      ping(1);
      if (i !== undefined) ping(i);
    },
    event(op,error) {
      ping(error?5:['save','restore'].includes(op)?3:2);
      if (error) faultCount++;
    },
    frame() { ping(2); },
    network() { sender++; ping(4); },
    received() { responses++; ping(4); },
    input(ms) { write('note',ms); },
    snapshot() { return { boot:kernel, counts:[...counts], sent:sender, replies:responses, errors:faultCount }; }
  };
}

export function shiftMonitor(element) {
  let state=null;
  function render() {
    if (!state) return;
    const { received,acknowledged,duplicates,peak,malformed,phase,pending }=state;
    Object.assign(element.dataset,{ received,acknowledged,duplicates,peak,malformed,phase,pending });
    const label = {
      armed:'日本語を変換すると、新旧の描画を照合します',
      switched:'切替済み。変換を続けると、故障時の復帰を試します',
      recovered:'故障版を検出し、正常版に戻りました',
      fallback:'描画エラーのため初期版に戻りました',
      rejected:'候補を見送りました',
      stopped:'試験を終了しました'
    }[phase];
    element.textContent = label + '　入力 '+acknowledged+'/'+received+' ・ 照合待ち '+pending+
      ' ・ 不一致 '+malformed+' ・ 重複 '+duplicates+' ・ 切替時の最長 '+peak.toFixed(2)+' ms';
    element.hidden=false;
  }
  return {
    arm() {
      state={received:0,acknowledged:0,duplicates:0,malformed:0,peak:0,pending:0,phase:'armed',last:0};
      render();
    },
    stop() { if (state) { state.phase='stopped'; render(); state=null; } },
    issue() {
      if (!state) return;
      state.pending++;
      state.received++;
      render();
      return { owner:state,id:state.received };
    },
    ack(ticket,reply,elapsed,expected) {
      if (!ticket || ticket.owner!==state) return;
      if (ticket.consumed) {
        state.duplicates++;
        render();
        return;
      }
      ticket.consumed=true;
      state.pending--;
      if (reply?.sequence !== ticket.id || reply?.state?.note !== expected) state.malformed++;
      else if (ticket.id<=state.last) state.duplicates++;
      else {
        state.acknowledged++;
        state.last=ticket.id;
        if (reply.transition) {
          state.phase=reply.transition.event;
          state.peak=Math.max(state.peak,elapsed);
        }
      }
      render();
    }
  };
}
