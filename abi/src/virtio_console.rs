//! Control-queue negotiation for a dedicated virtio-console binary port.
//! This layer observes device state. It neither authenticates the peer nor
//! handles RemoteOps requests. The caller owns the control and data queues.

pub const REMOTE_OPS_PORT_NAME: &str = "tech.kagiroi.remoteops.v2";
pub const REMOTE_OPS_PORT_NUMBER: u32 = 1;

pub const MODERN_MULTIPORT: u64 = (1u64 << 32) | (1 << 1);
const DEVICE_READY: u16 = 0;
const PORT_ADD: u16 = 1;
const PORT_REMOVE: u16 = 2;
const PORT_READY: u16 = 3;
const PORT_OPEN: u16 = 6;
const PORT_NAME: u16 = 7;

#[derive(Debug, PartialEq, Eq)]
enum Phase {
    WaitingForPort,
    WaitingForName,
    WaitingForPeer,
    SendingOpen,
    Open,
    Invalid,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PortError {
    Layout,
    ControlPacket,
    UnexpectedEvent,
    DeviceLost,
}

/// Control RX/TX are queues 2 and 3. The dedicated port 1 uses RX/TX 4 and 5.
/// A reset, removal or host close retires this instance permanently.
pub struct RemoteOpsSerialPort {
    phase: Phase,
    name: &'static str,
}

fn control(port: u32, event: u16, value: u16) -> [u8; 8] {
    let mut packet = [0; 8];
    packet[..4].copy_from_slice(&port.to_le_bytes());
    packet[4..6].copy_from_slice(&event.to_le_bytes());
    packet[6..].copy_from_slice(&value.to_le_bytes());
    packet
}

impl RemoteOpsSerialPort {
    /// Called after FEATURES_OK and queue setup. Require the negotiated
    /// MULTIPORT bit, a configured port 1 and its actual pair of queues.
    pub fn start(features: u64, max_ports: u32, queues: u16) -> Result<(Self, [u8; 8]), PortError> {
        Self::start_named(REMOTE_OPS_PORT_NAME, features, max_ports, queues)
    }

    pub fn start_named(
        name: &'static str,
        features: u64,
        max_ports: u32,
        queues: u16,
    ) -> Result<(Self, [u8; 8]), PortError> {
        if features & MODERN_MULTIPORT != MODERN_MULTIPORT
            || max_ports <= REMOTE_OPS_PORT_NUMBER
            || queues < 6
        {
            return Err(PortError::Layout);
        }
        Ok((
            Self {
                phase: Phase::WaitingForPort,
                name,
            },
            control(0, DEVICE_READY, 1),
        ))
    }

    /// Process one used descriptor from the device's control receive queue.
    /// Return a response for the control transmit queue when required.
    pub fn device_event(&mut self, packet: &[u8]) -> Result<Option<[u8; 8]>, PortError> {
        if self.phase == Phase::Invalid {
            return Err(PortError::DeviceLost);
        }
        let Some((header, extra)) = packet.split_at_checked(8) else {
            self.invalidate();
            return Err(PortError::ControlPacket);
        };
        let port = u32::from_le_bytes(header[..4].try_into().unwrap());
        let event = u16::from_le_bytes(header[4..6].try_into().unwrap());
        let value = u16::from_le_bytes(header[6..].try_into().unwrap());
        // The controller is provisioned for exactly this binary port. A
        // hotplug, a default console, or a second peer needs fresh custody.
        if port != REMOTE_OPS_PORT_NUMBER || (event != PORT_NAME && !extra.is_empty()) {
            self.invalidate();
            return Err(PortError::ControlPacket);
        }
        match (&self.phase, event) {
            (Phase::WaitingForPort, PORT_ADD) => {
                self.phase = Phase::WaitingForName;
                Ok(Some(control(port, PORT_READY, 1)))
            }
            (Phase::WaitingForName, PORT_NAME)
                if extra.strip_suffix(&[0]).unwrap_or(extra) == self.name.as_bytes() =>
            {
                self.phase = Phase::WaitingForPeer;
                Ok(None)
            }
            (Phase::WaitingForPeer, PORT_OPEN) if value == 1 => {
                self.phase = Phase::SendingOpen;
                Ok(Some(control(port, PORT_OPEN, 1)))
            }
            (_, PORT_REMOVE) | (_, PORT_OPEN) if event == PORT_REMOVE || value == 0 => {
                self.invalidate();
                Err(PortError::DeviceLost)
            }
            _ => {
                self.invalidate();
                Err(PortError::UnexpectedEvent)
            }
        }
    }

    /// Called on the used-ring completion of this instance's PORT_OPEN
    /// transmit descriptor. Receiving the host's open is only half of opening.
    pub fn open_transmit_completed(&mut self) -> Result<(), PortError> {
        if self.phase != Phase::SendingOpen {
            self.invalidate();
            return Err(PortError::UnexpectedEvent);
        }
        self.phase = Phase::Open;
        Ok(())
    }

    pub fn invalidate(&mut self) {
        self.phase = Phase::Invalid;
    }

    /// Queue numbers for transport only. Authority to consume a frame
    /// still comes from the authenticated channel's independent binding.
    pub fn data_queues(&self) -> Option<(u16, u16)> {
        (self.phase == Phase::Open).then_some((4, 5))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_port_opens_once_and_device_loss_is_terminal() {
        for trailing_nul in [false, true] {
            let (mut port, ready) = RemoteOpsSerialPort::start(MODERN_MULTIPORT, 2, 6).unwrap();
            assert_eq!(ready, [0, 0, 0, 0, 0, 0, 1, 0]);
            assert_eq!(port.data_queues(), None);
            assert_eq!(
                port.device_event(&control(1, 1, 1)),
                Ok(Some(control(1, 3, 1)))
            );
            let mut name = control(1, 7, 1).to_vec();
            name.extend_from_slice(REMOTE_OPS_PORT_NAME.as_bytes());
            if trailing_nul {
                name.push(0);
            }
            assert_eq!(port.device_event(&name), Ok(None));
            assert_eq!(port.data_queues(), None);
            assert_eq!(
                port.device_event(&control(1, 6, 1)),
                Ok(Some(control(1, 6, 1)))
            );
            assert_eq!(port.data_queues(), None);
            port.open_transmit_completed().unwrap();
            assert_eq!(port.data_queues(), Some((4, 5)));
            assert_eq!(
                port.device_event(&control(1, 2, 0)),
                Err(PortError::DeviceLost)
            );
            assert_eq!(port.data_queues(), None);
            assert_eq!(
                port.device_event(&control(1, 1, 1)),
                Err(PortError::DeviceLost)
            );
        }
    }

    #[test]
    fn rejects_wrong_name_console_malformed_control_and_early_open() {
        assert!(RemoteOpsSerialPort::start(2, 2, 6).is_err());
        assert!(RemoteOpsSerialPort::start(1u64 << 32, 2, 6).is_err());
        assert!(RemoteOpsSerialPort::start(MODERN_MULTIPORT, 1, 6).is_err());
        assert!(RemoteOpsSerialPort::start(MODERN_MULTIPORT, 2, 5).is_err());
        for bad in [
            &control(1, 7, 1)[..7],
            control(0, 1, 0).as_slice(),
            control(1, 4, 1).as_slice(),
            control(1, 6, 1).as_slice(),
            &[
                control(1, 7, 1).as_slice(),
                b"tech.kagiroi.remoteops.v2\0other",
            ]
            .concat(),
        ] {
            let (mut port, _) = RemoteOpsSerialPort::start(MODERN_MULTIPORT, 2, 6).unwrap();
            port.device_event(&control(1, 1, 1)).unwrap();
            assert!(port.device_event(bad).is_err());
            assert_eq!(port.data_queues(), None);
        }
    }
}
