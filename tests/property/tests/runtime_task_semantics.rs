use kagiroi_rt::task::{Poll, StepErr, StepResult, Task, WaitSet, par_failfast, par_join};
use proptest::prelude::*;

#[derive(Clone, Copy, Debug)]
enum ScriptAction {
    Pending(WaitSet),
    ReadyOk(u8),
    ReadyErr(StepErr),
}

#[derive(Clone, Debug)]
struct ScriptTask {
    steps: Vec<ScriptAction>,
    cursor: usize,
    default_wait: WaitSet,
}

impl ScriptTask {
    fn new(steps: Vec<ScriptAction>) -> Self {
        Self {
            steps,
            cursor: 0,
            default_wait: WaitSet::TIMER0,
        }
    }

    fn next_action(&mut self) -> ScriptAction {
        let action = self
            .steps
            .get(self.cursor)
            .copied()
            .unwrap_or(ScriptAction::Pending(self.default_wait));
        self.cursor = self.cursor.saturating_add(1);
        action
    }
}

impl Task<(), u8> for ScriptTask {
    fn step(&mut self, _ctx: &mut (), _rt: &mut ()) -> Poll<StepResult<u8>> {
        match self.next_action() {
            ScriptAction::Pending(waitset) => Poll::Pending(waitset),
            ScriptAction::ReadyOk(value) => Poll::Ready(Ok(value)),
            ScriptAction::ReadyErr(err) => Poll::Ready(Err(err)),
        }
    }
}

#[derive(Clone, Debug)]
struct ScriptState {
    actions: Vec<ScriptAction>,
    cursor: usize,
    result: Option<StepResult<u8>>,
}

impl ScriptState {
    fn new(actions: Vec<ScriptAction>) -> Self {
        Self {
            actions,
            cursor: 0,
            result: None,
        }
    }

    fn poll(&mut self) -> Poll<StepResult<u8>> {
        if let Some(result) = self.result {
            return Poll::Ready(result);
        }
        let action = self
            .actions
            .get(self.cursor)
            .copied()
            .unwrap_or(ScriptAction::Pending(WaitSet::TIMER0));
        self.cursor = self.cursor.saturating_add(1);
        match action {
            ScriptAction::Pending(waitset) => Poll::Pending(waitset),
            ScriptAction::ReadyOk(value) => {
                let result = Ok(value);
                self.result = Some(result);
                Poll::Ready(result)
            }
            ScriptAction::ReadyErr(err) => {
                let result = Err(err);
                self.result = Some(result);
                Poll::Ready(result)
            }
        }
    }
}

fn waitset_from_mask(mask: u8) -> WaitSet {
    const TABLE: [WaitSet; 7] = [
        WaitSet::IRQ_KBD,
        WaitSet::IPC_STOR,
        WaitSet::TIMER0,
        WaitSet::IRQ_MOUSE,
        WaitSet::LEASE,
        WaitSet::FUTEX,
        WaitSet::EVENTFD,
    ];
    let mut out = WaitSet::NONE;
    for (idx, flag) in TABLE.into_iter().enumerate() {
        if (mask & (1 << idx)) != 0 {
            out |= flag;
        }
    }
    if out.is_empty() { WaitSet::TIMER0 } else { out }
}

fn err_from_code(code: u8) -> StepErr {
    match code % 5 {
        0 => StepErr::Timeout,
        1 => StepErr::Cancelled,
        2 => StepErr::Protocol,
        3 => StepErr::Io(i32::from(code)),
        _ => StepErr::Other(u32::from(code)),
    }
}

fn action_strategy() -> impl Strategy<Value = ScriptAction> {
    prop_oneof![
        (0u8..=0x7f).prop_map(|mask| ScriptAction::Pending(waitset_from_mask(mask))),
        any::<u8>().prop_map(ScriptAction::ReadyOk),
        any::<u8>().prop_map(|code| ScriptAction::ReadyErr(err_from_code(code))),
    ]
}

fn drive_par_join_model(
    left: &mut ScriptState,
    right: &mut ScriptState,
) -> Poll<StepResult<(StepResult<u8>, StepResult<u8>)>> {
    let mut wait = WaitSet::NONE;
    if left.result.is_none() {
        match left.poll() {
            Poll::Ready(result) => left.result = Some(result),
            Poll::Pending(ws) => wait |= ws,
        }
    }
    if right.result.is_none() {
        match right.poll() {
            Poll::Ready(result) => right.result = Some(result),
            Poll::Pending(ws) => wait |= ws,
        }
    }
    match (left.result, right.result) {
        (Some(l), Some(r)) => Poll::Ready(Ok((l, r))),
        _ => Poll::Pending(wait),
    }
}

fn drive_par_failfast_model(
    left: &mut ScriptState,
    right: &mut ScriptState,
    cancelled: &mut bool,
) -> Poll<StepResult<(u8, u8)>> {
    let mut wait = WaitSet::NONE;
    if !*cancelled && left.result.is_none() {
        match left.poll() {
            Poll::Ready(result) => left.result = Some(result),
            Poll::Pending(ws) => wait |= ws,
        }
    }
    if !*cancelled && right.result.is_none() {
        match right.poll() {
            Poll::Ready(result) => right.result = Some(result),
            Poll::Pending(ws) => wait |= ws,
        }
    }

    if let Some(Err(err)) = left.result {
        *cancelled = true;
        if right.result.is_none() {
            right.result = Some(Err(err));
        }
    }
    if let Some(Err(err)) = right.result {
        *cancelled = true;
        if left.result.is_none() {
            left.result = Some(Err(err));
        }
    }

    if *cancelled && !wait.is_empty() {
        wait |= WaitSet::CANCEL;
    }

    if matches!(
        (left.result.as_ref(), right.result.as_ref()),
        (Some(Ok(_)), Some(Ok(_)))
    ) {
        let l = match left.result.take() {
            Some(Ok(value)) => value,
            _ => unreachable!("left success must be present"),
        };
        let r = match right.result.take() {
            Some(Ok(value)) => value,
            _ => unreachable!("right success must be present"),
        };
        *cancelled = false;
        return Poll::Ready(Ok((l, r)));
    }

    if let Some(Err(err)) = left.result.take() {
        right.result = None;
        *cancelled = false;
        return Poll::Ready(Err(err));
    }
    if let Some(Err(err)) = right.result.take() {
        left.result = None;
        *cancelled = false;
        return Poll::Ready(Err(err));
    }

    match (left.result, right.result) {
        (Some(Ok(_)), Some(Ok(_))) => unreachable!("success path handled above"),
        (Some(Err(_)), _) | (_, Some(Err(_))) => unreachable!("error path handled above"),
        _ => Poll::Pending(wait),
    }
}

proptest! {
    #[test]
    fn par_join_matches_reference_model(
        left_actions in prop::collection::vec(action_strategy(), 0..6),
        right_actions in prop::collection::vec(action_strategy(), 0..6),
    ) {
        let mut actual = par_join::<_, u8, u8, _, _, _>(
            ScriptTask::new(left_actions.clone()),
            ScriptTask::new(right_actions.clone()),
        );
        let mut left_model = ScriptState::new(left_actions);
        let mut right_model = ScriptState::new(right_actions);
        let mut ctx = ();
        let mut rt = ();

        for _ in 0..12 {
            let actual_step = actual.step(&mut ctx, &mut rt);
            let model_step = drive_par_join_model(&mut left_model, &mut right_model);
            prop_assert_eq!(actual_step, model_step);
            if matches!(actual_step, Poll::Ready(_)) {
                return Ok(());
            }
        }

        let final_step = actual.step(&mut ctx, &mut rt);
        let final_model = drive_par_join_model(&mut left_model, &mut right_model);
        prop_assert_eq!(final_step, final_model);
    }

    #[test]
    fn par_failfast_matches_reference_model(
        left_actions in prop::collection::vec(action_strategy(), 0..6),
        right_actions in prop::collection::vec(action_strategy(), 0..6),
    ) {
        let mut actual = par_failfast::<_, u8, u8, _, _, _>(
            ScriptTask::new(left_actions.clone()),
            ScriptTask::new(right_actions.clone()),
        );
        let mut left_model = ScriptState::new(left_actions);
        let mut right_model = ScriptState::new(right_actions);
        let mut cancelled = false;
        let mut ctx = ();
        let mut rt = ();

        for _ in 0..12 {
            let actual_step = actual.step(&mut ctx, &mut rt);
            let model_step = drive_par_failfast_model(&mut left_model, &mut right_model, &mut cancelled);
            prop_assert_eq!(actual_step, model_step);
            if matches!(actual_step, Poll::Ready(_)) {
                return Ok(());
            }
        }

        let final_step = actual.step(&mut ctx, &mut rt);
        let final_model = drive_par_failfast_model(&mut left_model, &mut right_model, &mut cancelled);
        prop_assert_eq!(final_step, final_model);
    }
}
