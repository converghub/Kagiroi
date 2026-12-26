use libos_common::task::WaitSet;
use libos_common::task_permit::{pending, Driver, Hooks, Step, Task, TaskRunner};

struct Ctx;

struct MyTask;

impl Task<Ctx> for MyTask {
    type Out = ();

    fn step(
        &mut self,
        _ctx: &mut Ctx,
        _hooks: &mut Hooks<'_>,
        permit: libos_common::task_permit::Permit,
    ) -> Step<()> {
        let _ = permit;
        pending(WaitSet::TIMER0)
    }
}

struct MyDriver {
    next: Option<u32>,
    nohang: bool,
}

impl Driver for MyDriver {
    fn start(&mut self) {}

    fn cont(&mut self, _c: libos_common::task_permit::Continue) {}

    fn wait(&mut self, _p: libos_common::task_permit::Pending) {}

    fn hooks(&mut self) -> Hooks<'_> {
        Hooks::new(&mut self.next, &mut self.nohang)
    }
}

fn main() {
    // trybuild が実行まで行うため、無限ループしない形で API を検証する。
    let mut runner = TaskRunner::new(
        MyTask,
        Ctx,
        MyDriver {
            next: None,
            nohang: false,
        },
    );
    let _ = runner.drive_once();

    // 型チェックだけ行い、実行はしない（run_forever は ! のため実行すると戻らない）。
    if false {
        let mut ctx = Ctx;
        let mut driver = MyDriver {
            next: None,
            nohang: false,
        };
        libos_common::task_permit::run_forever(MyTask, &mut ctx, &mut driver);
    }
}
