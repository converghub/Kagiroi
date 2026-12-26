use core::fmt::{self, Write};

pub const TRACE_EVENT_SCHEMA_V1: &str = "kagiroi.trace_event.v1";
pub const CAUSAL_EVENT_SCHEMA_V1: &str = "kagiroi.causal_event.v1";
pub const TRACE_PROOF_SOURCE_STRUCTURED: &str = "structured_trace_event";
pub const TRACE_PROOF_STATUS_OBSERVED: &str = "observed";
pub const TRACE_PROOF_STATUS_INVALID: &str = "invalid";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TraceSubsystem {
    Wayland,
    Dbus,
    AppLifecycle,
    Runtime,
    Audit,
}

impl TraceSubsystem {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Wayland => "wayland",
            Self::Dbus => "dbus",
            Self::AppLifecycle => "app_lifecycle",
            Self::Runtime => "runtime",
            Self::Audit => "audit",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TraceEventPayload<'a> {
    WaylandLadderTransition {
        from: &'a str,
        to: &'a str,
        level: u8,
        object_id: Option<u32>,
    },
    DbusActionBlock {
        reason: &'a str,
        surface_no_xdg: bool,
        action: Option<&'a str>,
        actions_src: &'a str,
        actions_from_reply: bool,
    },
    AppLifecycleTransition {
        from: &'a str,
        to: &'a str,
    },
    Empty,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TraceEvent<'a> {
    pub ts_ms: u64,
    pub subsystem: TraceSubsystem,
    pub event: &'a str,
    pub pid: Option<u32>,
    pub fd: Option<u32>,
    pub app_id: Option<&'a str>,
    pub trace_id: Option<&'a str>,
    pub causal_parent: Option<&'a str>,
    pub proof_source: Option<&'a str>,
    pub proof_status: Option<&'a str>,
    pub payload: TraceEventPayload<'a>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CausalEventV1<'a> {
    pub ts_ms: u64,
    pub run_id: &'a str,
    pub event_id: &'a str,
    pub causal_parent: Option<&'a str>,
    pub trace_id: &'a str,
    pub actor: &'a str,
    pub resource: &'a str,
    pub event: &'a str,
    pub payload_digest: &'a str,
    pub acceptance_edge: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CausalEventV1Input<'a> {
    pub ts_ms: u64,
    pub run_id: &'a str,
    pub event_id: &'a str,
    pub trace_id: &'a str,
    pub actor: &'a str,
    pub resource: &'a str,
    pub event: &'a str,
    pub payload_digest: &'a str,
}

impl<'a> CausalEventV1<'a> {
    pub const fn new(input: CausalEventV1Input<'a>) -> Self {
        let CausalEventV1Input {
            ts_ms,
            run_id,
            event_id,
            trace_id,
            actor,
            resource,
            event,
            payload_digest,
        } = input;
        Self {
            ts_ms,
            run_id,
            event_id,
            causal_parent: None,
            trace_id,
            actor,
            resource,
            event,
            payload_digest,
            acceptance_edge: false,
        }
    }

    pub const fn with_parent(mut self, causal_parent: &'a str) -> Self {
        self.causal_parent = Some(causal_parent);
        self
    }

    pub const fn as_acceptance_edge(mut self) -> Self {
        self.acceptance_edge = true;
        self
    }

    pub fn encode_json<W: Write>(&self, out: &mut W) -> fmt::Result {
        let mut first = true;
        out.write_char('{')?;
        write_str_field(out, &mut first, "schema", CAUSAL_EVENT_SCHEMA_V1)?;
        write_u64_field(out, &mut first, "ts_ms", self.ts_ms)?;
        write_str_field(out, &mut first, "run_id", self.run_id)?;
        write_str_field(out, &mut first, "event_id", self.event_id)?;
        if let Some(parent) = self.causal_parent {
            write_str_field(out, &mut first, "causal_parent", parent)?;
        }
        write_str_field(out, &mut first, "trace_id", self.trace_id)?;
        write_str_field(out, &mut first, "actor", self.actor)?;
        write_str_field(out, &mut first, "resource", self.resource)?;
        write_str_field(out, &mut first, "event", self.event)?;
        write_str_field(out, &mut first, "payload_digest", self.payload_digest)?;
        write_bool_field(out, &mut first, "acceptance_edge", self.acceptance_edge)?;
        out.write_char('}')
    }
}

impl<'a> TraceEvent<'a> {
    pub const fn new(ts_ms: u64, subsystem: TraceSubsystem, event: &'a str) -> Self {
        Self {
            ts_ms,
            subsystem,
            event,
            pid: None,
            fd: None,
            app_id: None,
            trace_id: None,
            causal_parent: None,
            proof_source: None,
            proof_status: None,
            payload: TraceEventPayload::Empty,
        }
    }

    pub const fn wayland_ladder_transition(
        ts_ms: u64,
        pid: Option<u32>,
        fd: Option<u32>,
        from: &'a str,
        to: &'a str,
        level: u8,
    ) -> Self {
        Self {
            ts_ms,
            subsystem: TraceSubsystem::Wayland,
            event: "ladder_transition",
            pid,
            fd,
            app_id: None,
            trace_id: None,
            causal_parent: None,
            proof_source: Some(TRACE_PROOF_SOURCE_STRUCTURED),
            proof_status: Some(TRACE_PROOF_STATUS_OBSERVED),
            payload: TraceEventPayload::WaylandLadderTransition {
                from,
                to,
                level,
                object_id: None,
            },
        }
    }

    pub const fn dbus_action_block(
        ts_ms: u64,
        pid: Option<u32>,
        reason: &'a str,
        surface_no_xdg: bool,
        action: Option<&'a str>,
        actions_src: &'a str,
        actions_from_reply: bool,
    ) -> Self {
        Self {
            ts_ms,
            subsystem: TraceSubsystem::Dbus,
            event: "action_trigger_blocked",
            pid,
            fd: None,
            app_id: None,
            trace_id: None,
            causal_parent: None,
            proof_source: Some("action_trigger_guard"),
            proof_status: Some(TRACE_PROOF_STATUS_INVALID),
            payload: TraceEventPayload::DbusActionBlock {
                reason,
                surface_no_xdg,
                action,
                actions_src,
                actions_from_reply,
            },
        }
    }

    pub const fn app_lifecycle_transition(
        ts_ms: u64,
        app_id: Option<&'a str>,
        pid: Option<u32>,
        from: &'a str,
        to: &'a str,
    ) -> Self {
        Self {
            ts_ms,
            subsystem: TraceSubsystem::AppLifecycle,
            event: "state_transition",
            pid,
            fd: None,
            app_id,
            trace_id: None,
            causal_parent: None,
            proof_source: Some(TRACE_PROOF_SOURCE_STRUCTURED),
            proof_status: Some(TRACE_PROOF_STATUS_OBSERVED),
            payload: TraceEventPayload::AppLifecycleTransition { from, to },
        }
    }

    pub fn with_object_id(mut self, object_id: u32) -> Self {
        if let TraceEventPayload::WaylandLadderTransition {
            object_id: slot, ..
        } = &mut self.payload
        {
            *slot = Some(object_id);
        }
        self
    }

    pub const fn with_trace_id(mut self, trace_id: &'a str) -> Self {
        self.trace_id = Some(trace_id);
        self
    }

    pub const fn with_causal_parent(mut self, causal_parent: &'a str) -> Self {
        self.causal_parent = Some(causal_parent);
        self
    }

    pub const fn with_proof(mut self, proof_source: &'a str, proof_status: &'a str) -> Self {
        self.proof_source = Some(proof_source);
        self.proof_status = Some(proof_status);
        self
    }

    pub fn encode_json<W: Write>(&self, out: &mut W) -> fmt::Result {
        let mut first = true;
        out.write_char('{')?;
        write_str_field(out, &mut first, "schema", TRACE_EVENT_SCHEMA_V1)?;
        write_u64_field(out, &mut first, "ts_ms", self.ts_ms)?;
        write_str_field(out, &mut first, "subsystem", self.subsystem.as_str())?;
        write_str_field(out, &mut first, "event", self.event)?;
        if let Some(pid) = self.pid {
            write_u64_field(out, &mut first, "pid", pid as u64)?;
        }
        if let Some(fd) = self.fd {
            write_u64_field(out, &mut first, "fd", fd as u64)?;
        }
        if let Some(app_id) = self.app_id {
            write_str_field(out, &mut first, "app_id", app_id)?;
        }
        if let Some(trace_id) = self.trace_id {
            write_str_field(out, &mut first, "trace_id", trace_id)?;
        }
        if let Some(causal_parent) = self.causal_parent {
            write_str_field(out, &mut first, "causal_parent", causal_parent)?;
        }
        if let Some(proof_source) = self.proof_source {
            write_str_field(out, &mut first, "proof_source", proof_source)?;
        }
        if let Some(proof_status) = self.proof_status {
            write_str_field(out, &mut first, "proof_status", proof_status)?;
        }

        match self.payload {
            TraceEventPayload::WaylandLadderTransition {
                from,
                to,
                level,
                object_id,
            } => {
                write_str_field(out, &mut first, "from", from)?;
                write_str_field(out, &mut first, "to", to)?;
                write_u64_field(out, &mut first, "level", level as u64)?;
                if let Some(object_id) = object_id {
                    write_u64_field(out, &mut first, "object_id", object_id as u64)?;
                }
            }
            TraceEventPayload::DbusActionBlock {
                reason,
                surface_no_xdg,
                action,
                actions_src,
                actions_from_reply,
            } => {
                write_str_field(out, &mut first, "reason", reason)?;
                write_bool_field(out, &mut first, "surface_no_xdg", surface_no_xdg)?;
                if let Some(action) = action {
                    write_str_field(out, &mut first, "action", action)?;
                }
                write_str_field(out, &mut first, "actions_src", actions_src)?;
                write_bool_field(out, &mut first, "actions_from_reply", actions_from_reply)?;
            }
            TraceEventPayload::AppLifecycleTransition { from, to } => {
                write_str_field(out, &mut first, "from", from)?;
                write_str_field(out, &mut first, "to", to)?;
            }
            TraceEventPayload::Empty => {}
        }
        out.write_char('}')
    }
}

fn write_comma<W: Write>(out: &mut W, first: &mut bool) -> fmt::Result {
    if *first {
        *first = false;
        Ok(())
    } else {
        out.write_char(',')
    }
}

fn write_str_field<W: Write>(
    out: &mut W,
    first: &mut bool,
    name: &str,
    value: &str,
) -> fmt::Result {
    write_comma(out, first)?;
    write_json_string(out, name)?;
    out.write_char(':')?;
    write_json_string(out, value)
}

fn write_u64_field<W: Write>(out: &mut W, first: &mut bool, name: &str, value: u64) -> fmt::Result {
    write_comma(out, first)?;
    write_json_string(out, name)?;
    write!(out, ":{value}")
}

fn write_bool_field<W: Write>(
    out: &mut W,
    first: &mut bool,
    name: &str,
    value: bool,
) -> fmt::Result {
    write_comma(out, first)?;
    write_json_string(out, name)?;
    if value {
        out.write_str(":true")
    } else {
        out.write_str(":false")
    }
}

fn write_json_string<W: Write>(out: &mut W, value: &str) -> fmt::Result {
    out.write_char('"')?;
    for ch in value.chars() {
        match ch {
            '"' => out.write_str("\\\"")?,
            '\\' => out.write_str("\\\\")?,
            '\n' => out.write_str("\\n")?,
            '\r' => out.write_str("\\r")?,
            '\t' => out.write_str("\\t")?,
            '\u{08}' => out.write_str("\\b")?,
            '\u{0c}' => out.write_str("\\f")?,
            ch if ch <= '\u{1f}' => write!(out, "\\u{:04x}", ch as u32)?,
            ch => out.write_char(ch)?,
        }
    }
    out.write_char('"')
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::string::String;

    #[test]
    fn trace_event_encode_app_lifecycle_transition() {
        let event = TraceEvent::app_lifecycle_transition(
            123456,
            Some("org.gtk.Demo4"),
            Some(4102),
            "RuntimeObserved",
            "SurfaceReady",
        )
        .with_trace_id("demo4-1");
        let mut json = String::new();

        event.encode_json(&mut json).unwrap();

        assert_eq!(
            json,
            r#"{"schema":"kagiroi.trace_event.v1","ts_ms":123456,"subsystem":"app_lifecycle","event":"state_transition","pid":4102,"app_id":"org.gtk.Demo4","trace_id":"demo4-1","proof_source":"structured_trace_event","proof_status":"observed","from":"RuntimeObserved","to":"SurfaceReady"}"#
        );
    }
}
