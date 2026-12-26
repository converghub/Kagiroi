"""Negative controls for binding the browser observation to the exact package and two PID generations."""
from copy import deepcopy
from pathlib import Path
from runpy import run_path
from unittest import TestCase, main

protocol = run_path(str(Path(__file__).with_name('browser-proc-ipc-live.py')))
observe = protocol['observe']
generation = '6' * 64
images = {'proc_ipc_demo', 'kagiroi_kernel', 'orchestratoros'}
boot = '4d6d9a64-e79a-4ee9-95b4-728ad280ad67'


def sample():
    first = dict(schema='kagiroi.proc_ipc_run.v1', app='proc_ipc_demo', generation=generation, boot=boot,
                 pid=16396, slot=12, pid_generation=4, request='0x1', receiver_adopted=1, reply='pong',
                 kernel_accepted=2, kernel_refused=0, app_returns=[0], exit=dict(code=0,reaped=True,reaped_again=-2))
    second = dict(first, pid=20492, pid_generation=5, request='0x2', kernel_accepted=1, kernel_refused=1)
    return dict(role='diagnostic_fallback',acceptance_eligible=False,release_proof=False,compiled_targets=sorted(images),
                proc_ipc=dict(boot=boot,generation=generation,runs=[[first],[second]]))


class Binding(TestCase):
    def test_recovery_receipt_must_have_its_own_kernel_and_complete_service_sequence(self):
        services = ['storage','display.core','display.interactive','wayland.session','diagnostics','network']
        startup = [{'step':'handover','first_unit':1}]
        for service in services:
            startup.append({'step':'requested','service':service})
            if service == 'display.interactive':
                startup.append({'step':'milestone','name':'storage_mounted'})
            if service == 'wayland.session':
                startup.append({'step':'session_client','app':'wayland_probe_xdg_toplevel'})
            startup.append({'step':'started','service':service})
            if service == 'wayland.session':
                startup.extend([{'step':'milestone','name':'wayland_window_mapped'},{'step':'session_client_ended','outcome':0}])
        normal = {'page':{'mode':'normal','generation':generation,'kernel_boot':boot,'halted':None,
                          'workers_created':['storage','display'],'workers_live':2},
                  'steps':startup+[{'step':'first_app','app':'wayland_probe_xdg_toplevel','unit':4109},{'step':'first_app_ended','unit':4109,'outcome':0}],
                  'failed_stage':None,'operable':True,'units_live':7}
        for seq, step in enumerate(normal['steps'],1):
            step['seq'] = seq
        recovery = deepcopy(normal)
        recovery['steps'] = startup
        recovery['page'].update(mode='recovery',kernel_boot='566ed3bd-e6ee-42e2-a489-3c3b1211677a')
        data={'boot_record':normal,'recovery_boot_record':recovery}
        self.assertEqual(protocol['handover'](data,generation)['normal'],boot)
        for mutate in (lambda r: r['page'].update(kernel_boot=boot),
                       lambda r: r['page'].update(generation='0'*64),
                       lambda r: r.update(failed_stage='network'),
                       lambda r: r['steps'].pop(2)):
            bad = deepcopy(data)
            mutate(bad['recovery_boot_record'])
            with self.assertRaises(ValueError):
                protocol['handover'](bad,generation)

    def test_stale_package_replayed_pid_missing_negative_and_failed_reap_are_rejected(self):
        self.assertEqual(observe(sample(),generation,images),boot)
        for field, value in [('generation','0'*64), ('pid',16396), ('pid_generation',4), ('request','0x1'),
                             ('boot','replayed'), ('app_returns',[1]), ('kernel_refused',0), ('receiver_adopted',2),
                             ('exit',dict(code=0,reaped=False,reaped_again=0)), ('exit',dict(code=0,reaped=True,reaped_again=-10))]:
            with self.subTest(field=field):
                bad=deepcopy(sample())
                bad['proc_ipc']['runs'][1][-1][field]=value
                with self.assertRaises(ValueError):
                    observe(bad,generation,images)
        with self.assertRaises(ValueError):
            observe(sample(),generation,images | {'absent'})


if __name__ == '__main__':
    main()
