//! Response codes of the retired process-image broker. No guest sends them any
//! more. `xtask` still reads them in reports kept from earlier runs.

pub const AGENT_PROCESS_IMAGE_BROKER_RESPONSE_TYPED_BLOCKED: u16 = 1;
pub const AGENT_PROCESS_IMAGE_BROKER_RESPONSE_SPAWNED_NEEDS_REPLACEMENT: u16 = 2;
pub const AGENT_PROCESS_IMAGE_BROKER_RESPONSE_PROCESS_REPLACED: u16 = 3;
