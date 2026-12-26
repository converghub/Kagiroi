//! Source-fixed interruption points on the run-owned virtio-blk image.

use abi::storage::file_record::{
    AUTHORITY_SNAPSHOT_BLOCKS, AUTHORITY_SNAPSHOT_START_LBA, FILE_DATA_START_LBA,
};
use serde_json::{Value, json};
use std::path::Path;

pub(super) const STOP_DISK_ID: &str = "kagiroi-storage-stop-disk";
const STOP_DISK_NODE: &str = "virtio-blk0";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StorageWriteStop {
    BeforeFlush,
    MidWrite,
    OverwriteBeforeFlush,
    OverwriteMidWrite,
    /// The first file page a freshly formatted desktop home volume writes.
    HomeData,
    /// The first journal page of that volume: the record that commits a sync.
    HomeJournal,
}

impl StorageWriteStop {
    fn sector(self) -> u64 {
        match self {
            // This request precedes the first FLUSH.
            Self::BeforeFlush => FILE_DATA_START_LBA,
            // A fresh image commits first to plane A, after the data FLUSH.
            Self::MidWrite => AUTHORITY_SNAPSHOT_START_LBA,
            // The first guest save occupies one data block and plane A.
            Self::OverwriteBeforeFlush => FILE_DATA_START_LBA + 1,
            Self::OverwriteMidWrite => {
                AUTHORITY_SNAPSHOT_START_LBA + u64::from(AUTHORITY_SNAPSHOT_BLOCKS)
            }
            Self::HomeData => super::desktop_home::first_data_sector(),
            Self::HomeJournal => super::desktop_home::journal_sector(),
        }
    }

    /// How long after the dispatched command the stop may take to appear. The
    /// home probe first starts a Linux process and attaches its private mount.
    fn wait(self) -> std::time::Duration {
        std::time::Duration::from_secs(match self {
            Self::HomeData | Self::HomeJournal => 30,
            _ => 4,
        })
    }

    pub(super) fn flushed_data_lba(self) -> Option<u64> {
        match self {
            Self::BeforeFlush | Self::OverwriteBeforeFlush | Self::HomeData | Self::HomeJournal => {
                None
            }
            Self::MidWrite => Some(FILE_DATA_START_LBA),
            Self::OverwriteMidWrite => Some(FILE_DATA_START_LBA + 1),
        }
    }

    pub(crate) fn input(self) -> Value {
        json!({"event": "pwritev", "iotype": "write", "sector": self.sector(), "errno": libc::EIO, "once": true})
    }

    pub(super) fn blockdev(self, image: &Path) -> Value {
        json!({
            "driver": "blkdebug",
            "node-name": STOP_DISK_NODE,
            "inject-error": [self.input()],
            "image": { "driver": "raw", "file": { "driver": "file", "filename": image } },
        })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct StorageWriteStopWitness {
    pub(crate) point: StorageWriteStop,
    io_error: Value,
    stopped: Value,
    vm_status: Value,
}

impl StorageWriteStopWitness {
    #[cfg(test)]
    pub(super) fn fixture(point: StorageWriteStop) -> Self {
        Self {
            point,
            io_error: json!({"event": "BLOCK_IO_ERROR"}),
            stopped: json!({"event": "STOP"}),
            vm_status: json!({"status": "io-error", "running": false}),
        }
    }

    pub(crate) fn report(&self) -> Value {
        json!({
            "input": self.point.input(),
            "disposition": "interrupted_before_virtio_completion",
            "block_io_error": self.io_error,
            "stop": self.stopped,
            "query_status": self.vm_status,
        })
    }
}

fn is_owned_write_stop(event: &Value) -> bool {
    let data = &event["data"];
    event["event"] == "BLOCK_IO_ERROR"
        && data["operation"] == "write"
        && data["action"] == "stop"
        && data["node-name"] == STOP_DISK_NODE
        && data["qom-path"] == format!("/machine/peripheral/{STOP_DISK_ID}/virtio-backend")
        && (data["nospace"].is_null() || data["nospace"] == false)
}

/// Observe a hardware-side stop on the exact monitor. Only the launcher's
/// ordinary quit path may follow it. The pending request must never resume.
#[cfg(unix)]
pub(crate) fn observe_write_stop(
    qmp: &mut crate::qemu::qmp::QmpConnection,
    point: StorageWriteStop,
) -> anyhow::Result<StorageWriteStopWitness> {
    use anyhow::{bail, ensure};
    use std::time::{Duration, Instant};

    let deadline = Instant::now() + point.wait();
    let mut io_error = None;
    let mut stopped = None;
    while Instant::now() < deadline {
        let status = qmp.send_execute_with_response(
            "query-status",
            None,
            "storage interrupted write",
            deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(500)),
        )?;
        let status = &status["return"];
        for event in qmp.drain_events()? {
            match event["event"].as_str() {
                Some("BLOCK_IO_ERROR") => {
                    ensure!(
                        is_owned_write_stop(&event) && io_error.is_none(),
                        "STORAGE_WRITE_STOP_IO_ERROR_INVALID"
                    );
                    io_error = Some(event);
                }
                Some("STOP") => {
                    ensure!(
                        io_error.is_some() && stopped.is_none(),
                        "STORAGE_WRITE_STOP_EVENT_INVALID"
                    );
                    stopped = Some(event);
                }
                _ => {}
            }
        }
        if status["status"] == "io-error" && status["running"] == false {
            if let (Some(io_error), Some(stopped)) = (&io_error, &stopped) {
                return Ok(StorageWriteStopWitness {
                    point,
                    io_error: io_error.clone(),
                    stopped: stopped.clone(),
                    vm_status: status.clone(),
                });
            }
        } else {
            ensure!(
                status["status"] == "running" && status["running"] == true,
                "STORAGE_WRITE_STOP_VM_STATUS_INVALID"
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    bail!("STORAGE_WRITE_STOP_NOT_OBSERVED");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_observation_requires_the_owned_disk_and_stop_action() {
        let event = json!({
            "event": "BLOCK_IO_ERROR",
            "data": {
                "action": "stop",
                "operation": "write",
                "qom-path": format!("/machine/peripheral/{STOP_DISK_ID}/virtio-backend"),
                "node-name": STOP_DISK_NODE,
                "nospace": false,
            },
        });
        assert!(is_owned_write_stop(&event));
        for (key, wrong) in [
            ("action", json!("report")),
            ("operation", json!("read")),
            ("qom-path", json!("/machine/peripheral/other")),
            (
                "qom-path",
                json!(format!("/machine/peripheral/{STOP_DISK_ID}")),
            ),
            ("node-name", json!("other")),
            ("nospace", json!(true)),
        ] {
            let mut other = event.clone();
            other["data"][key] = wrong;
            assert!(!is_owned_write_stop(&other), "{key}");
        }
    }
}
