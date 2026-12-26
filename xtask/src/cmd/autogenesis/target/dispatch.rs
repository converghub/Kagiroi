use super::*;

pub(super) fn run_target(command: &TargetCommand) -> Result<()> {
    match command {
        TargetCommand::Start(args) => run_target_start(args),
        TargetCommand::Stop(args) => run_target_stop(args),
        TargetCommand::Reclaim(args) => run_target_reclaim(args),
    }
}
