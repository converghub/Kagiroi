import { bundleConfig } from './assets.mjs';
import { bindLocalRuntime, bootKernel, verifiedModule } from './native.mjs';
import { startSupervisor } from './orchestrator.mjs';

const choices = new URLSearchParams(location.search).getAll('boot');
export const recoveryBoot = choices.length === 1 && choices[0] === 'recovery';
export const firstWindowClient = 'wayland_probe_xdg_toplevel';

async function loadBootModules() {
  if (choices.length && !recoveryBoot) throw Error('指定された起動方法を使用できません。');
  const manifest = await bundleConfig('modules.json');
  const load = name => verifiedModule('./' + name + '.wasm', manifest[name]);
  // Fetch the known boot client while the services load. Its actual start,
  // including any load error, is reported at the session's request.
  const firstWindowModule = verifiedModule('./system/' + firstWindowClient + '.wasm', manifest.programs[firstWindowClient]);
  firstWindowModule.catch(() => {});
  const requested = new URLSearchParams(location.search).getAll('handoff');
  const research = requested[0] === 'research' && manifest.linux_userland === false;
  const localHandoff = !recoveryBoot && location.hostname === '127.0.0.1' &&
    requested.length === 1 && (research || ['local','optimized'].includes(requested[0]));
  const kernelBoot = bootKernel(manifest.kernel, localHandoff);
  const orchestrator = recoveryBoot
    ? verifiedModule('./system/orchestratoros_recovery.wasm', manifest.recovery)
    : load('orchestrator');
  const supervisorBoot = startSupervisor(orchestrator, manifest.topology, kernelBoot);
  const [display, storage, diagnostics, network, policy, kernel, supervisor] = await Promise.all([
    load('display'), load('storage'), load('diagnostics'), load('network'),
    verifiedModule('./system/wasm_policy_sched.wasm', manifest.policy), kernelBoot, supervisorBoot
  ]);
  const variant = localHandoff && requested[0] === 'optimized'
    ? await (await import('./runtime-variant.mjs')).loadVariant(manifest) : null;
  const runtime = localHandoff
    ? await bindLocalRuntime(kernel, supervisor, await orchestrator, variant, research ? manifest : null)
    : { supervisor };
  if (variant) runtime.services = {display:variant.display, storage:variant.storage};
  return { manifest, display, storage, diagnostics, network, policy, firstWindowModule, kernel, ...runtime };
}

// The early module script starts the downloads while the page's UI modules
// load. The boot controller consumes this same result and presents any error.
export const bootModules = loadBootModules();
bootModules.catch(() => {});
