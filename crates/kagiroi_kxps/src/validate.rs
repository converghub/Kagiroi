use crate::spec::{KXPS_VERSION_V1, KxpsSpec, parse_spec, read_spec};
use anyhow::{Result, bail};
use std::collections::BTreeSet;
use std::path::Path;

pub fn parse_and_validate(text: &str) -> Result<KxpsSpec> {
    let spec = parse_spec(text)?;
    validate_spec(&spec)?;
    Ok(spec)
}

pub fn read_and_validate(spec_path: &Path) -> Result<KxpsSpec> {
    let text = read_spec(spec_path)?;
    parse_and_validate(&text)
}

pub fn validate_spec(spec: &KxpsSpec) -> Result<()> {
    if spec.version != KXPS_VERSION_V1 {
        bail!(
            "unsupported kxps version: {} (expected {})",
            spec.version,
            KXPS_VERSION_V1
        );
    }
    if spec.principal.is_empty() {
        bail!("kxps.principal must not be empty");
    }

    let mut pids = BTreeSet::<u32>::new();
    let mut names = BTreeSet::<String>::new();
    for p in &spec.principal {
        if p.pid == 0 {
            bail!("principal pid must not be 0: name={} pid={}", p.name, p.pid);
        }
        if p.pid == 1 && p.name != "orchestratoros" {
            bail!(
                "principal pid=1 is reserved for orchestratoros: name={} pid={}",
                p.name,
                p.pid
            );
        }
        if !is_ascii_ident(&p.name) {
            bail!("principal name must be ascii [a-z0-9_\\-]+: {}", p.name);
        }
        if !pids.insert(p.pid) {
            bail!("duplicate principal pid: {}", p.pid);
        }
        if !names.insert(p.name.clone()) {
            bail!("duplicate principal name: {}", p.name);
        }
    }

    let principal_names: BTreeSet<&str> = spec.principal.iter().map(|p| p.name.as_str()).collect();

    let mut pools = BTreeSet::<String>::new();
    for pool in &spec.pool {
        if !is_ascii_ident(&pool.name) {
            bail!("pool name must be ascii [a-z0-9_\\-]+: {}", pool.name);
        }
        if !pools.insert(pool.name.clone()) {
            bail!("duplicate pool name: {}", pool.name);
        }
    }

    let mut devices = BTreeSet::<String>::new();
    for dev in &spec.device {
        if !is_ascii_ident(&dev.name) {
            bail!("device name must be ascii [a-z0-9_\\-]+: {}", dev.name);
        }
        if !devices.insert(dev.name.clone()) {
            bail!("duplicate device name: {}", dev.name);
        }
    }

    let mut channels = BTreeSet::<String>::new();
    for ch in &spec.channel {
        if !is_ascii_ident(&ch.name) {
            bail!("channel name must be ascii [a-z0-9_\\-]+: {}", ch.name);
        }
        if !channels.insert(ch.name.clone()) {
            bail!("duplicate channel name: {}", ch.name);
        }
        if !principal_names.contains(ch.from.as_str()) {
            bail!(
                "channel.from must refer to an existing principal: {}",
                ch.from
            );
        }
        if !principal_names.contains(ch.to.as_str()) {
            bail!("channel.to must refer to an existing principal: {}", ch.to);
        }
        if let Some(p) = ch.shm_pages {
            if p == 0 {
                bail!("channel.shm_pages must be > 0: {}", ch.name);
            }
        }
        if let Some(rate) = ch.doorbell_rate {
            if rate == 0 {
                bail!("channel.doorbell_rate must be > 0: {}", ch.name);
            }
        }
        if let Some(burst) = ch.doorbell_burst {
            if burst == 0 {
                bail!("channel.doorbell_burst must be > 0: {}", ch.name);
            }
        }
        if let Some(flow) = &ch.flow_control {
            match flow.kind.as_str() {
                "governor_v0" | "governor" => {}
                other => bail!("unsupported channel.flow_control.kind: {}", other),
            }
            if let Some(th) = flow.signal_threshold_permille {
                if th > 1000 {
                    bail!(
                        "channel.flow_control.signal_threshold_permille must be <= 1000: {}",
                        ch.name
                    );
                }
            }
            if let (Some(min), Some(max)) =
                (flow.min_writes_between_signals, flow.max_writes_no_signal)
            {
                if min != 0 && max != 0 && min > max {
                    bail!(
                        "channel.flow_control invalid: min_writes_between_signals > max_writes_no_signal: {}",
                        ch.name
                    );
                }
            }
        }
    }

    let mut influences = BTreeSet::<(String, String, String)>::new();
    for inf in &spec.influence {
        if !is_ascii_ident(&inf.kind) {
            bail!("influence.kind must be ascii [a-z0-9_\\-]+: {}", inf.kind);
        }
        match inf.kind.as_str() {
            "signal" | "dma" => {}
            other => bail!("unsupported influence kind: {}", other),
        }
        if !principal_names.contains(inf.from.as_str()) {
            bail!(
                "influence.from must refer to an existing principal: {}",
                inf.from
            );
        }
        if !principal_names.contains(inf.to.as_str()) {
            bail!(
                "influence.to must refer to an existing principal: {}",
                inf.to
            );
        }
        if !influences.insert((inf.kind.clone(), inf.from.clone(), inf.to.clone())) {
            bail!(
                "duplicate influence edge: kind={} from={} to={}",
                inf.kind,
                inf.from,
                inf.to
            );
        }
    }

    let mut ns_acl = BTreeSet::<(String, String, String)>::new();
    for entry in &spec.namespace_acl {
        if !principal_names.contains(entry.principal.as_str()) {
            bail!(
                "namespace_acl.principal must refer to an existing principal: {}",
                entry.principal
            );
        }
        let ns = entry.namespace.to_ascii_lowercase();
        match ns.as_str() {
            "fs" | "net" | "pid" => {}
            other => bail!("unsupported namespace_acl.namespace: {}", other),
        }

        let op = entry.op.to_ascii_lowercase();
        match op.as_str() {
            "cross" => {}
            other => bail!("unsupported namespace_acl.op: {}", other),
        }

        if !ns_acl.insert((entry.principal.clone(), ns, op)) {
            bail!(
                "duplicate namespace_acl entry: principal={} namespace={} op={}",
                entry.principal,
                entry.namespace,
                entry.op
            );
        }
    }

    Ok(())
}

fn is_ascii_ident(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    s.bytes()
        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::parse_and_validate;

    #[test]
    fn parse_and_validate_rejects_duplicate_pid() {
        let spec = r#"
version = 1

[[principal]]
name = "displayos"
pid = 2

[[principal]]
name = "storageos"
pid = 2
"#;
        let err = parse_and_validate(spec).expect_err("duplicate pid should fail");
        assert!(format!("{err:#}").contains("duplicate principal pid"));
    }

    #[test]
    fn parse_and_validate_rejects_non_orchestrator_pid_one() {
        let spec = r#"
version = 1

[[principal]]
name = "displayos"
pid = 1
"#;
        let err = parse_and_validate(spec).expect_err("non-orchestrator pid=1 should fail");
        assert!(format!("{err:#}").contains("reserved for orchestratoros"));
    }
}
