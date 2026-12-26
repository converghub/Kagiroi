#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContractVerdict<R> {
    Pass,
    Fail(R),
    Invalid(R),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContractStep<S, R> {
    pub old_state: S,
    pub new_state: S,
    pub verdict: ContractVerdict<R>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContractExplanation<R> {
    pub contract_id: &'static str,
    pub contract_name: &'static str,
    pub state: &'static str,
    pub verdict: ContractVerdict<R>,
    pub reason_code: &'static str,
}

pub trait EvidenceContract {
    type Event;
    type State: Copy;
    type Reason: Copy;

    fn state(&self) -> Self::State;
    fn observe(&mut self, event: Self::Event) -> ContractStep<Self::State, Self::Reason>;
    fn verdict(&self) -> ContractVerdict<Self::Reason>;
    fn explain(&self) -> ContractExplanation<Self::Reason>;
}
