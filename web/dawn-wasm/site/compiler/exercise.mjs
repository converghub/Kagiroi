// Self-contained boot and app-lifecycle exercise. All six service replies
// are fixtures. No app payload, device import or live kernel state enters
// this worker. The constants here are only for matching disposable runs.
import {demand, same} from './code.mjs';

const names = ['wayland_probe_xdg_toplevel','hello_world','proc_ipc_demo','net_socket_v1_demo']
  .map(name=>new TextEncoder().encode(name));
const decoder = new TextDecoder();

export const editCount=1024;

// A second exercise reproduces the *number* of concurrent replies
// observed at the editor. Use only disposable services, fresh tickets
// and fixed-sized repetitions. No user payload or capability is replayed.
function repliesInFlight(k,s,display,width,replies) {
  demand(Number.isInteger(width) && width>=1 && width<=8);
  const grant=k.domain_grant(display);
  demand(grant);
  for (let offset=0;offset<editCount;offset+=width) {
    const batch=[];
    for (let n=0;n<width && offset+n<editCount;n++) {
      demand(k.domain_authorized(display,2,grant));
      const id=s.register_reply(display);
      demand(id && id===BigInt(1+offset+n));
      batch.push(id);
    }
    for (const id of batch) {
      demand(k.domain_authorized(display,2,grant));
      const consumed=s.consume_reply(display,id,false);
      demand(consumed);
      replies.push(Number(id),consumed);
    }
  }
}

export function exercise({kernel,orchestrator}, topology, rounds, width=0) {
  const replies = [];
  const start = performance.now();
  const k = new WebAssembly.Instance(kernel).exports;
  const s = new WebAssembly.Instance(orchestrator,{kagiroi_kernel:k}).exports;
  const view = (p,n) => new Uint8Array(s.memory.buffer,p,n);
  const put = bytes => {
    view(s.app_name_input(),bytes.length).set(bytes);
    return bytes.length;
  };
  function close(pid, status) {
    demand(k.domain_complete(pid,status) && k.domain_reap(pid) === status);
    s.app_ended(pid,status);
  }
  demand(k.kernel_entry(1n,2n,3n,4n));
  const address = s.topology_input(topology.length);
  demand(address);
  view(address,topology.length).set(topology);
  demand(s.boot(topology.length));
  let started = 0, display;
  for (let id; (id = s.start_next());) {
    const name = decoder.decode(view(s.app_name_input(),s.start_name()));
    const unit = s.start_unit(id);
    demand(++started <= 32 && unit);
    replies.push(id,unit);
    if (name === 'display.interactive') {
      demand(s.storage_mounted());
      display=unit;
    }
    if (name === 'wayland.session') demand(s.launcher_unit());
    demand(s.start_report(id,1));
    if (name === 'wayland.session') {
      const client = s.app_spawn(put(names[0]));
      demand(client && s.wayland_window_mapped());
      close(client,0);
    }
  }
  demand(started === 6 && s.boot_operable() && !s.boot_failed());
  const units = k.units_live(), launcher = s.launcher_unit();
  const booted = performance.now();
  if (width) repliesInFlight(k,s,display,width,replies);
  for (let i=0;i<rounds;i++) {
    const which = i % 3;
    const size = put(names[which+1]);
    const contract = s.app_launch(size);
    const pid = s.app_spawn(size);
    demand(pid && contract === [-1,1,2][which]);
    const rights = s.app_rights(pid);
    replies.push(pid,contract,rights);
    demand(rights > 0 && k.units_live() === units+1);
    if (which === 1) {
      const resource = k.notify_resource(pid);
      const notification = s.app_notify_take(pid);
      demand(resource && notification && k.notify_signal(pid,resource,2,notification) === 0);
      const taken = k.notify_take(launcher), accepted = k.notify_accepted(pid);
      demand(taken === 1 && accepted === 1);
      replies.push(taken,accepted);
    }
    close(pid,i%4);
    demand(k.units_live() === units);
  }
  const duration = performance.now()-booted;
  const size = s.boot_record();
  demand(size > 0);
  const record = view(s.boot_record_input(),size);
  return {replies,record,started,units,bootMs:booted-start,ms:duration,
    memories:[new Uint8Array(k.memory.buffer),new Uint8Array(s.memory.buffer)],
    exports:{kernel:k,orchestrator:s}};
}

export function match(control,sample) {
  demand(same(control.replies,sample.replies) && same(control.record,sample.record) &&
    control.units === sample.units && control.started === sample.started);
  for (let i=0;i<control.memories.length;i++) demand(same(control.memories[i],sample.memories[i]));
}
