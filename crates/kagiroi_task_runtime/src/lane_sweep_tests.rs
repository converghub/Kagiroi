//! Fault injection at real maintenance persistence/receipt boundaries. Children
//! run the fixture lifecycle through the real supervisor; no user data touched.
use super::*;
use crate::maintenance_budget::MaintenanceLimits;
use crate::{CreateTaskRequestV1, TaskEventV1};
/// The lifecycle stand-in of every Task-lane maintenance test, a resident
/// verification's lane's (#452) included.
pub(crate) const HELPER: &str = r#"import hashlib,json,os,shutil,sys,time
op=sys.argv[1]; opts={}; evidence=[]
for i in range(2,len(sys.argv),2):
 k,v=sys.argv[i:i+2]
 if k=='--task-evidence': evidence.append(v)
 else: opts[k]=v
source=opts['--source']; mode=open(source+'/fault').read()
# The kind of retirement asked for (#160 E11a §21): the payload kind keeps
# the lane and its evidence and removes its payload only.
KIND=opts.get('--kind','task_lane_retire'); PAYLOAD=KIND=='task_lane_payload_retire'
# `-locked`: the apply holds the lane's scheduler lock, as the lifecycle does.
locked=mode.endswith('-locked'); mode=mode[:-len('-locked')] if locked else mode
open(source+'/'+op+'-invoked','a').write('1')
open(source+'/'+op+'-pids','w').write('%d %d'%(os.getpid(),os.getppid()))
def hold(where):
 # The fault-injection test stops the child while it waits here.
 if os.path.exists(source+'/hold-'+op+'-'+where):
  open(source+'/'+op+'-held','w').close()
  while not os.path.exists(source+'/release'):
   # A test that ended (its directory gone) leaves no child waiting.
   if not os.path.isdir(source): os._exit(99)
   time.sleep(.01)
# As the lifecycle does: its artifact directory before anything else.
out=opts['--artifact-dir']; os.makedirs(out)
hold('start')
if mode in ('wait-plan','wait-apply') and op==mode[5:]:
 while not os.path.exists(source+'/release'):
  # A test that ended (its directory gone) leaves no child waiting.
  if not os.path.isdir(source): os._exit(99)
  time.sleep(.01)
if op=='plan':
 refs=[{'path':p,'sha256':hashlib.sha256(open(p,'rb').read()).hexdigest(),'bytes':os.stat(p).st_size} for p in evidence]
 a={'action_id':'owned-lane','kind':KIND,'path':opts['--task-lane'],'evidence':refs,'task_lane_retire_contract':'partial_inventory.v2'}
 if mode=='wrong-kind': a['kind']='task_lane_retire' if PAYLOAD else 'task_lane_payload_retire'
 if mode=='old-helper': del a['task_lane_retire_contract']
 open(source+'/plan-tail','a').write(opts.get('--task-tail-journal','-')+'\n')
 if '--task-tail-journal' in opts: a['tail']={'journal':opts['--task-tail-journal'],'journal_sha256':opts['--task-tail-journal-sha256']}
 p={'schema':'kagiroi.storage_lifecycle_plan.v1','actions':[a], 'keeps':[]}
 if mode=='kept': p['actions']=[]; p['keeps']=[{'reason':'lease_active'}]
 if mode=='keep-owner': p['actions']=[]; p['keeps']=[{'reason':'task_lane_owner_mismatch'}]
 # #160 E11a §31 (#239 #259): a gate seed's claim pins the lane, and the
 # helper keeps either kind of retirement, with the reason in `seed-claim`.
 if mode=='keep-seed-claim': p['actions']=[]; p['keeps']=[{'reason':open(source+'/seed-claim').read()}]
 # §32.3: a gate seed claims the lane after its plan and before its apply.
 if mode=='plan-places-seed-claim':
  os.makedirs(opts['--task-lane']+'/.git/kagiroi',exist_ok=True)
  open(opts['--task-lane']+'/.git/kagiroi/gate-seed-claims.v1.json','w').close()
 if mode=='mutate-helper-in-plan': open(source+'/scripts/kagiroi_storage_lifecycle.py','a').write('\n# changed during the plan\n')
 raw=json.dumps(p).encode(); open(out+'/plan.json','wb').write(raw)
 if mode=='swap-after-plan': open(evidence[0],'wb').write(b'changed')
 print('plan_sha256: '+hashlib.sha256(raw).hexdigest())
else:
 raw=open(opts['--plan'],'rb').read(); assert hashlib.sha256(raw).hexdigest()==opts['--plan-sha256']
 # Saved command/plan/raw proofs must exist before apply starts.
 task=os.getcwd(); assert any(n.endswith('-plan-proof.json') for n in os.listdir(task))
 assert any(n.endswith('-plan-raw.json') for n in os.listdir(task))
 assert any(n.endswith('-plan.json') for n in os.listdir(task))
 p=json.loads(raw); a=p['actions'][0]; lane=a['path']
 if locked and os.path.isdir(lane):
  import fcntl
  os.makedirs(lane+'/.git/kagiroi/build-broker',exist_ok=True)
  lock=os.open(lane+'/.git/kagiroi/build-broker/scheduler-v2.lock',os.O_RDWR|os.O_CREAT,0o600)
  fcntl.flock(lock,fcntl.LOCK_EX)
 J=lambda **k: dict(schema='kagiroi.storage_lifecycle_journal.v1',action_id='owned-lane',**k)
 lines=[J(phase='intent',kind=KIND,path=lane)]
 # §32.5 (P1-A): as the lifecycle does, the root is recorded with its
 # tombstone, renamed to it and removed there; its step names it.
 TOMB='.'+os.path.basename(lane)+'.retire-'+'f'*32
 ROOT={'path':'','type':'directory','tombstone':TOMB}
 if os.path.isdir(lane): ROOT.update(dev=os.lstat(lane).st_dev,ino=os.lstat(lane).st_ino)
 def rm_root(rmdir=True):
  tomb=os.path.join(os.path.dirname(lane),TOMB); os.rename(lane,tomb)
  if rmdir: os.rmdir(tomb)
 ROOT_STEP=J(phase='tail_step',path='',tombstone=TOMB)
 if mode in ('refuse','refuse-after-intent'):
  if mode=='refuse-after-intent': open(out+'/journal.jsonl','w').write(json.dumps(lines[0])+'\n')
  print(json.dumps({'schema':'kagiroi.storage_lifecycle.rejection.v1','blocked':True,'blocking_reason':'plan_stale_replan','acceptance_eligible':False,'release_proof':False,'direct_merge':False}))
  raise SystemExit(78)
 # As the lifecycle does: the journal's intent is durable before any removal.
 with open(out+'/journal.jsonl','w') as f:
  f.write(json.dumps(lines[0])+'\n'); f.flush(); os.fsync(f.fileno())
 written=[1]
 # §30.5: the journal only grows, each line appended and made durable, as
 # the lifecycle's journal does (never rewritten: a stop leaves every line
 # made before it).
 def journal(lines):
  with open(out+'/journal.jsonl','a') as f:
   for line in lines[written[0]:]: f.write(json.dumps(line)+'\n')
   f.flush(); os.fsync(f.fileno())
  written[0]=len(lines)
 # §32.2: a tail whose records show every entry but the root removed, its
 # apply killed; the lane itself is left.
 if mode=='tail-root-unstepped':
  os.remove(lane+'/payload')
  lines+=[J(phase='tail_intent',entries=[{'path':'payload','type':'file'},{'path':'','type':'directory'}]),J(phase='tail_step',path='payload')]
  journal(lines)
  os.kill(os.getpid(),9)
 result={'schema':'kagiroi.storage_lifecycle_result.v1','plan_sha256':opts['--plan-sha256'],'scope':source,'selected':1,'applied':1,'kept':0,'deadline_reached':False,'budget_exhausted':False,'partial_effect_possible':False,'acceptance_eligible':False,'release_proof':False,'direct_merge':False,'kinds':[KIND],'effect_class':'local_storage_maintenance','authorization_mode':'explicit_plan_sha256_and_kinds','removed_entries':0,'removed_allocated_bytes':0,'deferred_directories':0,'lane_remaining':True,'tail':'not_started','task_lane_retire_contract':'partial_inventory.v2'}
 # §32.5 (P1-B): an apply that exits 0 saying the whole lane retired whose
 # records do not show its root removed (no root step). The lane is left
 # elsewhere.
 if mode=='exit0-root-unstepped':
  os.remove(lane+'/payload')
  os.rename(lane,os.path.join(os.path.dirname(lane),'renamed-away'))
  lines+=[J(phase='tail_intent',entries=[{'path':'payload','type':'file'},ROOT]),J(phase='tail_step',path='payload'),J(phase='tail_done',removed_entries=1),J(phase='done')]
  journal(lines)
  result.update(removed_entries=2,removed_allocated_bytes=8192,lane_remaining=False,tail='done')
  json.dump(result,open(out+'/result.json','w'))
  raise SystemExit(0)
 # §32.4 (durability): an apply whose records say the whole lane retired,
 # the very directory then put back at the lane's path (as a removal a
 # power loss undid would leave it).
 if mode=='retired-hidden':
  os.rename(lane,os.path.join(os.path.dirname(lane),'hidden-away'))
  result.update(removed_entries=1,removed_allocated_bytes=4096,lane_remaining=False,tail='done')
  lines+=[J(phase='tail_intent',entries=[ROOT]),ROOT_STEP,J(phase='tail_done',removed_entries=1),J(phase='done')]
  journal(lines)
  json.dump(result,open(out+'/result.json','w'))
  raise SystemExit(0)
 if mode in ('partial','partial-budget','progress','tail-stop') and os.path.exists(lane+'/payload'): os.remove(lane+'/payload')
 if mode=='progress-once' and os.path.exists(lane+'/payload'):
  os.remove(lane+'/payload'); hold('effect'); open(lane+'/payload-removed','w').close()
 # #160 E11a §23.4: the payload kind's apply removes the payload whole.
 if mode=='payload-once' and PAYLOAD and os.path.exists(lane+'/payload'):
  os.remove(lane+'/payload'); hold('effect')
 if mode in ('tail-root-gone','tail-root-unproven'):
  entries=[{'path':'payload','type':'file'},ROOT]
  steps=[J(phase='tail_step',path='payload')] if mode=='tail-root-gone' else []
  shutil.rmtree(lane)
  with open(out+'/journal.jsonl','w') as f:
   for line in lines+[J(phase='tail_intent',entries=entries)]+steps+[ROOT_STEP]: f.write(json.dumps(line)+'\n')
   f.flush(); os.fsync(f.fileno())
  os.kill(os.getpid(),9)
 # §32.5 (P1-A): a tail killed right after its root's rename to the
 # tombstone.
 if mode=='tail-root-renamed-kill':
  os.remove(lane+'/payload')
  lines+=[J(phase='tail_intent',entries=[{'path':'payload','type':'file'},ROOT]),J(phase='tail_step',path='payload')]
  journal(lines)
  rm_root(rmdir=False)
  os.kill(os.getpid(),9)
 if mode=='tail-resume-kill':
  with open(out+'/journal.jsonl','w') as f:
   for line in lines+[J(phase='tail_resume_intent',entries=[])]: f.write(json.dumps(line)+'\n')
   f.flush(); os.fsync(f.fileno())
  os.kill(os.getpid(),9)
 if mode=='partial-budget':
  result.update(applied=0,kept=1,budget_exhausted=True,partial_effect_possible=True,removed_entries=1,removed_allocated_bytes=4096)
  lines.append(J(phase='partial',reason='maintenance_directory_entries_exhausted',stop_class='budget',removed_entries=1))
 elif mode=='progress':
  result.update(removed_entries=1,removed_allocated_bytes=4096)
  lines.append(J(phase='done',lane_remaining=True))
 elif mode=='progress-once' and os.path.exists(lane+'/payload-removed'):
  os.remove(lane+'/payload-removed')
  result.update(removed_entries=1,removed_allocated_bytes=4096)
  lines.append(J(phase='done',lane_remaining=True))
 elif mode=='noprogress':
  st=os.lstat(lane+'/payload')
  result.update(applied=0,kept=1,no_progress='task_lane_retire_no_progress:EACCES',stop_watch=[{'path':'payload','dev':st.st_dev,'ino':st.st_ino,'mode':st.st_mode,'uid':st.st_uid,'ctime_ns':st.st_ctime_ns,'mtime_ns':st.st_mtime_ns}])
  lines.append(J(phase='kept',reason='PermissionError:13',stop_class='EACCES'))
 elif mode=='tail-stop':
  result.update(applied=0,kept=1,partial_effect_possible=True,removed_entries=1,removed_allocated_bytes=4096,tail='pending')
  lines+=[J(phase='tail_intent',entries=[ROOT]),J(phase='partial',reason='maintenance_deadline_reached',stop_class='deadline',removed_entries=1)]
 elif PAYLOAD:
  # The payload goes, the lane and its evidence stay; there is no tail.
  # (`payload-removes-lane`: a helper that removes the lane instead.)
  if os.path.exists(source+'/payload-removes-lane'): shutil.rmtree(lane)
  elif os.path.exists(lane+'/payload'): os.remove(lane+'/payload')
  result.update(removed_entries=1,removed_allocated_bytes=4096,lane_remaining=False)
  lines.append(J(phase='done'))
 else:
  # #160 E11a §30.5: as the lifecycle does, the tail is journaled before
  # anything of the skeleton goes: `tail_intent` (its entries, children
  # before their directory, the root last) durable first, then each entry
  # removed and its `tail_step` made durable, then `tail_done` and `done`.
  if mode!='partial' and 'tail' not in a and os.path.isdir(lane) and not os.path.islink(lane):
   entries=[]
   for top,dirs,files in os.walk(lane,topdown=False):
    for n in files+[d for d in dirs if os.path.islink(os.path.join(top,d))]:
     entries.append({'path':os.path.relpath(os.path.join(top,n),lane),'type':'file'})
    for n in dirs:
     if not os.path.islink(os.path.join(top,n)): entries.append({'path':os.path.relpath(os.path.join(top,n),lane),'type':'directory'})
   entries.append(ROOT)
   lines.append(J(phase='tail_intent',entries=entries)); journal(lines)
   for e in entries:
    path=os.path.join(lane,e['path']) if e['path'] else lane
    if not e['path']:
     rm_root()
     # The fault test's parent waits on one of these two barriers. The
     # root disappearing alone cannot establish that its step is durable.
     if os.path.exists(source+'/before-root-step'):
      os.remove(source+'/before-root-step')
      raise SystemExit(1)
     lines.append(ROOT_STEP); journal(lines)
     if os.path.exists(source+'/after-root-step'): os.remove(source+'/after-root-step')
     continue
    if e['type']=='directory': os.rmdir(path)
    else: os.remove(path)
    lines.append(J(phase='tail_step',path=e['path'])); journal(lines)
  elif mode!='partial' and 'tail' in a and os.path.isdir(lane):
   # A continuation: its intent first, then what is left of the recorded
   # skeleton, each entry's step, the root through its tombstone last.
   with open(a['tail']['journal']) as f:
    recorded=[json.loads(l) for l in f if l.strip()]
   recorded=[l for l in recorded if l.get('phase')=='tail_intent'][0]['entries']
   TOMB=recorded[-1].get('tombstone',TOMB); ROOT_STEP=J(phase='tail_step',path='',tombstone=TOMB)
   lines.append(J(phase='tail_resume_intent',entries=recorded)); journal(lines)
   for n in os.listdir(lane):
    p=os.path.join(lane,n)
    if os.path.isdir(p) and not os.path.islink(p): shutil.rmtree(p)
    else: os.remove(p)
   for e in recorded[:-1]: lines.append(J(phase='tail_step',path=e['path']))
   rm_root(); lines.append(ROOT_STEP); journal(lines)
  elif mode!='partial':
   shutil.rmtree(lane)
  result.update(removed_entries=2,removed_allocated_bytes=8192,lane_remaining=False,tail='done')
  if 'tail' not in a and not any(line['phase']=='tail_intent' for line in lines): lines.append(J(phase='tail_intent',entries=[]))
  lines+=[J(phase='tail_done',removed_entries=1),J(phase='done')]
 journal(lines)
 json.dump(result,open(out+'/result.json','w'))
"#;

#[test]
fn payload_maintenance_preserves_workspace_and_replays_its_distinct_kind() {
    let fixture = Fixture::new(false);
    fs::create_dir_all(fixture.lane.join("out/run")).unwrap();
    fs::write(
        fixture.lane.join("out/run/original.json"),
        b"original evidence",
    )
    .unwrap();
    let before = identity(&fixture.lane).unwrap();
    let result = retire_payload_bounded(
        &fixture.store,
        &fixture.task,
        &fixture.root,
        &fixture.lane,
        &MaintenanceBudget::default(),
    );
    assert_eq!(result["status"], "payload_retired", "{result}");
    assert_eq!(identity(&fixture.lane).unwrap(), before);
    assert!(!fixture.lane.join("payload").exists());
    assert_eq!(
        fs::read(fixture.lane.join("out/run/original.json")).unwrap(),
        b"original evidence"
    );
    assert_eq!(
        maintenance_hold_bounded(&fixture.dir, &fixture.task, &MaintenanceBudget::default()),
        None
    );
    let replay = retire_payload_bounded(
        &fixture.store,
        &fixture.task,
        &fixture.root,
        &fixture.lane,
        &MaintenanceBudget::default(),
    );
    assert_eq!(result, replay);
    // #195 C3: the ordinary whole-lane pass keeps the finished payload
    // retirement; it is neither a hold nor a reason to start a child.
    let sidecar = fs::read(fixture.dir.join(SWEEP_SIDECAR)).unwrap();
    let whole = fixture.run();
    assert_eq!(whole["status"], "kept", "{whole}");
    assert_eq!(
        whole["reason"],
        "payload_retired_evidence_skeleton_retained"
    );
    assert_eq!(whole["completed_attempt"], result["attempt"]);
    assert_eq!(whole["retry"], "none");
    assert_eq!((fixture.calls("plan"), fixture.calls("apply")), (1, 1));
    assert_eq!(identity(&fixture.lane).unwrap(), before);
    assert_eq!(
        fs::read(fixture.lane.join("out/run/original.json")).unwrap(),
        b"original evidence"
    );
    assert_eq!(fs::read(fixture.dir.join(SWEEP_SIDECAR)).unwrap(), sidecar);
    assert_eq!(
        maintenance_hold_bounded(&fixture.dir, &fixture.task, &MaintenanceBudget::default()),
        None
    );
}

#[test]
fn payload_maintenance_cannot_relabel_whole_lane_deletion_as_payload_retirement() {
    let fixture = Fixture::new(false);
    fs::write(fixture.source.join("payload-removes-lane"), "").unwrap();
    let result = retire_payload_bounded(
        &fixture.store,
        &fixture.task,
        &fixture.root,
        &fixture.lane,
        &MaintenanceBudget::default(),
    );
    assert_eq!(result["status"], "held");
    assert!(
        maintenance_hold_bounded(&fixture.dir, &fixture.task, &MaintenanceBudget::default())
            .is_some()
    );
    assert!(
        fixture.work().is_dir(),
        "unconfirmed retirement retains its original command evidence"
    );
}

#[test]
fn payload_maintenance_rejects_a_plan_for_another_kind_before_apply() {
    let fixture = Fixture::new(false);
    // The helper plans the other kind (the fixture is kind-aware, #160 E11a
    // §21; master's helper planned the whole-lane kind for every caller).
    fs::write(fixture.source.join("fault"), "wrong-kind").unwrap();
    let result = retire_payload_bounded(
        &fixture.store,
        &fixture.task,
        &fixture.root,
        &fixture.lane,
        &MaintenanceBudget::default(),
    );
    assert_eq!(result["status"], "kept");
    assert_eq!(fixture.calls("apply"), 0);
    assert!(fixture.lane.join("payload").is_file());
}
// Execute the production parser, budget scope/checkpoint, main error handler
// and durable result/journal writer through the real process-tree supervisor.
// A deterministic checkpoint replaces only plan enumeration so the test does
// not depend on host lsof output, filesystem size, or wall-clock exhaustion.
const QUOTA_HELPER: &str = r#"import json,os,sys,types
source=sys.argv[sys.argv.index('--source')+1]
mode=open(source+'/fault').read()
if mode=='none':
 exec(compile(open(source+'/scripts/success_fixture.py').read(),'success_fixture.py','exec'))
 raise SystemExit(0)
open(source+'/plan-invoked','a').write('1')
module=types.ModuleType('lifecycle_quota_fixture')
module.__file__=source+'/scripts/production_lifecycle.py'
exec(compile(open(module.__file__).read(),module.__file__,'exec'),module.__dict__)
def exhaust(*args,**kwargs):
 if mode=='quota-deadline':
  module.MAINTENANCE_DEADLINE.set(module.time.monotonic()-1)
  module.checkpoint()
 budget=module.TASK_LANE_BUDGET.get()
 module.checkpoint(entries=budget['max_directory_entries']+1)
module._build_plan=exhaust
code=module.main()
out=sys.argv[sys.argv.index('--artifact-dir')+1]
result_path=out+'/result.json'
result=json.load(open(result_path))
if mode=='quota-effects':
 result['applied']=1
 json.dump(result,open(result_path,'w'))
if mode=='quota-no-journal': os.unlink(out+'/journal.jsonl')
if mode=='quota-journal-effect':
 with open(out+'/journal.jsonl','a') as stream: stream.write('{"phase":"intent"}\n')
if mode=='quota-exit-zero': code=0
print('fixture stderr retained',file=sys.stderr)
raise SystemExit(code)
"#;
struct Fixture {
    _tmp: tempfile::TempDir,
    store: FileTaskStore,
    task: TaskSnapshotV1,
    dir: PathBuf,
    source: PathBuf,
    root: PathBuf,
    lane: PathBuf,
}
impl Fixture {
    fn new(scratch: bool) -> Self {
        Self::with_run_tail(scratch, None)
    }
    /// With `run_tail`, the Task's own verification left its lane `pending`
    /// part way through the removal of the lane's identity skeleton, its
    /// apply journal saved as `lane-retire-journal.jsonl` (#160 E11a).
    fn with_run_tail(scratch: bool, run_tail: Option<&str>) -> Self {
        FAIL_NAME.with(|x| *x.borrow_mut() = None);
        UNKNOWN_PHASE.with(|x| *x.borrow_mut() = None);
        EMPTY_RECORD_PHASE.with(|x| *x.borrow_mut() = None);
        LOSE_PROOF.with(|x| *x.borrow_mut() = None);
        reset_review4_hooks();
        let tmp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(tmp.path()).unwrap();
        let source = base.join("source");
        let root = base.join("lanes");
        fs::create_dir_all(source.join("scripts")).unwrap();
        fs::create_dir(&root).unwrap();
        fs::write(source.join(c::LIFECYCLE), HELPER).unwrap();
        fs::write(source.join("fault"), "none").unwrap();
        let store = FileTaskStore::open(base.join("tasks")).unwrap();
        let request:CreateTaskRequestV1=serde_json::from_value(json!({"schema":crate::TASK_CREATE_SCHEMA,"request_id":"maintenance","intent":"maintenance regression","service":"sample",
      "source":{"repository":source,"commit":"a".repeat(40)},
      "work":{"kind":"explicit_patch","allowed_paths":["value.py"],"proposal_diff":"diff --git a/value.py b/value.py\n--- a/value.py\n+++ b/value.py\n@@ -1 +1 @@\n-x = 0\n+x = 1\n","verification":{"program":"/usr/bin/python3","args":["test.py"]},"expected_failure_exit":1},
      "budget":{"max_wall_time_ms":120000,"max_output_bytes":1048576,"max_steps":32,"max_attempts":1}})).unwrap();
        let mut task = store.submit(request).unwrap();
        let dir = store.task_dir(&task.task_id).unwrap();
        let lane = root.join(c::lane_name(&task.task_id));
        fs::create_dir(&lane).unwrap();
        fs::write(lane.join("payload"), "original").unwrap();
        if scratch {
            fs::create_dir(dir.join("workspace")).unwrap();
            fs::write(dir.join("workspace/payload"), "scratch").unwrap();
        }
        let manifest = json!({"complete":true,"workspace":lane,"source_commit":task.request.source.commit,"owner":c::lane_owner(&task.task_id),"lease":{"state":"active"},"acceptance_eligible":false});
        let mut refs = vec![
            super::super::save(
                &dir,
                "lane-create.stdout",
                &serde_json::to_vec(&manifest).unwrap(),
            )
            .unwrap(),
        ];
        for name in [
            "development-cycle.json",
            "gate-timing-report.json",
            "gate-fixture.verdict.json",
        ] {
            refs.push(super::super::save(&dir, name, b"{\"original\":true}").unwrap());
        }
        let mut events = vec![
            TaskEventV1::TaskAdmitted,
            TaskEventV1::StepStarted {
                step: "cycle-record".into(),
            },
            TaskEventV1::ToolCompleted {
                step: "cycle-record".into(),
                receipt: json!({"schema":c::RECORD_SCHEMA,"outcome":"passed","artifacts":refs}),
            },
        ];
        if let Some(outcome) = run_tail {
            let meta = fs::symlink_metadata(&lane).unwrap();
            // §32.5: the skeleton as the verification's apply recorded it,
            // its root with its identity and its tombstone.
            let name = lane.file_name().unwrap().to_str().unwrap();
            let intent = json!({"phase":"tail_intent","entries":[{"path":"","type":"directory",
                "dev":meta.dev(),"ino":meta.ino(),
                "tombstone":format!(".{name}.retire-{}", "f".repeat(32))}]});
            let journal = super::super::save(
                &dir,
                "lane-retire-journal.jsonl",
                format!("{intent}\n").as_bytes(),
            )
            .unwrap();
            events.push(TaskEventV1::StepStarted {
                step: "lane-retire-record".into(),
            });
            events.push(TaskEventV1::ToolCompleted {
                step: "lane-retire-record".into(),
                receipt: json!({"schema":c::RETIRE_RECORD_SCHEMA,"outcome":outcome,
                    "status":outcome,"tail_journal":journal,
                    "lane_identity":{"dev":meta.dev(),"ino":meta.ino()},"artifacts":[journal]}),
            });
        }
        events.push(TaskEventV1::TaskFailed {
            reason: "fixture".into(),
        });
        for event in events {
            task = store.append(&task.task_id, task.sequence, event).unwrap();
        }
        Self {
            _tmp: tmp,
            store,
            task,
            dir,
            source,
            root,
            lane,
        }
    }
    fn config(&self) -> super::super::super::RunnerConfig {
        super::super::super::RunnerConfig {
            task_lanes_root: Some(self.root.clone()),
            failed_retention: crate::closeout::FailureRetention::NONE,
            ..Default::default()
        }
    }
    fn run(&self) -> Value {
        let _lock = crate::domain::run_lock(&self.dir).unwrap();
        retire_leftover(&self.store, &self.task, &self.root, &self.lane)
    }
    fn work(&self) -> PathBuf {
        PathBuf::from(
            read(&self.dir.join(INTENT)).unwrap()["work"]
                .as_str()
                .unwrap(),
        )
    }
    fn calls(&self, op: &str) -> usize {
        fs::read(self.source.join(format!("{op}-invoked"))).map_or(0, |b| b.len())
    }
    fn quota_helper(&self) {
        fs::write(self.source.join(c::LIFECYCLE), QUOTA_HELPER).unwrap();
        fs::write(self.source.join("scripts/success_fixture.py"), HELPER).unwrap();
        fs::write(
            self.source.join("scripts/production_lifecycle.py"),
            include_str!("../../../scripts/kagiroi_storage_lifecycle.py"),
        )
        .unwrap();
        fs::write(self.source.join("fault"), "quota").unwrap();
    }
    fn reopen_hold(&self) {
        let before = (self.calls("plan"), self.calls("apply"));
        let store = FileTaskStore::open(self.store.root()).unwrap();
        let records = super::super::super::reclaim_leftovers(&store, &self.config()).unwrap();
        assert_eq!(records[0].1["status"], "held", "{records:?}");
        assert_eq!((self.calls("plan"), self.calls("apply")), before);
        assert_eq!(store.load(&self.task.task_id).unwrap(), self.task);
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        FAIL_NAME.with(|x| *x.borrow_mut() = None);
        UNKNOWN_PHASE.with(|x| *x.borrow_mut() = None);
        EMPTY_RECORD_PHASE.with(|x| *x.borrow_mut() = None);
        LOSE_PROOF.with(|x| *x.borrow_mut() = None);
        reset_review4_hooks();
    }
}
fn reset_review4_hooks() {
    TRANSIENT_CAP.with(|cap| cap.set(TRANSIENT_HOLD_AFTER));
    BACKOFF_NOW.with(|now| now.set(None));
    super::inject::QUEUE.with(|queue| queue.borrow_mut().clear());
    super::inject::CHILD_HELD.with(|held| *held.borrow_mut() = None);
    crate::maintenance_budget::EXPIRED.with(|expired| expired.set(false));
}
#[test]
fn intent_failure_never_starts_child() {
    let f = Fixture::new(true);
    FAIL_NAME.with(|x| *x.borrow_mut() = Some(INTENT.into()));
    assert_eq!(f.run()["status"], "held");
    assert_eq!(f.calls("plan"), 0);
    assert!(f.lane.exists());
    // A persisted incomplete/uncertain intent is never overwritten either.
    fs::write(f.dir.join(INTENT), b"partial").unwrap();
    FAIL_NAME.with(|x| *x.borrow_mut() = None);
    f.reopen_hold();
    assert_eq!(f.calls("plan"), 0);
}
#[test]
fn apply_unknown_or_final_persist_failure_records_actual_partial_state() {
    for final_failure in [false, true] {
        let f = Fixture::new(true);
        if final_failure {
            FAIL_NAME.with(|x| *x.borrow_mut() = Some(SWEEP_SIDECAR.into()));
        } else {
            fs::write(f.source.join("fault"), "partial").unwrap();
            UNKNOWN_PHASE.with(|x| *x.borrow_mut() = Some("apply".into()));
        }
        let result = f.run();
        assert_eq!(result["status"], "held");
        assert_eq!(result["lane_present"], !final_failure);
        assert_eq!(result["partial_effect_possible"], true);
        assert_eq!(f.calls("apply"), 1);
        assert!(!f.lane.join("payload").exists());
        assert!(f.work().join("apply.supervisor.json").exists());
        if final_failure {
            fs::remove_dir_all(f.dir.join("workspace")).unwrap();
        }
        f.reopen_hold();
        assert!(f.work().exists());
    }
}
#[test]
fn successful_maintenance_saves_before_cleanup_and_replays_without_task_changes() {
    let f = Fixture::new(true);
    let before = f.store.load(&f.task.task_id).unwrap();
    let log = fs::read(f.dir.join("events.log")).unwrap();
    let head = fs::read(f.dir.join("head.json")).unwrap();
    let result = f.run();
    assert_eq!(result["status"], "retired", "{result}");
    assert!(!f.lane.exists());
    assert!(!f.work().exists());
    assert!(maintenance_hold(&f.dir, &f.task).is_none());
    assert_eq!(f.store.load(&f.task.task_id).unwrap(), before);
    assert_eq!(fs::read(f.dir.join("events.log")).unwrap(), log);
    assert_eq!(fs::read(f.dir.join("head.json")).unwrap(), head);
    let again = f.run();
    assert_eq!(again, result);
    assert_eq!(f.calls("apply"), 1);
    // Cross-phase proof substitution is never treated as fresh evidence.
    let intent = read(&f.dir.join(INTENT)).unwrap();
    let attempt = intent["attempt"].as_str().unwrap();
    let plan = fs::read(f.dir.join(file_name(attempt, "plan-proof.json"))).unwrap();
    fs::write(f.dir.join(file_name(attempt, "apply-proof.json")), plan).unwrap();
    f.reopen_hold();
}
#[test]
fn swapped_saved_evidence_holds_even_without_scratch() {
    for name in ["lane-create.stdout", "gate-fixture.verdict.json"] {
        let f = Fixture::new(false);
        fs::write(f.dir.join(name), b"replaced").unwrap();
        f.reopen_hold();
        assert_eq!(f.calls("plan"), 0);
        assert!(f.lane.exists());
    }
}
#[test]
fn preapply_saved_evidence_revalidation_blocks_newly_modified_files() {
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "swap-after-plan").unwrap();
    assert_eq!(f.run()["status"], "held");
    assert_eq!(f.calls("apply"), 0);
    f.reopen_hold();
}
#[test]
fn completed_attempt_identity_changes_are_held_even_without_resources() {
    let f = Fixture::new(false);
    assert_eq!(f.run()["status"], "retired");
    let original = read(&f.dir.join(INTENT)).unwrap();
    for (field, value) in [
        ("task_id", json!("other")),
        ("decision_sequence", json!(f.task.sequence + 1)),
        ("state_digest", json!("forged")),
        ("work", json!("/other")),
        ("lane", json!("/other")),
        ("owner", json!("other")),
        ("phase", json!("apply")),
    ] {
        let mut invalid = original.clone();
        invalid[field] = value;
        fs::write(f.dir.join(INTENT), serde_json::to_vec(&invalid).unwrap()).unwrap();
        f.reopen_hold();
    }
}

/// #195 C3: a read-only plan that stops at its own deadline (the production
/// lifecycle's MaintenanceDeadline) settles like a budget stop: a retryable
/// keep with its own outcome and reason, then a fresh plan and apply proceed.
/// Both the whole-lane and the payload kind.
#[test]
fn readonly_plan_deadline_settles_as_kept_and_a_fresh_plan_proceeds_for_both_kinds() {
    for kind in [
        c::LaneRetirementKind::WholeLane,
        c::LaneRetirementKind::RetainEvidence,
    ] {
        let f = Fixture::new(false);
        f.quota_helper();
        fs::write(f.source.join("fault"), "quota-deadline").unwrap();
        let before = identity(&f.lane).unwrap();
        let budget = MaintenanceBudget::default();
        let run = || {
            let _lock = crate::domain::run_lock(&f.dir).unwrap();
            retire_bounded_kind(&f.store, &f.task, &f.root, &f.lane, &budget, kind)
        };
        let first = run();
        assert_eq!(first["status"], "kept", "{kind:?}: {first}");
        assert_eq!(first["plan_outcome"], "read_only_deadline_reached");
        assert_eq!(
            first["reason"],
            "maintenance_read_only_plan_deadline_reached"
        );
        assert_eq!(first["retry"], "fresh_plan");
        assert_eq!(first["partial_effect_possible"], false);
        assert_eq!((f.calls("plan"), f.calls("apply")), (1, 0));
        let attempt = first["attempt"].as_str().unwrap().to_owned();
        let result = read(&f.dir.join(file_name(&attempt, "plan-result.json"))).unwrap();
        assert_eq!(result["kinds"], json!([kind.as_str()]));
        assert_eq!(
            (&result["deadline_reached"], &result["budget_exhausted"]),
            (&json!(true), &json!(false))
        );
        assert_eq!(result["blocking_reason"], "maintenance_deadline_reached");
        assert_eq!(fs::read(f.lane.join("payload")).unwrap(), b"original");
        assert_eq!(maintenance_hold_bounded(&f.dir, &f.task, &budget), None);

        fs::write(f.source.join("fault"), "none").unwrap();
        let second = run();
        assert_eq!(second["status"], retired_status(kind), "{kind:?}: {second}");
        assert_ne!(second["attempt"], first["attempt"]);
        assert_eq!((f.calls("plan"), f.calls("apply")), (2, 1));
        assert!(
            f.dir
                .join(file_name(&attempt, "completed-intent.json"))
                .is_file()
        );
        match kind {
            c::LaneRetirementKind::WholeLane => assert!(!f.lane.exists()),
            c::LaneRetirementKind::RetainEvidence => {
                assert_eq!(identity(&f.lane).unwrap(), before);
                assert!(!f.lane.join("payload").exists());
            }
        }
        assert_eq!(maintenance_hold_bounded(&f.dir, &f.task, &budget), None);
    }
}

#[test]
fn readonly_plan_quota_requires_bound_non_destructive_result_and_journal() {
    for mode in [
        "quota-effects",
        "quota-no-journal",
        "quota-journal-effect",
        "quota-exit-zero",
    ] {
        let f = Fixture::new(true);
        f.quota_helper();
        fs::write(f.source.join("fault"), mode).unwrap();
        let result = f.run();
        // #160 E11a review 2 (M4): a plan is read-only, so a plan end that
        // is not the bound read-only budget record is closed for a fresh
        // plan, unless its journal holds an intent (or it exited 0 with no
        // plan, which is no end of a plan at all).
        if !matches!(mode, "quota-journal-effect" | "quota-exit-zero") {
            assert_eq!(result["status"], "kept", "{mode}: {result}");
            assert_eq!(result["plan_outcome"], "unbound", "{mode}");
            assert_eq!(result["retry"], "fresh_plan");
            assert_eq!((f.calls("plan"), f.calls("apply")), (1, 0));
            assert!(maintenance_hold(&f.dir, &f.task).is_none());
            continue;
        }
        assert_eq!(result["status"], "held", "{mode}: {result}");
        assert_eq!((f.calls("plan"), f.calls("apply")), (1, 0));
        assert!(f.work().is_dir());
        assert!(f.work().join("plan.supervisor.json").is_file());
        assert!(!f.dir.join(SWEEP_SIDECAR).exists());
        f.reopen_hold();
    }
}

/// #160 E11a (acceptance 2): an apply its entry budget stopped part way,
/// bound by its result and journal, on the same lane directory, is kept for
/// a fresh plan (`progressed`), and a later pass goes on from what is left.
#[test]
fn partial_apply_stopped_at_its_budget_goes_on_from_a_fresh_plan() {
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "partial-budget").unwrap();
    fs::write(f.lane.join("survivor"), b"remaining").unwrap();
    let result = f.run();
    assert_eq!(result["status"], "kept", "{result}");
    assert_eq!(result["apply_outcome"], "progressed");
    assert_eq!(result["stop"], "budget");
    assert_eq!(result["retry"], "fresh_plan");
    assert_eq!(result["partial_effect_possible"], true);
    assert_eq!(result["removed_entries"], 1);
    assert_eq!(result["no_progress_streak"], 0);
    assert_eq!((f.calls("plan"), f.calls("apply")), (1, 1));
    assert!(!f.lane.join("payload").exists());
    assert!(f.lane.join("survivor").is_file());
    assert!(!f.work().exists());
    assert!(maintenance_hold(&f.dir, &f.task).is_none());
    fs::write(f.source.join("fault"), "none").unwrap();
    let second = f.run();
    assert_eq!(second["status"], "retired", "{second}");
    assert_eq!((f.calls("plan"), f.calls("apply")), (2, 2));
    assert!(!f.lane.exists());
    assert!(maintenance_hold(&f.dir, &f.task).is_none());
    // The kept attempt stays validated as an archive.
    let archived = read(&f.dir.join(file_name(
        result["attempt"].as_str().unwrap(),
        "completed-result.json",
    )))
    .unwrap();
    assert_eq!(archived, result);
}
#[test]
fn saved_plan_corruption_is_detected_before_apply() {
    let f = Fixture::new(true);
    FAIL_NAME.with(|x| *x.borrow_mut() = Some("corrupt-saved-plan".into()));
    assert_eq!(f.run()["status"], "held");
    assert_eq!(f.calls("apply"), 0);
    assert!(f.lane.exists());
    f.reopen_hold();
}
#[test]
fn symlink_work_parent_is_refused_before_any_child() {
    let f = Fixture::new(true);
    let outside = f.source.join("outside");
    fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, f.dir.join("out")).unwrap();
    assert_eq!(f.run()["status"], "held");
    assert_eq!(f.calls("plan"), 0);
    assert_eq!(fs::read_dir(outside).unwrap().count(), 0);
    f.reopen_hold();
}

#[test]
fn nonexistent_sequence_and_null_digest_cannot_bind_an_attempt() {
    let f = Fixture::new(false);
    // A kept attempt (a retired one is not validated again, review 4 L5).
    fs::write(f.source.join("fault"), "kept").unwrap();
    assert_eq!(f.run()["status"], "kept");
    let mut intent = read(&f.dir.join(INTENT)).unwrap();
    intent["decision_sequence"] = json!(0);
    intent["state_digest"] = Value::Null;
    // Keep the completion hash internally consistent to isolate the history
    // binding check, rather than merely failing the intent digest comparison.
    let bytes = serde_json::to_vec(&intent).unwrap();
    fs::write(f.dir.join(INTENT), &bytes).unwrap();
    let mut done = read(&f.dir.join(SWEEP_SIDECAR)).unwrap();
    done["intent_sha256"] = json!(crate::sha256(&bytes));
    fs::write(
        f.dir.join(SWEEP_SIDECAR),
        serde_json::to_vec(&done).unwrap(),
    )
    .unwrap();
    assert!(
        maintenance_hold(&f.dir, &f.task)
            .unwrap()
            .contains("maintenance_identity_mismatch")
    );
    f.reopen_hold();
}

#[test]
fn stopped_maintenance_never_creates_a_plan_intent() {
    let f = Fixture::new(true);
    let budget = MaintenanceBudget::default();
    budget.request_stop();
    let lease = crate::domain::run_lock(&f.dir).unwrap();
    let result = retire_leftover_bounded(&f.store, &f.task, &f.root, &f.lane, &budget);
    drop(lease);
    assert_eq!(result["status"], "held");
    assert_eq!((f.calls("plan"), f.calls("apply")), (0, 0));
    assert!(!f.dir.join(INTENT).exists());
    assert!(f.dir.join("workspace/payload").is_file());
}

fn reservation_budget(limits: MaintenanceLimits) -> MaintenanceBudget {
    MaintenanceBudget::new(
        limits,
        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
    )
}

#[test]
fn evidence_reservation_failure_creates_no_attempt_or_child() {
    let f = Fixture::new(true);
    let budget = reservation_budget(MaintenanceLimits {
        max_hash_bytes: ATTEMPT_EVIDENCE_BYTES - 1,
        ..Default::default()
    });
    let lock = crate::domain::run_lock(&f.dir).unwrap();
    let result = retire_leftover_bounded(&f.store, &f.task, &f.root, &f.lane, &budget);
    drop(lock);
    assert_eq!(result["status"], "held", "{result}");
    assert!(!f.dir.join(INTENT).exists());
    assert!(!f.dir.join("out").exists());
    assert_eq!((f.calls("plan"), f.calls("apply")), (0, 0));
    assert_eq!(fs::read(f.lane.join("payload")).unwrap(), b"original");
    // No unresolved intent was manufactured by the admission failure.
    assert_eq!(f.run()["status"], "retired");
}

/// #160 E11a (acceptance 6): applies that remove nothing are counted; after
/// a fixed number in a row the lane is held (`retry: none`) and, while the
/// Task and the lane stay as that attempt saw them, no pass makes another
/// attempt, so the archives stop growing.
#[test]
fn no_progress_applies_are_held_after_a_fixed_count_and_stop_adding_attempts() {
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "noprogress").unwrap();
    let archives = |dir: &Path| {
        fs::read_dir(dir)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .ends_with("-completed-result.json")
            })
            .count()
    };
    let mut last = Value::Null;
    for count in 1..=NO_PROGRESS_HOLD_AFTER {
        last = f.run();
        assert_eq!(last["status"], "kept", "{last}");
        assert_eq!(last["apply_outcome"], "no_progress");
        assert_eq!(last["reason"], "task_lane_retire_no_progress:EACCES");
        assert_eq!(last["no_progress_streak"], count);
        assert_eq!(last["partial_effect_possible"], false);
        let expected = if count < NO_PROGRESS_HOLD_AFTER {
            "fresh_plan"
        } else {
            "none"
        };
        assert_eq!(last["retry"], expected);
        assert!(maintenance_hold(&f.dir, &f.task).is_none());
    }
    let calls = (f.calls("plan"), f.calls("apply"));
    let before = archives(&f.dir);
    for _ in 0..2 {
        assert_eq!(f.run(), last);
    }
    assert_eq!((f.calls("plan"), f.calls("apply")), calls);
    assert_eq!(archives(&f.dir), before);
    assert!(f.lane.join("payload").is_file());
}

/// #160 E11a (B): an apply that exited 78 before its journal held a record
/// removed nothing and is planned afresh; one whose journal holds an intent
/// stays held, as does any other failed apply.
#[test]
fn apply_refused_before_any_effect_is_planned_afresh_and_after_an_intent_is_held() {
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "refuse").unwrap();
    let first = f.run();
    assert_eq!(first["status"], "kept", "{first}");
    assert_eq!(first["apply_outcome"], "refused_before_effect");
    assert_eq!(first["reason"], "apply_refused:plan_stale_replan");
    assert_eq!(first["retry"], "fresh_plan");
    // A refusal before any effect is a passing cause (review 4).
    assert_eq!(first["no_progress_streak"], 0);
    assert!(f.lane.join("payload").is_file());
    fs::write(f.source.join("fault"), "none").unwrap();
    assert_eq!(f.run()["status"], "retired");
    assert_eq!((f.calls("plan"), f.calls("apply")), (2, 2));

    let held = Fixture::new(true);
    fs::write(held.source.join("fault"), "refuse-after-intent").unwrap();
    assert_eq!(held.run()["status"], "held");
    held.reopen_hold();
    assert!(held.lane.join("payload").is_file());
}

/// #160 E11a (acceptance 4, runtime): an apply that started removing the
/// lane's identity skeleton and stopped is kept with `retry: tail`; the next
/// pass plans the continuation of that tail from the saved journal, never a
/// fresh plan of the lane, and reaches `retired`.
#[test]
fn a_tail_an_apply_left_is_continued_from_its_saved_journal() {
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "tail-stop").unwrap();
    let first = f.run();
    assert_eq!(first["status"], "kept", "{first}");
    assert_eq!(first["apply_outcome"], "progressed");
    assert_eq!(first["stop"], "deadline");
    assert_eq!(first["retry"], "tail");
    assert_eq!(first["tail_journal"], first["journal"]);
    fs::write(f.source.join("fault"), "none").unwrap();
    let second = f.run();
    assert_eq!(second["status"], "retired", "{second}");
    let journal = f.dir.join(first["journal"]["name"].as_str().unwrap());
    assert_eq!(
        fs::read_to_string(f.source.join("plan-tail")).unwrap(),
        format!("-\n{}\n", journal.display())
    );
    let intent = read(&f.dir.join(INTENT)).unwrap();
    assert_eq!(intent["tail_journal"], first["journal"]);
    assert!(maintenance_hold(&f.dir, &f.task).is_none());
}

/// #160 E11a: the tail a Task's own verification left is what the first
/// sweep continues, whatever outcome the record states: the journal decides.
#[test]
fn a_tail_the_verification_left_is_continued_by_the_first_sweep() {
    let f = Fixture::with_run_tail(true, Some("kept"));
    assert_eq!(f.run()["status"], "retired");
    assert_eq!(
        fs::read_to_string(f.source.join("plan-tail")).unwrap(),
        format!("{}\n", f.dir.join("lane-retire-journal.jsonl").display())
    );
}

/// A real Task lane (the production workspace helper creates and releases
/// it) with more entries than one bounded plan may list.
struct RealLane {
    f: Fixture,
    entries: usize,
}
fn count_entries(path: &Path) -> usize {
    match fs::symlink_metadata(path) {
        Err(_) => 0,
        Ok(meta) if meta.is_dir() => {
            1 + fs::read_dir(path)
                .unwrap()
                .map(|e| count_entries(&e.unwrap().path()))
                .sum::<usize>()
        }
        Ok(_) => 1,
    }
}
fn real_lane(files: usize) -> RealLane {
    let mut f = Fixture::new(false);
    let git = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(&f.source)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("HOME", &f.source)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    };
    fs::remove_dir_all(&f.lane).unwrap();
    fs::remove_file(f.source.join("fault")).unwrap();
    for (name, code) in [
        (
            "kagiroi_storage_lifecycle.py",
            include_str!("../../../scripts/kagiroi_storage_lifecycle.py"),
        ),
        (
            "kagiroi_parallel_workspace.py",
            include_str!("../../../scripts/kagiroi_parallel_workspace.py"),
        ),
        // The payload kind's backends (#160 E11a review 12, §22).
        (
            "kagiroi_reuse_retention_lifecycle.py",
            include_str!("../../../scripts/kagiroi_reuse_retention_lifecycle.py"),
        ),
        (
            "kagiroi_dependency_area_lifecycle.py",
            include_str!("../../../scripts/kagiroi_dependency_area_lifecycle.py"),
        ),
    ] {
        fs::write(f.source.join("scripts").join(name), code).unwrap();
    }
    fs::write(f.source.join(".gitignore"), "/out/\n__pycache__/\n").unwrap();
    git(&["init", "-q"]);
    git(&[
        "-c",
        "user.name=F",
        "-c",
        "user.email=f@e.invalid",
        "add",
        "-A",
    ]);
    git(&[
        "-c",
        "user.name=F",
        "-c",
        "user.email=f@e.invalid",
        "commit",
        "-qm",
        "fixture",
    ]);
    let commit = String::from_utf8(
        std::process::Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&f.source)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();
    // A Task of this real source and commit, whose lane the helper creates.
    let mut request = f.task.request.clone();
    request.request_id = "real-lane".into();
    request.source.commit = commit.clone();
    let mut task = f.store.submit(request).unwrap();
    let dir = f.store.task_dir(&task.task_id).unwrap();
    let name = c::lane_name(&task.task_id);
    let owner = c::lane_owner(&task.task_id);
    fs::set_permissions(
        &f.root,
        <fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o700),
    )
    .unwrap();
    let helper = |operation: &str, extra: &[&str]| {
        let output = std::process::Command::new("/usr/bin/python3")
            .args([
                "-I",
                "-S",
                "scripts/kagiroi_parallel_workspace.py",
                operation,
                &name,
            ])
            .args(["--source", f.source.to_str().unwrap()])
            .args(["--root", f.root.to_str().unwrap(), "--owner", &owner])
            .args(extra)
            .current_dir(&f.source)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        output.stdout
    };
    let created = helper("create", &["--ttl-hours", "1", "--skip-compat-rootfs"]);
    let lane = f.root.join(&name);
    for index in 0..files {
        let directory = lane.join(format!("out/cargo/debug/deps/d{:02}", index % 16));
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join(format!("unit-{index:04}.rlib")), b"unit").unwrap();
    }
    fs::create_dir_all(lane.join(".git/kagiroi/build-broker")).unwrap();
    fs::write(
        lane.join(".git/kagiroi/build-broker/scheduler-v2.lock"),
        b"",
    )
    .unwrap();
    helper("release", &[]);
    let mut refs = vec![super::super::save(&dir, "lane-create.stdout", &created).unwrap()];
    for item in [
        "development-cycle.json",
        "gate-timing-report.json",
        "gate-fixture.verdict.json",
    ] {
        refs.push(super::super::save(&dir, item, b"{\"original\":true}").unwrap());
    }
    for event in [
        TaskEventV1::TaskAdmitted,
        TaskEventV1::StepStarted {
            step: "cycle-record".into(),
        },
        TaskEventV1::ToolCompleted {
            step: "cycle-record".into(),
            receipt: json!({"schema":c::RECORD_SCHEMA,"outcome":"passed","artifacts":refs}),
        },
        TaskEventV1::TaskFailed {
            reason: "fixture".into(),
        },
    ] {
        task = f.store.append(&task.task_id, task.sequence, event).unwrap();
    }
    let entries = count_entries(&lane);
    f.task = task;
    f.dir = dir;
    f.lane = lane;
    RealLane { f, entries }
}

/// #160 E11a (acceptance 1, runtime with the real helper): a Task lane with
/// more entries than one plan of the pass budget may list is retired by
/// several sweep passes, each a fresh bounded plan and its apply through the
/// real supervisor; every pass before the last is kept for a fresh plan with
/// the lane's identity in place, and the removed entries add up to the
/// lane's.
#[test]
fn a_lane_larger_than_one_plan_is_retired_over_several_passes_by_the_real_helper() {
    // The plan child gets 15,000 entry units and the apply child 7,500: the
    // host's process inventory is paid from them first, and the listing may
    // use half of what is left, so 8,000 files take at least two passes.
    let RealLane { f, entries } = real_lane(8_000);
    let limits = MaintenanceLimits {
        max_entries: ATTEMPT_EVIDENCE_ENTRIES + 30_000,
        ..MaintenanceLimits::default()
    };
    let mut passes = Vec::new();
    let mut removed = 0;
    loop {
        let budget = reservation_budget(limits);
        let _lock = crate::domain::run_lock(&f.dir).unwrap();
        let done = retire_leftover_bounded(&f.store, &f.task, &f.root, &f.lane, &budget);
        drop(_lock);
        assert!(
            matches!(done["status"].as_str(), Some("kept" | "retired")),
            "{done}"
        );
        removed += done["removed_entries"].as_u64().unwrap_or(0);
        passes.push(done.clone());
        if done["status"] == "retired" {
            let result = read(&f.dir.join(done["result"]["name"].as_str().unwrap())).unwrap();
            removed += result["removed_entries"].as_u64().unwrap();
            break;
        }
        assert_eq!(done["apply_outcome"], "progressed", "{done}");
        assert_eq!(done["retry"], "fresh_plan", "{done}");
        assert!(done["removed_entries"].as_u64().unwrap() > 0);
        // The lane is still recognised as this Task's lane.
        assert!(
            f.lane
                .join(".git/kagiroi/parallel-workspace.json")
                .is_file()
        );
        assert!(
            f.lane
                .join(".git/kagiroi/parallel-workspace-lease.json")
                .is_file()
        );
        assert!(maintenance_hold(&f.dir, &f.task).is_none());
        assert!(passes.len() < 40, "no end in sight: {passes:?}");
    }
    assert!(passes.len() >= 2, "{passes:?}");
    assert!(!f.lane.exists());
    assert_eq!(removed as usize, entries);
    assert!(maintenance_hold(&f.dir, &f.task).is_none());
}

/// Review 1: a lane whose turn comes when the pass has less than six
/// seconds left (the five-second record reserve and less than two seconds
/// for its children) gets no attempt: no intent and no child.
#[test]
fn a_pass_without_room_for_both_children_makes_no_attempt() {
    let f = Fixture::new(true);
    let budget = reservation_budget(MaintenanceLimits {
        max_duration: std::time::Duration::from_secs(5),
        ..MaintenanceLimits::default()
    });
    let lock = crate::domain::run_lock(&f.dir).unwrap();
    let result = retire_leftover_bounded(&f.store, &f.task, &f.root, &f.lane, &budget);
    drop(lock);
    assert_eq!(result["status"], "kept", "{result}");
    assert_eq!(result["reason"], "deferred_no_allowance");
    assert!(!f.dir.join(INTENT).exists());
    assert_eq!((f.calls("plan"), f.calls("apply")), (0, 0));
    assert!(maintenance_hold(&f.dir, &f.task).is_none());
}

fn sealed(f: &Fixture) -> Vec<Value> {
    chain_read(&f.dir, None, &MaintenanceBudget::default())
        .unwrap()
        .lines
}
/// Review 5: a plan from a helper older than the runtime's contract is never
/// applied: the lane is held until the helper changes.
#[test]
fn an_older_helper_is_held_without_an_apply_until_it_changes() {
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "old-helper").unwrap();
    let held = f.run();
    assert_eq!(held["status"], "kept", "{held}");
    assert_eq!(held["reason"], "task_lane_helper_contract_unsupported");
    assert_eq!(held["retry"], "none");
    assert_eq!(f.run(), held);
    assert_eq!((f.calls("plan"), f.calls("apply")), (1, 0));
    assert!(f.lane.join("payload").is_file());
    let mut helper = HELPER.to_string();
    helper.push_str("# updated helper\n");
    fs::write(f.source.join(c::LIFECYCLE), helper).unwrap();
    fs::write(f.source.join("fault"), "none").unwrap();
    assert_eq!(f.run()["status"], "retired");
}

// --- #160 E11a second review (2f994fd) ----------------------------------

/// Review 2 H3: the tail removed the lane itself and its apply was killed
/// before `tail_done`: each removal's `tail_step` shows nothing of the
/// skeleton is left, so the lane is retired; without that record the
/// absence is left to an operator, not held for ever.
#[test]
fn a_lane_its_tail_removed_before_a_kill_is_retired_by_its_steps() {
    // Review 3 (M-2): the attempt records what its records show (the tail
    // stopped); the next pass finds the lane gone and settles it.
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "tail-root-gone").unwrap();
    let done = f.run();
    assert_eq!(done["apply_outcome"], "stopped_in_tail", "{done}");
    reopen(&f);
    let settled = read(&f.dir.join(SWEEP_SIDECAR)).unwrap();
    assert_eq!(settled["status"], "retired", "{settled}");
    assert_eq!(settled["retired_by"], "tail_steps");
    assert!(maintenance_hold(&f.dir, &f.task).is_none());

    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "tail-root-unproven").unwrap();
    f.run();
    reopen(&f);
    let settled = read(&f.dir.join(SWEEP_SIDECAR)).unwrap();
    assert_eq!(settled["status"], "kept", "{settled}");
    assert_eq!(settled["reason"], "task_lane_absent_unconfirmed");
    assert_eq!(settled["retry"], "operator");
    assert!(maintenance_hold(&f.dir, &f.task).is_none());
}

/// Review 2 H4: a continuation killed after its `tail_resume_intent` is
/// continued again, from the tail's own journal.
#[test]
fn a_continuation_killed_part_way_is_continued_again() {
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "tail-stop").unwrap();
    let first = f.run();
    assert_eq!(first["retry"], "tail");
    fs::write(f.source.join("fault"), "tail-resume-kill").unwrap();
    let killed = f.run();
    assert_eq!(killed["apply_outcome"], "stopped_in_tail", "{killed}");
    assert_eq!(killed["retry"], "tail");
    assert_eq!(killed["tail_journal"], first["tail_journal"]);
    fs::write(f.source.join("fault"), "none").unwrap();
    assert_eq!(f.run()["status"], "retired");
}

/// Review 2 M1: a lane held for an OS refusal is tried again once the entry
/// it stopped at changes; a hold nothing observable reopens waits for an
/// operator, without new attempts.
#[test]
fn a_hold_reopens_when_its_watched_entry_changes_and_otherwise_waits() {
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "noprogress").unwrap();
    let mut held = Value::Null;
    for _ in 0..NO_PROGRESS_HOLD_AFTER {
        held = f.run();
    }
    assert_eq!(held["retry"], "none", "{held}");
    assert_eq!(held["hold_watch"][0]["path"], "payload");
    assert_eq!(f.run(), held);
    let calls = f.calls("plan");
    fs::set_permissions(
        f.lane.join("payload"),
        <fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o600),
    )
    .unwrap();
    fs::write(f.source.join("fault"), "none").unwrap();
    assert_eq!(f.run()["status"], "retired");
    assert_eq!(f.calls("plan"), calls + 1);

    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "keep-owner").unwrap();
    let held = f.run();
    assert_eq!(held["retry"], "operator", "{held}");
    fs::write(f.source.join("fault"), "none").unwrap();
    assert_eq!(f.run(), held);
    assert_eq!(f.calls("plan"), 1);
}

/// Review 2 M6: a chain shorter than the open attempt recorded, or gone, is
/// held.
#[test]
fn a_truncated_or_removed_chain_is_held() {
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "progress").unwrap();
    for _ in 0..3 {
        f.run();
    }
    assert_eq!(
        read(&f.dir.join(INTENT)).unwrap()["archive_chain"]["lines"],
        2
    );
    let chain = f.dir.join(ARCHIVE_CHAIN);
    let bytes = fs::read(&chain).unwrap();
    let cut = bytes[..bytes.len() - 1]
        .iter()
        .rposition(|b| *b == b'\n')
        .unwrap();
    let held = || {
        let hold = maintenance_hold(&f.dir, &f.task).unwrap();
        assert!(
            hold.contains("maintenance_archive_chain_truncated"),
            "{hold}"
        );
    };
    fs::write(&chain, &bytes[..=cut]).unwrap();
    held();
    fs::remove_file(&chain).unwrap();
    held();
}

// --- #160 E11a third review (4d21b4a) -----------------------------------

fn set_hook(
    hook: &'static std::thread::LocalKey<std::cell::RefCell<Option<String>>>,
    phase: Option<&str>,
) {
    hook.with(|slot| *slot.borrow_mut() = phase.map(str::to_owned));
}
fn reopen(f: &Fixture) -> Vec<(String, Value)> {
    let store = FileTaskStore::open(f.store.root()).unwrap();
    super::super::super::reclaim_leftovers(&store, &f.config()).unwrap()
}

/// Review 3 M-2: a lane removed (`rm -rf`) between passes while an attempt
/// is open is no unresolved record: it is settled when the next attempt
/// would start, and a directory put in its place is left alone.
#[test]
fn a_lane_removed_between_passes_is_settled_by_the_next_pass() {
    // No tail: the absence is left to an operator, once.
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "progress").unwrap();
    assert_eq!(f.run()["retry"], "fresh_plan");
    fs::remove_dir_all(&f.lane).unwrap();
    assert!(maintenance_hold(&f.dir, &f.task).is_none());
    let records = reopen(&f);
    assert_ne!(records[0].1["status"], "held", "{records:?}");
    let settled = read(&f.dir.join(SWEEP_SIDECAR)).unwrap();
    assert_eq!(
        settled["reason"], "task_lane_absent_unconfirmed",
        "{settled}"
    );
    assert_eq!(settled["retry"], "operator");
    let plans = f.calls("plan");
    reopen(&f);
    assert_eq!(read(&f.dir.join(SWEEP_SIDECAR)).unwrap(), settled);
    assert_eq!(f.calls("plan"), plans);

    // A lane replaced by another directory: its own directory is gone, so
    // its records decide, and the other directory is never planned.
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "progress").unwrap();
    f.run();
    fs::remove_dir_all(&f.lane).unwrap();
    fs::create_dir(&f.lane).unwrap();
    fs::write(f.lane.join("payload"), "another").unwrap();
    assert!(maintenance_hold(&f.dir, &f.task).is_none());
    let plans = f.calls("plan");
    let settled = f.run();
    assert_eq!(
        settled["reason"], "task_lane_absent_unconfirmed",
        "{settled}"
    );
    assert_eq!(f.calls("plan"), plans);
    assert_eq!(fs::read(f.lane.join("payload")).unwrap(), b"another");
}

/// Review 3 L-3: the helper that planned is the one that applies; a helper
/// changed in between is planned afresh, nothing applied.
#[test]
fn a_helper_changed_between_plan_and_apply_is_not_applied() {
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "mutate-helper-in-plan").unwrap();
    let done = f.run();
    assert_eq!(done["apply_outcome"], "not_started", "{done}");
    assert_eq!(done["reason"], "helper_changed_since_plan");
    assert_eq!(done["retry"], "fresh_plan");
    assert_eq!(f.calls("apply"), 0);
}

/// Runs the operator's release tool on the fixture's Task.
fn release(f: &Fixture, reason: &str) -> std::process::Output {
    let script = f.source.join("release.py");
    fs::write(
        &script,
        include_str!("../../../scripts/kagiroi_task_lane_release.py"),
    )
    .unwrap();
    std::process::Command::new("/usr/bin/python3")
        .args(["-I", "-S"])
        .arg(&script)
        .args(["release", "--task-dir"])
        .arg(&f.dir)
        .args(["--reason", reason])
        .output()
        .unwrap()
}
fn release_tool(f: &Fixture, reason: &str) -> Value {
    let output = release(f, reason);
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"))
}

/// The supervisor's record of a lost phase's child, made to say that its
/// process group was not seen to end (`child_reaped: false`).
fn unconfirm(work: &Path, phase: &str) {
    let path = work.join(format!("{phase}.supervisor.json"));
    let mut raw = read(&path).unwrap();
    raw["child_reaped"] = json!(false);
    fs::write(&path, serde_json::to_vec(&raw).unwrap()).unwrap();
}
/// The shell waits on the pipe held by the test. Its builtin `read` does not
/// fork a sleeper that could briefly share the fixture's argv and then keep
/// Cargo's output pipe open after the fixture is reaped.
fn waiting_shell() -> std::process::Command {
    let mut command = std::process::Command::new("/bin/sh");
    command
        .args(["-c", "read line"])
        .stdin(std::process::Stdio::piped());
    command
}

/// One live process of this user that names the attempt's work in its argv.
fn decoy(path: &Path) -> std::process::Child {
    track_child(waiting_shell().arg(path).spawn().unwrap())
}

fn track_child(child: std::process::Child) -> std::process::Child {
    super::children::FIXTURE_PIDS.with(|pids| {
        if let Some(pids) = &mut *pids.borrow_mut() {
            pids.push(child.id() as i32);
        }
    });
    child
}

struct FixtureProcesses;

impl FixtureProcesses {
    fn new() -> Self {
        super::children::FIXTURE_PIDS.with(|pids| {
            assert!(
                pids.replace(Some(vec![std::process::id() as i32]))
                    .is_none()
            );
        });
        Self
    }
}

impl Drop for FixtureProcesses {
    fn drop(&mut self) {
        super::children::FIXTURE_PIDS.with(|pids| pids.take());
    }
}

/// Review 5 (L4), review 6 (§16.1): while the supervisor's record of a lost
/// child is not there and a process of the attempt is left, nothing is
/// recorded and the attempt waits (its hold names the process); once none
/// is, the child is recorded as ended and the attempt completed from what
/// it left.
#[test]
fn a_lost_child_is_recorded_once_none_of_it_is_left() {
    let _processes = FixtureProcesses::new();
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "progress").unwrap();
    set_hook(&LOSE_PROOF, Some("apply"));
    f.run();
    set_hook(&LOSE_PROOF, None);
    let attempt = read(&f.dir.join(INTENT)).unwrap()["attempt"]
        .as_str()
        .unwrap()
        .to_owned();
    let work = f.work();
    fs::remove_file(work.join("apply.supervisor.json")).unwrap();
    let mut running = decoy(&work.join("apply"));
    let _lock = crate::domain::run_lock(&f.dir).unwrap();
    assert!(!republish_unfinished_bounded(&f.dir, &f.task, &MaintenanceBudget::default()).unwrap());
    assert!(
        !f.dir
            .join(file_name(&attempt, "apply-interrupted.json"))
            .exists()
    );
    let hold = maintenance_hold(&f.dir, &f.task).unwrap();
    assert!(hold.contains("maintenance_child_running:"), "{hold}");
    running.kill().unwrap();
    running.wait().unwrap();
    assert!(republish_unfinished_bounded(&f.dir, &f.task, &MaintenanceBudget::default()).unwrap());
    let record = read(&f.dir.join(file_name(&attempt, "apply-interrupted.json"))).unwrap();
    assert_eq!(record["terminated_by"], "process_table", "{record}");
    let done = read(&f.dir.join(SWEEP_SIDECAR)).unwrap();
    assert_eq!(done["retry"], "fresh_plan", "{done}");
}

/// Review 6 (§16.1): a released attempt whose child was not known to have
/// ended (its supervisor's record says so) keeps its work; no new attempt
/// runs while a process of it is left (a hold whose key is that process),
/// and once none is, what it left is saved with the next attempt.
#[test]
fn a_released_attempt_waits_for_its_running_child() {
    let _processes = FixtureProcesses::new();
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "progress").unwrap();
    set_hook(&LOSE_PROOF, Some("apply"));
    f.run();
    set_hook(&LOSE_PROOF, None);
    let work = f.work();
    unconfirm(&work, "apply");
    reopen(&f);
    let held = read(&f.dir.join(SWEEP_SIDECAR)).unwrap();
    assert_eq!(held["retry"], "operator", "{held}");
    assert_eq!(held["work_retained"], true);
    assert!(work.is_dir());
    assert_eq!(
        release_tool(&f, "process group checked")["status"],
        "requested"
    );
    let mut running = decoy(&work.join("apply"));
    let plans = f.calls("plan");
    let waiting = f.run();
    assert_eq!(waiting["reason"], "task_lane_child_running", "{waiting}");
    assert_eq!(waiting["retry"], "none");
    assert_eq!(waiting["hold_processes"][0]["pid"], running.id());
    assert_eq!(f.calls("plan"), plans);
    assert!(work.is_dir());
    running.kill().unwrap();
    running.wait().unwrap();
    fs::write(f.source.join("fault"), "none").unwrap();
    assert_eq!(f.run()["status"], "retired");
    assert!(!work.is_dir());
    let intent = read(&f.dir.join(INTENT)).unwrap();
    assert!(
        intent["orphan_records"]["apply"]["journal"].is_object(),
        "{intent}"
    );
}

/// Review 5 (M2): a lane gone with its retirement released by an operator
/// is recorded gone and retired.
#[test]
fn a_lane_gone_after_a_release_is_retired() {
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "progress").unwrap();
    f.run();
    fs::remove_dir_all(&f.lane).unwrap();
    reopen(&f);
    assert_eq!(
        read(&f.dir.join(SWEEP_SIDECAR)).unwrap()["retry"],
        "operator"
    );
    assert_eq!(
        release_tool(&f, "lane removed by hand")["status"],
        "requested"
    );
    reopen(&f);
    let done = read(&f.dir.join(SWEEP_SIDECAR)).unwrap();
    assert_eq!(done["status"], "retired", "{done}");
    assert_eq!(done["retired_by"], "operator_release");
    assert!(maintenance_hold(&f.dir, &f.task).is_none());
}

/// Review 5 (L6): the release tool takes printable reasons only, and the
/// run lock only as the runtime makes it.
#[test]
fn the_release_tool_checks_its_reason_and_the_run_lock() {
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "keep-owner").unwrap();
    assert_eq!(f.run()["retry"], "operator");
    assert_eq!(
        release_tool(&f, "bidi \u{202e}override")["blocking_reason"],
        "reason_invalid"
    );
    let lock = f.dir.join("run.lock");
    fs::set_permissions(
        &lock,
        <fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o644),
    )
    .unwrap();
    assert_eq!(
        release_tool(&f, "fine")["blocking_reason"],
        "run_lock_identity_invalid"
    );
}

/// Review 4 (M1): saving a record again succeeds with the same bytes and is
/// a conflict with other bytes.
#[test]
fn a_record_saved_again_is_the_same_record_or_a_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("record.json");
    let budget = MaintenanceBudget::default();
    durable_new(&path, b"one", &budget).unwrap();
    durable_new(&path, b"one", &budget).unwrap();
    assert!(matches!(durable_new(&path, b"two", &budget),
        Err(TaskError::Rejected(reason)) if reason == "maintenance_record_conflict"));
    assert_eq!(fs::read(&path).unwrap(), b"one");
}

/// Review 4 (M2): attempts a passing cause stops in a row are spaced (from
/// `BACKOFF_BASE_MS`) and, past the cap, held for an operator (the cause has
/// nothing observable).
#[test]
fn passing_causes_in_a_row_are_spaced_and_then_held() {
    let f = Fixture::new(true);
    TRANSIENT_CAP.with(|cap| cap.set(2));
    fs::write(f.source.join("fault"), "kept").unwrap();
    let first = f.run();
    assert_eq!(first["transient"]["streak"], 1, "{first}");
    let attempt = first["attempt"].as_str().unwrap();
    let started: u64 = attempt.split('-').next().unwrap().parse().unwrap();
    assert_eq!(
        first["next_attempt_after_unix_ms"],
        started + BACKOFF_BASE_MS
    );
    // Before its time: no attempt, nothing recorded.
    BACKOFF_NOW.with(|now| now.set(Some(started + 1)));
    let deferred = f.run();
    assert_eq!(deferred["reason"], "deferred_backoff", "{deferred}");
    assert_eq!(f.calls("plan"), 1);
    assert_eq!(read(&f.dir.join(SWEEP_SIDECAR)).unwrap(), first);
    BACKOFF_NOW.with(|now| now.set(Some(u64::MAX / 2)));
    let held = f.run();
    assert_eq!(held["transient_exhausted"], true, "{held}");
    assert_eq!(held["retry"], "operator");
    assert_eq!(f.run(), held);
    assert_eq!(f.calls("plan"), 2);
}

/// Review 4 (release tool): only a held attempt is released; a request
/// pending is not repeated; an open attempt that does
/// not validate is archived unverified, with its tail carried on.
#[test]
fn the_release_tool_releases_only_holds_and_the_runtime_archives_what_does_not_validate() {
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "progress").unwrap();
    assert_eq!(f.run()["retry"], "fresh_plan");
    assert_eq!(
        release_tool(&f, "not held")["blocking_reason"],
        "attempt_not_held"
    );
    // An open attempt without its completion, which no pass can complete
    // (its saved plan was changed): released, archived unverified.
    fs::write(f.source.join("fault"), "tail-stop").unwrap();
    assert_eq!(f.run()["retry"], "tail");
    let done = read(&f.dir.join(SWEEP_SIDECAR)).unwrap();
    let attempt = done["attempt"].as_str().unwrap().to_owned();
    fs::remove_file(f.dir.join(SWEEP_SIDECAR)).unwrap();
    fs::write(f.dir.join(file_name(&attempt, "plan.json")), b"changed").unwrap();
    assert!(maintenance_hold(&f.dir, &f.task).is_some());
    let requested = release_tool(&f, "plan record damaged");
    assert_eq!(requested["status"], "requested", "{requested}");
    assert_eq!(
        release_tool(&f, "again")["blocking_reason"],
        "release_pending"
    );
    let _lock = crate::domain::run_lock(&f.dir).unwrap();
    assert!(release_pending_bounded(&f.dir, &f.task, &MaintenanceBudget::default()).unwrap());
    drop(_lock);
    let archived = read(&f.dir.join(file_name(&attempt, "completed-result.json"))).unwrap();
    assert_eq!(archived["released_unverified"], true, "{archived}");
    assert_eq!(archived["tail_journal"], done["tail_journal"]);
    let last = sealed(&f).last().unwrap().clone();
    assert_eq!(last["phase"], "done");
    assert_eq!(last["archived"]["verified"], false);
    assert!(maintenance_hold(&f.dir, &f.task).is_none());
    fs::write(f.source.join("fault"), "none").unwrap();
    assert_eq!(f.run()["status"], "retired");
}

/// #160 E11a review 9 (§20.2): the fault-injection matrix, run only by its
/// own gate (the `fault-matrix` feature).
#[cfg(feature = "fault-matrix")]
#[path = "lane_sweep_fault_tests.rs"]
mod fault;

/// Review 7 (§17 M1): the process table is read closed. A process of
/// another user (pid 1) is reported, not taken for absent; a work directory
/// named only in a process's environment is not its argument; a work
/// directory named through a symbolic link is found under either spelling.
#[test]
fn the_process_table_is_read_closed_and_by_arguments_only() {
    let _processes = FixtureProcesses::new();
    assert!(super::children::process(1).unwrap().is_some());
    let (_tmp, real, work) = canonical_work();
    let mut by_env = track_child(
        waiting_shell()
            .env("KAGIROI_TEST_WORK", &work)
            .spawn()
            .unwrap(),
    );
    let found = super::children::children(&[], &work).unwrap();
    by_env.kill().unwrap();
    by_env.wait().unwrap();
    assert_eq!(found, super::children::Children::Gone);
    let link = real.join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let linked = link.join("out/lane-sweep-1-2-3");
    for (argument, asked) in [(&work, &linked), (&linked, &work)] {
        let mut by_arg = decoy(argument);
        let found = super::children::children(&[], asked).unwrap();
        by_arg.kill().unwrap();
        by_arg.wait().unwrap();
        assert!(
            matches!(&found, super::children::Children::Running(running)
                if running.iter().any(|p| p.pid == by_arg.id() as i32)),
            "{found:?}"
        );
    }
}

/// A pid no process has now.
fn absent_pid() -> i32 {
    (90_000..99_999)
        .rev()
        .find(|pid| super::children::process(*pid).unwrap().is_none())
        .unwrap()
}
fn canonical_work() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let real = fs::canonicalize(tmp.path()).unwrap();
    let work = real.join("out/lane-sweep-1-2-3");
    fs::create_dir_all(&work).unwrap();
    (tmp, real, work)
}

/// Review 8 (§18 M1): the canary must see other processes known to run
/// (its parent and pid 1), not only itself.
#[test]
fn the_canary_must_see_other_processes() {
    let _processes = FixtureProcesses::new();
    let (_tmp, _real, work) = canonical_work();
    assert_eq!(
        super::children::children(&[], &work).unwrap(),
        super::children::Children::Gone
    );
    super::children::CANARY_PEERS.with(|peers| *peers.borrow_mut() = Some(vec![absent_pid()]));
    let found = super::children::children(&[], &work);
    super::children::CANARY_PEERS.with(|peers| *peers.borrow_mut() = None);
    let error = found.unwrap_err().to_string();
    assert!(error.starts_with("canary_peer_absent:"), "{error}");
}

/// Review 8 (§18 M2): a process whose arguments cannot be read is one of
/// the children (its pid and start time the key), never a table that
/// cannot be read.
#[test]
fn a_process_whose_arguments_cannot_be_read_is_a_candidate() {
    let _processes = FixtureProcesses::new();
    let (_tmp, real, work) = canonical_work();
    let mut other = decoy(&real.join("elsewhere"));
    super::children::UNREADABLE.with(|pid| pid.set(Some(other.id() as i32)));
    let found = super::children::children(&[], &work);
    super::children::UNREADABLE.with(|pid| pid.set(None));
    other.kill().unwrap();
    other.wait().unwrap();
    match found {
        Ok(super::children::Children::Running(running)) => {
            assert!(
                running.iter().any(|p| p.pid == other.id() as i32),
                "{running:?}"
            );
            assert!(running.iter().all(|p| p.start_us > 0), "{running:?}");
        }
        other => panic!("{other:?}"),
    }
}

/// Review 8 (§18 L4): an attempt id from an intent is used in a path only
/// in its own form (`<ms>-<pid>-<n>`).
#[test]
fn an_attempt_id_out_of_form_is_never_a_path() {
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "progress").unwrap();
    f.run();
    let victim = f.dir.join("victim");
    fs::create_dir_all(victim.join("kept")).unwrap();
    let mut intent = read(&f.dir.join(INTENT)).unwrap();
    intent["orphan_records"] = json!({"attempt": "x/../../victim"});
    fs::write(f.dir.join(INTENT), serde_json::to_vec(&intent).unwrap()).unwrap();
    let done = f.run();
    assert!(victim.join("kept").exists(), "{done}");
    assert_ne!(done["status"], "retired", "{done}");
    for bad in [
        "", "1-2", "1-2-3-4", "1-2-x", "../1-2-3", "1-2-3/..", "-1-2",
    ] {
        assert!(attempt_id(bad).is_err(), "{bad}");
    }
    assert_eq!(
        attempt_id("1794666123120-64671-75551").unwrap(),
        "1794666123120-64671-75551"
    );
}

// --- #160 E11a review 11 (DESIGN.md §21): payload retirement on the attempt contract

fn payload_pass(f: &Fixture) -> Value {
    let _lock = crate::domain::run_lock(&f.dir).unwrap();
    retire_payload_bounded(
        &f.store,
        &f.task,
        &f.root,
        &f.lane,
        &MaintenanceBudget::default(),
    )
}

/// §21.2-1: the kind is bound into the attempt's intent and its completion,
/// and a record of the other kind is a typed hold, never a quiet switch.
#[test]
fn the_kind_is_bound_into_the_records_and_a_mismatch_holds() {
    // A chain of the whole-lane kind (part way) does not take a payload pass.
    let f = Fixture::new(false);
    fs::write(f.source.join("fault"), "progress").unwrap();
    let kept = f.run();
    assert_eq!(kept["status"], "kept", "{kept}");
    let calls = (f.calls("plan"), f.calls("apply"));
    let held = payload_pass(&f);
    assert_eq!(held["status"], "held", "{held}");
    assert!(
        held["reason"]
            .as_str()
            .unwrap()
            .contains("maintenance_kind_mismatch"),
        "{held}"
    );
    assert_eq!((f.calls("plan"), f.calls("apply")), calls);
    // A record whose kind was changed after the fact does not validate.
    let f = Fixture::new(false);
    fs::write(f.source.join("fault"), "progress").unwrap();
    payload_pass(&f);
    let mut intent = read(&f.dir.join(INTENT)).unwrap();
    intent["kind"] = json!("task_lane_retire");
    fs::write(f.dir.join(INTENT), serde_json::to_vec(&intent).unwrap()).unwrap();
    let tampered = payload_pass(&f);
    assert_ne!(tampered["status"], "payload_retired", "{tampered}");
    assert!(maintenance_hold(&f.dir, &f.task).is_some());
}

// --- #160 E11a review 12 (DESIGN.md §22) ---------------------------------

/// Pins a real lane's original evidence as the runtime's reuse retention
/// does (`.git/kagiroi/gate-reuse-pins.v1.json` and its lock), with a pin
/// store whose dispatch ended: the shapes the real payload helper checks
/// (synthetic records, as in scripts/tests: issuing a production pin also
/// runs the strict history reader).
const PIN_LANE: &str = r#"import hashlib,json,os,subprocess,sys,importlib.util
from pathlib import Path
source,lane,store=sys.argv[1],Path(sys.argv[2]),Path(sys.argv[3])
spec=importlib.util.spec_from_file_location('lifecycle',source+'/scripts/kagiroi_storage_lifecycle.py')
L=importlib.util.module_from_spec(spec); spec.loader.exec_module(L)
backend,api=L.reuse_retention_backend()
def git(*args):
 return subprocess.run(['git',*args],cwd=lane,check=True,capture_output=True,text=True).stdout.strip()
policy=lane/'xtask/support/broker-policy.v1.json'
policy.parent.mkdir(parents=True,exist_ok=True); policy.write_text('{"fixture":true}\n')
git('add','xtask/support/broker-policy.v1.json')
tree=git('write-tree')
record=lane/'out/reactor/cycle/record.json'
record.parent.mkdir(parents=True,exist_ok=True); record.write_text('{"gate": "ok"}\n')
task='task-pin00001'
(store/'.maintenance').mkdir(parents=True); (store/task).mkdir()
raw=json.dumps({'schema':'kagiroi.autogenesis.gate_reuse_original.v1','binding':{'source_generation':'sha256:'+'a'*64}}).encode()
(store/task/'original.json').write_bytes(raw)
key=hashlib.sha256(raw).hexdigest()
ref={'store_identity_sha256':'sha256:'+'b'*64,'task_id':task,'record':{'name':'original.json','sha256':key,'bytes':len(raw)}}
ended={'task_id':task,'generation':1,'reason':'run_ended','at_unix_ms':1,'reserved_bytes':65536,'last_owned_bytes':0,'last_measure':'complete'}
L.write_json(store/'.maintenance/storage-ledger.v1.json',{'schema':'kagiroi.task.storage_ledger.v1','revision':2,'reservations':[],'released':[ended]})
nodes=[]
for path in (policy,record):
 st=path.stat()
 nodes.append({'relative_path':str(path.relative_to(lane)),'kind':'file','device':st.st_dev,'inode':st.st_ino,'mode':st.st_mode&0o7777,'logical_bytes':st.st_size,'allocated_bytes':st.st_blocks*512,'sha256':hashlib.sha256(path.read_bytes()).hexdigest()})
pin={'store':backend.identity(store,api),'owner':{'task_id':task,'generation':1,'owner_nonce':'nonce','ledger_revision':1},'original':ref,'cycle':{'workspace':str(lane),'source_generation':'sha256:'+'a'*64,'candidate_tree':tree,'object_format':git('rev-parse','--show-object-format')},'required_nodes':nodes,'source_commit':git('rev-parse','HEAD'),'allocated_file_bytes':sum(n['allocated_bytes'] for n in nodes)}
L.write_json(lane/backend.INDEX,{'schema':backend.SCHEMA,'lane':backend.identity(lane,api),'revision':1,'originals':{key:pin},'consumers':{},'proof_deletion_permitted':False})
(lane/backend.LOCK).touch(mode=0o600)
"#;

/// A real Task lane (`real_lane`) whose original evidence is pinned for
/// reuse: what the payload kind retires (#195, #160 E11a §22).
fn real_payload_lane(files: usize) -> RealLane {
    let real = real_lane(files);
    let store = real.f.root.parent().unwrap().join("pin-store");
    let output = std::process::Command::new("/usr/bin/python3")
        .args(["-I", "-c", PIN_LANE])
        .arg(&real.f.source)
        .arg(&real.f.lane)
        .arg(&store)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", &real.f.source)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    real
}

fn payload_run(f: &Fixture, budget: &MaintenanceBudget) -> Value {
    let _lock = crate::domain::run_lock(&f.dir).unwrap();
    retire_payload_bounded(&f.store, &f.task, &f.root, &f.lane, budget)
}

/// §22.1 (H1): through the runtime and the real helper, the payload of a
/// lane whose evidence is pinned for reuse goes in one apply, the pinned
/// evidence kept. (Its bounds are tested with the helper itself, in
/// scripts/tests/kagiroi_storage_lifecycle_test.py.)
#[test]
fn a_payload_within_the_plan_budget_is_retired_in_one_apply_by_the_real_helper() {
    let RealLane { f, .. } = real_payload_lane(200);
    let budget = reservation_budget(MaintenanceLimits {
        max_duration: std::time::Duration::from_secs(120),
        ..MaintenanceLimits::default()
    });
    let done = payload_run(&f, &budget);
    assert_eq!(done["status"], "payload_retired", "{done}");
    assert!(f.lane.join("out/reactor/cycle/record.json").is_file());
    assert!(f.lane.join("xtask/support/broker-policy.v1.json").is_file());
    assert!(!f.lane.join("out/cargo").exists());
    assert!(maintenance_hold(&f.dir, &f.task).is_none());
}

/// §22.2: a payload apply that removed part of the payload (the fixture's
/// `progress`) is kept awaiting the whole lane; no payload attempt follows
/// it. §22.3: the Task's closeout closes that chain and retires the lane in
/// a new whole-lane chain.
#[test]
fn the_closeout_supersedes_a_payload_chain_and_retires_the_whole_lane() {
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "progress").unwrap();
    let budget = MaintenanceBudget::default();
    let done = payload_run(&f, &budget);
    assert_eq!(
        done["reason"], "payload_partial_awaiting_whole_lane",
        "{done}"
    );
    assert_eq!(done["retry"], "none", "{done}");
    assert_eq!(done["partial_effect_possible"], true);
    assert_eq!(payload_run(&f, &budget), done);
    assert_eq!((f.calls("plan"), f.calls("apply")), (1, 1));
    fs::write(f.source.join("fault"), "none").unwrap();
    let closed = f.run();
    assert_eq!(closed["status"], "retired", "{closed}");
    assert!(!f.lane.exists());
    let chain = sealed(&f);
    assert!(
        chain
            .iter()
            .any(|line| line["kind"] == "superseded_by_whole_lane"
                && line["superseded_attempt"] == done["attempt"]),
        "{chain:?}"
    );
    assert!(maintenance_hold(&f.dir, &f.task).is_none());
    // A payload pass after the whole lane's chain began holds (one kind a
    // chain; the closeout's supersession goes one way only).
    assert_ne!(payload_run(&f, &budget)["status"], "payload_retired");
}

/// §22.3: an open payload attempt without its completion is resolved first
/// from its records; one that its records do not resolve stays a typed
/// hold: no supersession, no new chain, the lane kept.
#[test]
fn the_closeout_resolves_an_open_payload_attempt_before_superseding_it() {
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "progress").unwrap();
    let done = payload_run(&f, &MaintenanceBudget::default());
    let attempt = done["attempt"].as_str().unwrap().to_owned();
    fs::remove_file(f.dir.join(SWEEP_SIDECAR)).unwrap();
    fs::write(f.dir.join(file_name(&attempt, "plan.json")), b"changed").unwrap();
    let intent = fs::read(f.dir.join(INTENT)).unwrap();
    fs::write(f.source.join("fault"), "none").unwrap();
    let held = f.run();
    assert_eq!(held["status"], "held", "{held}");
    assert_eq!(fs::read(f.dir.join(INTENT)).unwrap(), intent);
    assert!(
        !sealed(&f)
            .iter()
            .any(|line| line["kind"] == "superseded_by_whole_lane")
    );
    assert!(f.lane.exists());
}

/// §22.4 (L1): a finished payload retirement whose lane was replaced is
/// held by either kind's pass.
#[test]
fn a_payload_retirement_whose_lane_was_replaced_is_held() {
    let f = Fixture::new(true);
    let budget = MaintenanceBudget::default();
    let done = payload_run(&f, &budget);
    assert_eq!(done["status"], "payload_retired", "{done}");
    fs::rename(&f.lane, f.root.join("moved")).unwrap();
    fs::create_dir(&f.lane).unwrap();
    for record in [payload_run(&f, &budget), f.run()] {
        assert_eq!(record["status"], "held", "{record}");
        assert!(
            record["reason"]
                .as_str()
                .unwrap()
                .contains("maintenance_retired_lane_state_mismatch"),
            "{record}"
        );
    }
}

// --- #160 E11a review 13 (DESIGN.md §23) ---------------------------------

/// A payload attempt whose apply child was killed and whose supervisor's
/// record of its end was lost: held for an operator, its work kept
/// (`work_retained`).
fn payload_child_end_unconfirmed(f: &Fixture) -> Value {
    fs::write(f.source.join("fault"), "progress-once").unwrap();
    set_hook(&LOSE_PROOF, Some("apply"));
    payload_pass(f);
    set_hook(&LOSE_PROOF, None);
    unconfirm(&f.work(), "apply");
    let held = payload_pass(f);
    assert_eq!(held["retry"], "operator", "{held}");
    assert_eq!(held["work_retained"], true, "{held}");
    held
}
fn superseded_lines(f: &Fixture) -> Vec<Value> {
    sealed(f)
        .into_iter()
        .filter(|line| line["kind"] == "superseded_by_whole_lane")
        .collect()
}

// --- #160 E11a review 14 (DESIGN.md §24) ---------------------------------

/// §24.1 (H1): an absence of the lane recorded for the payload chain (the
/// lane replaced since) and not released: the closeout's whole-lane passes
/// wait for an operator, pass after pass, with no supersession; the release
/// tool can release it, and after the release the lane is compared again
/// (still another directory: recorded again, never superseded).
#[test]
fn a_replaced_lane_awaits_a_release_pass_after_pass_and_is_never_superseded() {
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "progress").unwrap();
    payload_pass(&f);
    fs::rename(&f.lane, f.root.join("moved")).unwrap();
    fs::create_dir(&f.lane).unwrap();
    fs::write(f.lane.join("other"), "another directory").unwrap();
    fs::write(f.source.join("fault"), "none").unwrap();
    let first = f.run();
    let recorded = read(&f.dir.join(INTENT)).unwrap();
    assert_eq!(recorded["phase"], "lane_absent", "{first}");
    assert_eq!(recorded["kind"], "task_lane_payload_retire");
    let again = f.run();
    assert_ne!(again["status"], "retired", "{again}");
    assert_eq!(read(&f.dir.join(INTENT)).unwrap(), recorded);
    assert_eq!(
        release_tool(&f, "the lane was replaced")["status"],
        "requested"
    );
    let after = f.run();
    assert_ne!(after["status"], "retired", "{after}");
    assert!(superseded_lines(&f).is_empty(), "{after}");
    assert_eq!(
        fs::read(f.lane.join("other")).unwrap(),
        b"another directory"
    );
    assert_eq!(
        f.calls("apply"),
        1,
        "no whole-lane apply on the other directory"
    );
}

/// §24.2 (M1), §25.3: the supersession stopped before its closing line,
/// then inside the removal of the orphan's work after it: each next pass
/// goes on, one line is written, and the orphan's records are kept.
#[test]
fn a_supersession_stopped_after_its_line_resumes_without_a_second_line() {
    // The fixture has no extra live child. Check its recorded processes
    // without depending on readable argv for every other job on the host.
    let _processes = FixtureProcesses::new();
    let f = Fixture::new(true);
    let held = payload_child_end_unconfirmed(&f);
    let attempt = held["attempt"].as_str().unwrap().to_owned();
    let work = f.dir.join("out").join(format!("lane-sweep-{attempt}"));
    fs::write(f.source.join("fault"), "none").unwrap();
    for (at, lines) in [("after_ingest", 0), ("mid_removal", 1)] {
        SUPERSEDE_STOP.with(|stop| *stop.borrow_mut() = Some(at));
        let stopped = f.run();
        SUPERSEDE_STOP.with(|stop| *stop.borrow_mut() = None);
        assert_eq!(stopped["status"], "held", "{stopped}");
        assert!(
            stopped["reason"]
                .as_str()
                .unwrap()
                .contains(&format!("injected_supersede_stop:{at}")),
            "{stopped}"
        );
        assert_eq!(superseded_lines(&f).len(), lines);
        assert!(work.is_dir());
        assert!(
            f.dir
                .join(file_name(&attempt, "apply-orphan-journal.jsonl"))
                .is_file()
        );
    }
    let archived = read(&f.dir.join(file_name(&attempt, "completed-result.json"))).unwrap();
    assert_eq!(archived["status"], "kept", "{archived}");
    assert_eq!(f.run()["status"], "retired");
    let lines = superseded_lines(&f);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0]["orphan_records"]["apply"]["journal"].is_object());
    assert!(!work.exists());
}

/// §24.2 (M1): while a process of the payload attempt is left, the
/// supersession holds (`child_running`); the pass after it ended supersedes.
#[test]
fn a_child_running_holds_the_supersession_until_it_ends() {
    let _processes = FixtureProcesses::new();
    let f = Fixture::new(true);
    let held = payload_child_end_unconfirmed(&f);
    let attempt = held["attempt"].as_str().unwrap().to_owned();
    let work = f.dir.join("out").join(format!("lane-sweep-{attempt}"));
    fs::write(f.source.join("fault"), "none").unwrap();
    let mut child = decoy(&work);
    let waiting = f.run();
    assert_eq!(waiting["status"], "held", "{waiting}");
    assert!(
        waiting["reason"]
            .as_str()
            .unwrap()
            .contains("child_running"),
        "{waiting}"
    );
    assert!(superseded_lines(&f).is_empty());
    child.kill().unwrap();
    child.wait().unwrap();
    let after_wait = f.run();
    assert_eq!(
        after_wait["status"], "retired",
        "after the decoy was reaped: {after_wait}"
    );
    let lines = superseded_lines(&f);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["children_confirmed_by"], "process_table");
}

/// §24.3 (L1), §24.4 (L2): the reader checks the closing line's fields:
/// how the children's end was confirmed and with what, its flags, its
/// evidence root an absolute path (any: the store's root may move), and the
/// attempt it names: never the chain's first line, nor after a release still
/// pending.
#[test]
fn the_reader_checks_a_supersession_lines_fields_and_place() {
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "progress").unwrap();
    payload_pass(&f);
    fs::write(f.source.join("fault"), "none").unwrap();
    assert_eq!(f.run()["status"], "retired");
    let chain = fs::read(f.dir.join(ARCHIVE_CHAIN)).unwrap();
    let lines = sealed(&f);
    let at = lines
        .iter()
        .position(|line| line["kind"] == "superseded_by_whole_lane")
        .unwrap();
    let good = lines[at].clone();
    // The chain up to the line before it, then a changed copy of the line.
    let rewrite = |change: &dyn Fn(&mut Value)| -> bool {
        let mut prefix = Vec::new();
        for raw in chain.split_inclusive(|b| *b == b'\n').take(at) {
            prefix.extend_from_slice(raw);
        }
        fs::write(f.dir.join(ARCHIVE_CHAIN), &prefix).unwrap();
        let end = chain_read(&f.dir, None, &MaintenanceBudget::default())
            .unwrap()
            .end;
        let mut line = good.clone();
        for key in ["schema", "seq", "prev"] {
            line.as_object_mut().unwrap().remove(key);
        }
        change(&mut line);
        append_chain(&f.dir, &end, line, &MaintenanceBudget::default()).unwrap();
        let ok = chain_read(&f.dir, None, &MaintenanceBudget::default()).is_ok();
        fs::write(f.dir.join(ARCHIVE_CHAIN), &chain).unwrap();
        ok
    };
    assert!(rewrite(&|_| {}));
    assert!(rewrite(
        &|line| line["evidence_root"] = json!("/moved/store/task")
    ));
    // The attempt is the one the chain's head archived; the lane identity
    // is the one it recorded.
    for (field, value) in [
        ("superseded_attempt", json!("1-2-3")),
        ("children_confirmed_ended", json!(false)),
        ("children_confirmed_by", json!("guess")),
        ("orphan_records", json!("records")),
        ("acceptance_eligible", json!(true)),
        ("evidence_root", json!("relative/root")),
        ("lane_identity", json!("dev:ino")),
    ] {
        assert!(!rewrite(&|line| line[field] = value.clone()), "{field}");
    }
    // The chain's first line.
    let tmp = tempfile::tempdir().unwrap();
    let mut first = good.clone();
    for key in ["schema", "seq", "prev"] {
        first.as_object_mut().unwrap().remove(key);
    }
    append_chain(
        tmp.path(),
        &chain_state_empty(),
        first,
        &MaintenanceBudget::default(),
    )
    .unwrap();
    assert!(chain_read(tmp.path(), None, &MaintenanceBudget::default()).is_err());
    // Right after a release still pending (`phase: intent`).
    let tmp = tempfile::tempdir().unwrap();
    let end = append_chain(
        tmp.path(),
        &chain_state_empty(),
        json!({"kind":"operator_release","phase":"intent",
            "released_attempt":good["superseded_attempt"],"reason":"r",
            "authorization_mode":"operator_release"}),
        &MaintenanceBudget::default(),
    )
    .unwrap();
    let mut after = good.clone();
    for key in ["schema", "seq", "prev"] {
        after.as_object_mut().unwrap().remove(key);
    }
    append_chain(tmp.path(), &end, after, &MaintenanceBudget::default()).unwrap();
    assert!(chain_read(tmp.path(), None, &MaintenanceBudget::default()).is_err());
}

// --- #160 E11a round 18 (DESIGN.md §28.1) --------------------------------

/// An attempt whose apply child's end was not confirmed, released by an
/// operator (its work kept, `work_retained`), and a decoy that stands for
/// that child still running.
fn released_with_child_unconfirmed(f: &Fixture) -> (String, PathBuf) {
    fs::write(f.source.join("fault"), "progress").unwrap();
    set_hook(&LOSE_PROOF, Some("apply"));
    f.run();
    set_hook(&LOSE_PROOF, None);
    let work = f.work();
    let attempt = read(&f.dir.join(INTENT)).unwrap()["attempt"]
        .as_str()
        .unwrap()
        .to_owned();
    unconfirm(&work, "apply");
    reopen(&f);
    let held = read(&f.dir.join(SWEEP_SIDECAR)).unwrap();
    assert_eq!(held["work_retained"], true, "{held}");
    assert_eq!(
        release_tool(f, "process group checked")["status"],
        "requested"
    );
    assert!(work.join("apply").join("journal.jsonl").is_file());
    (attempt, work)
}

/// §28.1 (P1): a lane gone or replaced while the child of the attempt
/// before is not known to have ended. Through the runner's closeout: while
/// the child is left, no attempt records the lane's absence, and neither
/// the work nor what the child left goes; once the child has ended, what it
/// left is saved and named, and the closeout reclaims the scratch.
#[test]
fn a_lane_gone_or_replaced_keeps_the_work_of_a_child_not_known_to_have_ended() {
    let _processes = FixtureProcesses::new();
    for replaced in [false, true] {
        let f = Fixture::new(true);
        let (attempt, work) = released_with_child_unconfirmed(&f);
        let journal = work.join("apply").join("journal.jsonl");
        let mut running = decoy(&work.join("apply"));
        fs::rename(&f.lane, f.root.join("moved")).unwrap();
        if replaced {
            fs::create_dir(&f.lane).unwrap();
            fs::write(f.lane.join("other"), "another directory").unwrap();
        }
        let (plans, applies) = (f.calls("plan"), f.calls("apply"));
        let records = reopen(&f);
        assert_eq!(records[0].1["status"], "held", "{replaced}: {records:?}");
        assert!(work.is_dir(), "{replaced}: the work stays: {records:?}");
        assert!(journal.is_file(), "{replaced}: the child's journal stays");
        assert!(sweep_work_retained(&f.dir), "{replaced}");
        assert!(
            !present(&f.dir.join(INTENT)).unwrap(),
            "{replaced}: no attempt while the child is left"
        );
        running.kill().unwrap();
        running.wait().unwrap();
        let records = reopen(&f);
        let intent = read(&f.dir.join(INTENT))
            .unwrap_or_else(|error| panic!("{replaced}: {error}; pass: {records:?}"));
        assert_eq!(intent["phase"], "lane_absent", "{replaced}: {intent}");
        assert_eq!(intent["orphan_records"]["attempt"], attempt.as_str());
        assert_eq!(
            intent["orphan_records"]["work"],
            work.to_str().unwrap(),
            "{intent}"
        );
        let saved: ArtifactRefV1 =
            serde_json::from_value(intent["orphan_records"]["apply"]["journal"].clone())
                .unwrap_or_else(|_| panic!("{replaced}: {intent}"));
        assert_eq!(
            saved.name,
            file_name(&attempt, "apply-orphan-journal.jsonl")
        );
        MaintenanceBudget::default()
            .verify_ref(&f.dir, &saved)
            .unwrap();
        assert!(!work.exists(), "{replaced}: {records:?}");
        assert!(!sweep_work_retained(&f.dir), "{replaced}");
        assert!(
            !f.dir.join("out").exists(),
            "{replaced}: the closeout reclaims the scratch: {records:?}"
        );
        assert_eq!((f.calls("plan"), f.calls("apply")), (plans, applies));
    }
}

/// §28.1 (P1): the Task's scratch reclaim looks at every duty to keep a
/// work directory the chain left unresolved, not the newest completion
/// only: an archived attempt whose child's end was not confirmed keeps its
/// work under a newer attempt that took in nothing of it.
#[test]
fn a_retained_work_under_a_newer_attempt_is_kept() {
    let f = Fixture::new(true);
    let (_attempt, work) = released_with_child_unconfirmed(&f);
    {
        let _lock = crate::domain::run_lock(&f.dir).unwrap();
        assert!(release_pending_bounded(&f.dir, &f.task, &MaintenanceBudget::default()).unwrap());
    }
    assert!(work.is_dir());
    assert!(sweep_work_retained(&f.dir));
    // A newer attempt, open and completed, that names nothing of it.
    fs::write(
        f.dir.join(INTENT),
        serde_json::to_vec(&json!({"attempt":"1-2-3","phase":"lane_absent"})).unwrap(),
    )
    .unwrap();
    fs::write(
        f.dir.join(SWEEP_SIDECAR),
        serde_json::to_vec(&json!({"attempt":"1-2-3","status":"kept","work_retained":false}))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(sweep_work_hold(&f.dir), Some(WORK_CHILD_UNCONFIRMED));
}

// --- #160 E11a round 19 (DESIGN.md §29) --------------------------------

/// §29.3 (L2): a work directory no record names is kept by the Task's
/// closeout under `lane_maintenance_work_unnamed`, apart from a child whose
/// end is unconfirmed, and never removed by itself; once an operator moved
/// it away, the closeout reclaims the scratch.
#[test]
fn a_work_no_record_names_is_held_apart_and_never_removed() {
    let f = Fixture::new(true);
    let work = f.dir.join("out/lane-sweep-9-9-9");
    fs::create_dir_all(&work).unwrap();
    fs::write(work.join("left"), "what an operator looks at").unwrap();
    let records = reopen(&f);
    assert_eq!(records[0].1["status"], "held", "{records:?}");
    assert_eq!(records[0].1["reason"], WORK_UNNAMED, "{records:?}");
    assert!(work.join("left").is_file());
    // The operator's step (runbook): looked at, no process names it, moved
    // out of the Task's scratch.
    fs::rename(&work, f.root.join("moved-work")).unwrap();
    let records = reopen(&f);
    assert_ne!(records[0].1["status"], "held", "{records:?}");
    assert!(!f.dir.join("out").exists(), "{records:?}");
}

// --- #160 E11a round 21 (DESIGN.md §31) --------------------------------

/// The pin #239's gate seed (#259) leaves in a lane it claims.
const SEED_CLAIMS: &str = ".git/kagiroi/gate-seed-claims.v1.json";

/// §31: a lane a gate seed's claim pins is kept by the helper
/// (`gate_seed_claim_pinned`, or a form of it after `:`) for both kinds of
/// retirement. Such a keep is held on its key (`retry: none`): no attempt is
/// added and no child runs while the pin is there; once the pin is gone,
/// the next pass looks again and the retirement goes on.
#[test]
fn a_lane_a_gate_seed_claims_is_held_until_the_claim_is_gone() {
    let reason = "gate_seed_claim_pinned:close_failed:EIO";
    for payload in [false, true] {
        let f = Fixture::new(true);
        let pass = |f: &Fixture| if payload { payload_pass(f) } else { f.run() };
        let pin = seed_pin(&f);
        fs::write(&pin, b"{}").unwrap();
        fs::write(f.source.join("seed-claim"), reason).unwrap();
        fs::write(f.source.join("fault"), "keep-seed-claim").unwrap();
        let held = pass(&f);
        assert_eq!(held["status"], "kept", "{payload}: {held}");
        assert_eq!(held["retry"], "none", "{payload}: {held}");
        assert!(
            held["reason"].as_str().unwrap_or_default().contains(reason),
            "{payload}: {held}"
        );
        let plans = f.calls("plan");
        assert_eq!(pass(&f)["retry"], "none", "{payload}");
        assert_eq!((f.calls("plan"), f.calls("apply")), (plans, 0));
        // The claim goes: the next pass looks again and goes on.
        fs::remove_file(&pin).unwrap();
        fs::write(f.source.join("fault"), "none").unwrap();
        let retired = if payload {
            "payload_retired"
        } else {
            "retired"
        };
        assert_eq!(settled(pass, &f)["status"], retired, "{payload}");
    }
}
/// Passes until the retirement is recorded, at most four.
fn settled(pass: impl Fn(&Fixture) -> Value, f: &Fixture) -> Value {
    let mut done = pass(f);
    for _ in 0..3 {
        if done["status"] != "kept" {
            break;
        }
        done = pass(f);
    }
    done
}

// --- #160 E11a round 22 (DESIGN.md §32) --------------------------------

/// §32.2 (review L1), §32.4 (P1-2), §32.5 (P1-B): a tail's records close a
/// lane's retirement only when they show every entry gone and its root
/// removed through the tombstone its `tail_intent` named: not with the
/// root's step missing, without a tombstone (contract v1), with another, or
/// with the root found absent (a lane renamed away from outside).
#[test]
fn a_tail_closes_by_its_records_only_with_its_root_removed() {
    let line = |value: Value| format!("{value}\n");
    let intent = |root: Value| {
        line(json!({"phase":"tail_intent","entries":[{"path":"payload","type":"file"},root]}))
    };
    let named = intent(json!({"path":"","type":"directory","tombstone":TOMB}));
    let unnamed = intent(json!({"path":"","type":"directory"}));
    let payload = line(json!({"phase":"tail_step","path":"payload"}));
    let payload_absent = line(json!({"phase":"tail_step","path":"payload","state":"absent"}));
    let root = line(json!({"phase":"tail_step","path":"","tombstone":TOMB}));
    let root_v1 = line(json!({"phase":"tail_step","path":""}));
    let root_other = line(json!({"phase":"tail_step","path":"","tombstone":".lane.retire-ff"}));
    let root_absent = line(json!({"phase":"tail_step","path":"","state":"absent"}));
    for (case, closes, parts) in [
        ("whole", true, vec![&named, &payload, &root]),
        (
            "an entry gone before",
            true,
            vec![&named, &payload_absent, &root],
        ),
        ("no root step", false, vec![&named, &payload]),
        ("an entry's step missing", false, vec![&named, &root]),
        ("a v1 root step", false, vec![&named, &payload, &root_v1]),
        (
            "another tombstone",
            false,
            vec![&named, &payload, &root_other],
        ),
        (
            "the root absent",
            false,
            vec![&named, &payload, &root_absent],
        ),
        ("no tombstone named", false, vec![&unnamed, &payload, &root]),
    ] {
        let journal: String = parts.into_iter().map(String::as_str).collect();
        assert_eq!(
            whole_lane_closed(&[journal.as_bytes()]).unwrap(),
            closes,
            "{case}"
        );
    }
}

/// The tombstone the records of these tests name (§32.5).
const TOMB: &str = ".lane.retire-0123456789abcdef0123456789abcdef";

/// §32.2: a tail killed after every entry but the root, and the lane then
/// renamed away from outside: its records do not show the root removed, so
/// the lane gone is not recorded as retired (`task_lane_absent_unconfirmed`).
#[test]
fn a_renamed_lane_whose_tail_did_not_remove_its_root_is_not_retired() {
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "tail-root-unstepped").unwrap();
    f.run();
    assert!(f.lane.is_dir());
    fs::rename(&f.lane, f.root.join("renamed-away")).unwrap();
    fs::write(f.source.join("fault"), "none").unwrap();
    let mut history = Vec::new();
    for _ in 0..3 {
        history.push(reopen(&f));
    }
    let done = read(&f.dir.join(SWEEP_SIDECAR)).unwrap();
    assert_ne!(done["status"], "retired", "{done} {history:?}");
    assert_eq!(done["reason"], "task_lane_absent_unconfirmed", "{done}");
}

/// The pin a gate seed's claim leaves, made in `f`'s lane (§32.3).
fn seed_pin(f: &Fixture) -> PathBuf {
    let pin = f.lane.join(SEED_CLAIMS);
    fs::create_dir_all(pin.parent().unwrap()).unwrap();
    pin
}
/// §32.3: the runtime itself, without the helper, holds a lane a gate seed
/// claims, right before it starts the apply child: a claim that appears
/// after the plan (here made by the plan child), and a claim that cannot be
/// checked (`.git/kagiroi` unreadable). No apply child runs and no attempt
/// follows while it lasts; once it is gone, the retirement goes on.
#[test]
fn the_runtime_holds_a_lane_a_gate_seed_claims_before_its_apply() {
    let mode = <fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode;
    for unverifiable in [false, true] {
        let f = Fixture::new(true);
        let pin = seed_pin(&f);
        let kagiroi = pin.parent().unwrap().to_path_buf();
        if unverifiable {
            fs::set_permissions(&kagiroi, mode(0o000)).unwrap();
        } else {
            fs::write(f.source.join("fault"), "plan-places-seed-claim").unwrap();
        }
        let held = f.run();
        assert_eq!(held["status"], "kept", "{unverifiable}: {held}");
        assert!(
            held["reason"]
                .as_str()
                .unwrap_or_default()
                .contains("gate_seed_claim_pinned"),
            "{unverifiable}: {held}"
        );
        let plans = f.calls("plan");
        assert_eq!(f.run()["retry"], "none", "{unverifiable}");
        assert_eq!(
            (f.calls("plan"), f.calls("apply")),
            (plans, 0),
            "{unverifiable}: no apply child, no further attempt"
        );
        // The claim goes (or can be checked again, and is not there).
        fs::set_permissions(&kagiroi, mode(0o700)).unwrap();
        fs::remove_file(&pin).ok();
        fs::write(f.source.join("fault"), "none").unwrap();
        assert_eq!(settled(Fixture::run, &f)["status"], "retired");
    }
}

// --- #160 E11a §32.4 (PR #258 review: P1-2, P2-1, durability) ----------

/// The tombstone the fixture helper renames `f`'s lane's root to (§32.5).
#[cfg(target_os = "macos")]
fn fixture_tombstone(f: &Fixture) -> PathBuf {
    let name = f.lane.file_name().unwrap().to_str().unwrap();
    f.root.join(format!(".{name}.retire-{}", "f".repeat(32)))
}
/// §32.5 (P1-A): a tail killed right after its root's rename to its
/// tombstone (the lane's path empty): the next pass puts the root back
/// under the lane's name (it is the recorded directory, and the child has
/// ended), and a later pass continues the tail to `retired`, the root
/// removed through the same tombstone. Nothing is left, and nothing other
/// than the lane is removed. Only where the no-replace rename is measured
/// (macOS `renameatx_np`, §32.5); elsewhere the restore is refused (below).
#[cfg(target_os = "macos")]
#[test]
fn a_tail_killed_after_its_roots_rename_is_continued_from_its_tombstone() {
    let f = Fixture::new(true);
    let before = identity(&f.lane).unwrap();
    let tombstone = fixture_tombstone(&f);
    fs::write(f.source.join("fault"), "tail-root-renamed-kill").unwrap();
    let first = f.run();
    assert_eq!(first["apply_outcome"], "stopped_in_tail", "{first}");
    assert_eq!(first["retry"], "tail", "{first}");
    assert!(!f.lane.exists());
    assert_eq!(identity(&tombstone).unwrap(), before);
    fs::write(f.source.join("fault"), "none").unwrap();
    let restored = reopen(&f);
    assert_eq!(identity(&f.lane).unwrap(), before, "{restored:?}");
    assert!(!tombstone.exists());
    let mut history = Vec::new();
    for _ in 0..3 {
        history.push(reopen(&f));
        if !f.lane.exists() {
            break;
        }
    }
    let done = read(&f.dir.join(SWEEP_SIDECAR)).unwrap();
    assert_eq!(done["status"], "retired", "{done} {history:?}");
    assert!(!f.lane.exists());
    assert!(!tombstone.exists());
    assert!(maintenance_hold(&f.dir, &f.task).is_none());
}

/// §32.5 (P1-B): an apply that exited 0 saying the lane retired, whose
/// records show no removal of its root, is not a retirement on any path: not when the pass completes
/// it, not when a later pass rebuilds a completion whose publication never
/// happened (`republish_unfinished_bounded`, then `finish`). The lane,
/// renamed away, stays where it is.
#[test]
fn an_exit_zero_apply_without_its_roots_removal_is_not_retired() {
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "exit0-root-unstepped").unwrap();
    let first = f.run();
    assert_ne!(first["status"], "retired", "{first}");
    assert!(!f.dir.join(SWEEP_SIDECAR).exists(), "{first}");
    fs::write(f.source.join("fault"), "none").unwrap();
    let again = reopen(&f);
    let done = read(&f.dir.join(SWEEP_SIDECAR)).ok();
    assert!(
        done.as_ref().is_none_or(|done| done["status"] != "retired"),
        "{done:?} {again:?}"
    );
    assert!(f.root.join("renamed-away").is_dir());
    assert!(maintenance_hold(&f.dir, &f.task).is_some());
}

/// §32.4 (durability), §32.5 (P2-B): a whole-lane retirement's record is not
/// taken while the very directory it retired is at the lane's path again
/// (as a removal a power loss undid would leave it): the completion is
/// saved byte for byte and invalidated into a hold bound to it and to the
/// lane's identity (`retry: operator`, the lane untouched, no child).
#[test]
fn a_retired_record_is_not_taken_while_the_lane_it_retired_is_there() {
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "retired-hidden").unwrap();
    let done = f.run();
    assert_eq!(done["status"], "retired", "{done}");
    let original = fs::read(f.dir.join(SWEEP_SIDECAR)).unwrap();
    fs::rename(f.root.join("hidden-away"), &f.lane).unwrap();
    fs::write(f.source.join("fault"), "none").unwrap();
    let calls = (f.calls("plan"), f.calls("apply"));
    let again = f.run();
    assert_eq!(again["status"], "kept", "{again}");
    assert_eq!(
        again["reason"], "maintenance_completion_invalidated:lane_present",
        "{again}"
    );
    assert_eq!(again["retry"], "operator", "{again}");
    assert_eq!(again["lane_identity"], identity(&f.lane).unwrap());
    let saved = f
        .dir
        .join(again["invalidated_completion"]["name"].as_str().unwrap());
    assert_eq!(fs::read(&saved).unwrap(), original);
    assert_eq!(f.run(), again, "held until an operator releases it");
    assert_eq!((f.calls("plan"), f.calls("apply")), calls);
    assert_eq!(fs::read(f.lane.join("payload")).unwrap(), b"original");
    assert!(maintenance_hold(&f.dir, &f.task).is_none());
}

// --- #239 #320: a supervisor record left empty (its supervisor killed by the
// runner's wait after parent EOF, between creating the record and writing it)

/// #239 #320 (b): an empty supervisor record is a capture failure that says
/// so, never the proof's raw record, and the attempt settles: the child's
/// end recorded from the process table with the record kept, and the lane
/// retired. Before, the proof held the empty record, every later pass
/// refused it (`maintenance_raw_invalid`) and held for good.
#[test]
fn an_empty_supervisor_record_is_no_proof_and_the_attempt_settles() {
    let f = Fixture::new(false);
    set_hook(&EMPTY_RECORD_PHASE, Some("apply"));
    let first = f.run();
    set_hook(&EMPTY_RECORD_PHASE, None);
    assert_eq!(first["status"], "held", "{first}");
    assert!(
        first["reason"]
            .as_str()
            .unwrap()
            .contains("maintenance_supervisor_record_unreadable:0_bytes"),
        "{first}"
    );
    let attempt = read(&f.dir.join(INTENT)).unwrap()["attempt"]
        .as_str()
        .unwrap()
        .to_owned();
    let saved = |name: &str| f.dir.join(file_name(&attempt, name));
    assert_eq!(
        fs::read(f.work().join("apply.supervisor.json")).unwrap(),
        b"",
        "the record is left as it was"
    );
    assert!(read(&saved("apply-proof.json")).unwrap()["raw"].is_null());
    assert!(!saved("apply-raw.json").exists());
    let mut history = Vec::new();
    for n in 1..=6 {
        BACKOFF_NOW.with(|now| now.set(Some(crate::closeout::now_unix_ms() + n * 86_400_000)));
        history.push(reopen(&f));
        if read(&f.dir.join(SWEEP_SIDECAR)).is_ok_and(|done| done["status"] == "retired") {
            break;
        }
    }
    let done = read(&f.dir.join(SWEEP_SIDECAR)).unwrap();
    assert_eq!(done["status"], "retired", "{done} {history:?}");
    let record = read(&saved("apply-interrupted.json")).unwrap();
    assert_eq!(record["terminated_by"], "process_table", "{record}");
    assert_eq!(record["supervisor_record_unreadable"], true, "{record}");
    assert_eq!(fs::read(saved("apply-interrupted-raw.json")).unwrap(), b"");
}

/// §26.3 (L1): the writer checks the closing line's lane identity as the
/// reader does before it appends the line.
#[test]
fn the_writer_refuses_a_closing_line_with_a_malformed_lane_identity() {
    let f = Fixture::new(true);
    payload_protocol_helper(&f, true);
    fs::write(f.source.join("fault"), "progress").unwrap();
    let done = payload_pass(&f);
    assert_eq!(
        done["reason"], "payload_partial_awaiting_whole_lane",
        "{done}"
    );
    let chain = fs::read(f.dir.join(ARCHIVE_CHAIN)).unwrap_or_default();
    for bad in [
        json!("dev:ino"),
        json!({"dev": 1}),
        json!({"dev": 1, "ino": 2, "x": 3}),
    ] {
        let result = supersede_payload_chain(
            &f.dir,
            &f.task,
            &done,
            true,
            None,
            &bad,
            &MaintenanceBudget::default(),
        );
        assert!(result.is_err(), "{bad}");
        assert_eq!(
            fs::read(f.dir.join(ARCHIVE_CHAIN)).unwrap_or_default(),
            chain,
            "{bad}"
        );
        assert!(
            f.dir.join(INTENT).exists(),
            "the attempt was not archived: {bad}"
        );
    }
}

#[test]
fn readonly_plan_quota_unknown_child_or_failed_capture_never_settles() {
    for failure in [
        "unknown",
        "plan-raw.json",
        "plan-result.json",
        "plan-journal.jsonl",
    ] {
        let f = Fixture::new(true);
        f.quota_helper();
        if failure == "unknown" {
            UNKNOWN_PHASE.with(|value| *value.borrow_mut() = Some("plan".into()));
        } else {
            FAIL_NAME.with(|value| *value.borrow_mut() = Some(failure.into()));
        }
        let result = f.run();
        if failure == "plan-result.json" {
            // Review 2 (M4), review 3 (M-1): the plan's journal was saved and
            // holds no intent; without its result the read-only plan is
            // closed for a fresh plan in the same pass, never held.
            FAIL_NAME.with(|value| *value.borrow_mut() = None);
            assert_eq!(result["status"], "kept", "{result}");
            assert_eq!(result["plan_outcome"], "unbound");
            assert!(maintenance_hold(&f.dir, &f.task).is_none());
            continue;
        }
        assert_eq!(result["status"], "held", "{failure}: {result}");
        assert_eq!((f.calls("plan"), f.calls("apply")), (1, 0));
        assert!(!f.dir.join(SWEEP_SIDECAR).exists());
        let originals = [
            "plan.supervisor.json",
            "plan/result.json",
            "plan/journal.jsonl",
        ]
        .map(|name| {
            let path = f.work().join(name);
            let bytes = fs::read(&path).unwrap();
            (path, bytes)
        });
        let intent = read(&f.dir.join(INTENT)).unwrap();
        let attempt = intent["attempt"].as_str().unwrap();
        let proof = read(&f.dir.join(file_name(attempt, "plan-proof.json"))).unwrap();
        if failure == "unknown" {
            assert_eq!(proof["receipt"]["outcome"], "outcome_unknown");
            assert_eq!(proof["receipt"]["child_reaped"], false);
            assert_eq!(proof["originals"].as_array().unwrap().len(), 2);
        }
        FAIL_NAME.with(|value| *value.borrow_mut() = None);
        UNKNOWN_PHASE.with(|value| *value.borrow_mut() = None);
        if failure != "unknown" {
            // #160 E11a review 4: a capture that failed is recorded from what
            // the read-only plan left, byte for byte, and planned afresh.
            let records = reopen(&f);
            assert_ne!(records[0].1["status"], "held", "{failure}: {records:?}");
            assert_eq!(f.calls("apply"), 0);
            let record = read(&f.dir.join(file_name(attempt, "plan-interrupted.json"))).unwrap();
            for ((_, bytes), key) in originals.iter().zip(["raw", "result", "journal"]) {
                assert_eq!(
                    &fs::read(f.dir.join(record[key]["name"].as_str().unwrap())).unwrap(),
                    bytes,
                    "{failure}: {key}"
                );
            }
            continue;
        }
        f.reopen_hold();
        for (path, bytes) in originals {
            assert_eq!(fs::read(path).unwrap(), bytes);
        }
    }
}

#[test]
fn readonly_plan_quota_reopen_rejects_rehashed_wrong_command_or_receipt() {
    for mutation in ["command", "exit", "unknown"] {
        let f = Fixture::new(true);
        f.quota_helper();
        let mut done = f.run();
        assert_eq!(done["status"], "kept", "{done}");
        let attempt = done["attempt"].as_str().unwrap().to_string();
        let intent_path = f.dir.join(file_name(&attempt, "plan-intent.json"));
        let raw_path = f.dir.join(file_name(&attempt, "plan-raw.json"));
        let proof_path = f.dir.join(file_name(&attempt, "plan-proof.json"));
        let mut intent = read(&intent_path).unwrap();
        let mut raw = read(&raw_path).unwrap();
        let mut proof = read(&proof_path).unwrap();
        match mutation {
            "command" => {
                intent["argv"][4] = json!("apply");
                proof["intent"] = intent.clone();
                proof["receipt"]["argv"] = intent["argv"].clone();
                raw["argv"] = intent["argv"].clone();
            }
            "exit" => raw["exit_code"] = json!(0),
            "unknown" => {
                raw["child_reaped"] = json!(false);
                raw["observation_complete"] = json!(false);
                proof["receipt"]["child_reaped"] = json!(false);
            }
            _ => unreachable!(),
        }
        // Refresh every changed artifact digest so only semantic command and
        // supervisor checks, not stale ArtifactRefs, reject the forged proof.
        fs::write(intent_path, serde_json::to_vec(&intent).unwrap()).unwrap();
        fs::write(raw_path, serde_json::to_vec(&raw).unwrap()).unwrap();
        proof["receipt"]["supervisor"] = raw;
        proof["raw"] = json!(
            reference(
                &f.dir,
                &file_name(&attempt, "plan-raw.json"),
                &MaintenanceBudget::default()
            )
            .unwrap()
        );
        fs::write(proof_path, serde_json::to_vec(&proof).unwrap()).unwrap();
        done["plan"] = json!(
            reference(
                &f.dir,
                &file_name(&attempt, "plan-proof.json"),
                &MaintenanceBudget::default()
            )
            .unwrap()
        );
        fs::write(
            f.dir.join(SWEEP_SIDECAR),
            serde_json::to_vec(&done).unwrap(),
        )
        .unwrap();
        f.reopen_hold();
        assert_eq!((f.calls("plan"), f.calls("apply")), (1, 0));
    }
}

#[test]
fn readonly_plan_quota_missing_saved_receipts_or_stale_task_evidence_stays_held() {
    for missing in [
        "plan-proof.json",
        "plan-raw.json",
        "plan-result.json",
        "plan-journal.jsonl",
        "task-evidence",
    ] {
        let f = Fixture::new(true);
        f.quota_helper();
        let done = f.run();
        assert_eq!(done["status"], "kept", "{done}");
        if missing == "task-evidence" {
            fs::write(f.dir.join("development-cycle.json"), b"changed").unwrap();
        } else {
            fs::remove_file(
                f.dir
                    .join(file_name(done["attempt"].as_str().unwrap(), missing)),
            )
            .unwrap();
        }
        fs::write(f.source.join("fault"), "none").unwrap();
        f.reopen_hold();
        assert_eq!((f.calls("plan"), f.calls("apply")), (1, 0));
        assert!(f.lane.join("payload").is_file());
    }
}

/// §21.2-3: a payload retirement has no tail. A helper that reports the
/// lane's identity skeleton removed under the payload kind is not taken
/// for a payload retirement, and the tail is never planned for it.
#[test]
fn a_payload_retirement_has_no_tail() {
    let f = Fixture::new(false);
    fs::write(f.source.join("fault"), "tail-stop").unwrap();
    let done = payload_pass(&f);
    assert_ne!(done["status"], "payload_retired", "{done}");
    assert!(
        fs::read_to_string(f.source.join("plan-tail"))
            .unwrap()
            .lines()
            .all(|line| line == "-"),
        "a tail journal was passed to a payload plan"
    );
    assert!(matches!(
        c::lifecycle_plan_kind(
            &f.source,
            &f.root,
            &f.lane,
            "owner",
            &[],
            Some((Path::new("/journal"), "0")),
            None,
            &f.dir,
            &f.dir.join("out/plan"),
            c::LaneRetirementKind::RetainEvidence,
        ),
        Err(TaskError::Rejected(reason)) if reason == "maintenance_payload_tail_invalid"
    ));
}

/// Review 5: an older helper's result (no contract, no progress fields) is
/// never read as a completion of this contract.
#[test]
fn an_older_helpers_result_is_not_a_completion() {
    let plan = br#"{"actions":[{"action_id":"a","path":"/l"}]}"#;
    let budget = MaintenanceBudget::default();
    let source = Path::new("/s");
    let result = json!({"schema":"kagiroi.storage_lifecycle_result.v1",
        "plan_sha256":crate::sha256(plan),"scope":"/s","selected":1,"applied":1,"kept":0,
        "deadline_reached":false,"acceptance_eligible":false,"release_proof":false,
        "direct_merge":false,"kinds":["task_lane_retire"],
        "effect_class":"local_storage_maintenance",
        "authorization_mode":"explicit_plan_sha256_and_kinds"});
    let journal = b"{\"schema\":\"kagiroi.storage_lifecycle_journal.v1\",\"phase\":\"intent\",\"kind\":\"task_lane_retire\",\"action_id\":\"a\",\"path\":\"/l\"}\n{\"phase\":\"done\",\"action_id\":\"a\"}\n";
    assert!(
        applied_outcome(
            plan,
            &serde_json::to_vec(&result).unwrap(),
            journal,
            &[],
            source,
            &budget,
            c::LaneRetirementKind::WholeLane,
        )
        .is_err()
    );
}

fn payload_protocol_helper(fixture: &Fixture, keep_workspace: bool) {
    fs::write(
        fixture.source.join(c::LIFECYCLE),
        payload_helper(keep_workspace),
    )
    .unwrap();
}

/// The fixture helper is kind-aware (#160 E11a §21); `keep_workspace:
/// false` makes its payload apply remove the whole lane instead.
fn payload_helper(keep_workspace: bool) -> String {
    if keep_workspace {
        HELPER.to_string()
    } else {
        HELPER.replace(
            "if os.path.exists(source+'/payload-removes-lane'): shutil.rmtree(lane)",
            "if True: shutil.rmtree(lane)",
        )
    }
}
