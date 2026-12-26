// The desktop's clipboard as clients' selections (`wl_data_device`): text
// copied in a window is the desktop's clipboard, and text copied in the
// terminal or in another window is offered to the window that has the
// keyboard.

const WL_DATA_SOURCE_OFFER: u16 = 0;
const WL_DATA_SOURCE_EVT_SEND: u16 = 1;
const WL_DATA_SOURCE_EVT_CANCELLED: u16 = 2;
const WL_DATA_DEVICE_SET_SELECTION: u16 = 1;
const WL_DATA_DEVICE_EVT_DATA_OFFER: u16 = 0;
const WL_DATA_DEVICE_EVT_SELECTION: u16 = 5;
const WL_DATA_OFFER_RECEIVE: u16 = 1;
const WL_DATA_OFFER_DESTROY: u16 = 2;
const WL_DATA_OFFER_EVT_OFFER: u16 = 0;

/// The kinds of text that are taken and given, the best first.
const TEXT_KINDS: [&str; 4] = [
    "text/plain;charset=utf-8",
    "UTF8_STRING",
    "text/plain",
    "STRING",
];
/// The first object number that is the server's to give.
const SERVER_OBJECTS: u32 = 0xff00_0000;
/// How long to wait for the send event to reach the client.
const COPY_WAIT_MS: u64 = 3_000;
const COPY_STEP: usize = 4096;

/// Text a client is writing.
struct Copying {
    client: u32,
    source: u32,
    /// Our end of this transfer, once the send event has carried the writer.
    reader: Option<i32>,
    text: Vec<u8>,
    since_ms: u64,
}

impl Drop for Copying {
    fn drop(&mut self) {
        if let Some(fd) = self.reader.take() {
            close_runtime_socket_fd(fd);
        }
    }
}

struct ClipboardSeat {
    /// The source whose text the clipboard is.
    owner: Option<(u32, u32)>,
    copying: Option<Copying>,
    /// The clipboard as it was seen last (`clipboard::generation`).
    seen: u32,
}

impl ClipboardSeat {
    const fn new() -> Self {
        Self {
            owner: None,
            copying: None,
            seen: 0,
        }
    }
}

fn data_source_offer(client: &mut WaylandClient, source: u32, body: &[u8]) -> bool {
    let Some(kind) = ParseCursor::new(body).read_string() else {
        return false;
    };
    if let Some(at) = TEXT_KINDS.iter().position(|k| *k == kind.as_str()) {
        let best = client.data_sources.entry(source).or_insert(at);
        *best = (*best).min(at);
    }
    true
}

/// A client passes the pipe it wants the text in. It is written from the next
/// service on: the client may read slower than it is written.
fn data_offer_receive(client: &mut WaylandClient, body: &[u8]) -> bool {
    let kind = ParseCursor::new(body).read_string();
    // Its descriptor came with it, whatever it asks for.
    let Some(fd) = client.pending_fds.pop_front() else {
        return false;
    };
    if kind.is_some_and(|kind| TEXT_KINDS.contains(&kind.as_str())) {
        clipboard_stream::queue_paste(
            &mut client.pastes,
            fd,
            crate::ui::clipboard::get_text,
            close_runtime_socket_fd,
        );
    } else {
        close_runtime_socket_fd(fd);
    }
    true
}

impl WaylandRuntime {
    /// One service of the clipboard: new selections, the text clients write
    /// and read, and the offer to the window that has the keyboard.
    fn service_clipboard(&mut self, now_ms: u64) {
        let generation = crate::ui::clipboard::generation();
        if generation != self.seat.clipboard.seen {
            self.seat.clipboard.seen = generation;
            self.seat.clipboard.copying = None;
            if let Some((tag, source)) = self.seat.clipboard.owner.take() {
                cancel_source(self.seat_client(tag), source);
            }
        }
        for at in 0..self.clients.len() {
            if let Some((source, serial)) = self.clients[at].selection_request.take() {
                self.take_selection(at, source, serial, now_ms);
            }
        }
        self.read_copy(now_ms);
        let generation = crate::ui::clipboard::generation();
        if let Some(focus) = self.seat.keyboard
            && let Some(client) = self.seat_client(focus.client)
            && client.told_clipboard != Some(generation)
        {
            client.told_clipboard = Some(generation);
            offer_clipboard(client);
        }
        for client in self.clients.iter_mut() {
            write_paste(client);
        }
    }

    /// A client has something to paste elsewhere. Only the one that has the
    /// keyboard may say so.
    fn take_selection(&mut self, at: usize, source: u32, _serial: u32, now_ms: u64) {
        let tag = self.clients[at].tag;
        if self.seat.keyboard.is_none_or(|focus| focus.client != tag) {
            cancel_source(self.seat_client(tag), source);
            return;
        }
        if let Some((old, old_source)) = self.seat.clipboard.owner.take()
            && (old, old_source) != (tag, source)
        {
            cancel_source(self.seat_client(old), old_source);
        }
        self.seat.clipboard.copying = None;
        if source == 0 || !self.clients[at].data_sources.contains_key(&source) {
            return;
        }
        self.seat.clipboard.owner = Some((tag, source));
        self.seat.clipboard.copying = Some(Copying {
            client: tag,
            source,
            reader: None,
            text: Vec::new(),
            since_ms: now_ms,
        });
    }

    /// Asks the source for its text, reads what its client has written, and
    /// makes it the clipboard when it is all there.
    fn read_copy(&mut self, now_ms: u64) {
        let Some(mut copying) = self.seat.clipboard.copying.take() else {
            return;
        };
        let Some(client) = self.seat_client(copying.client) else {
            return;
        };
        let Some(kind) = client
            .data_sources
            .get(&copying.source)
            .and_then(|at| TEXT_KINDS.get(*at))
            .copied()
        else {
            return;
        };
        let reader = match copying.reader {
            Some(reader) => reader,
            None => match ask_source(client, copying.source, kind) {
                Ok(reader) => {
                    copying.reader = Some(reader);
                    reader
                }
                Err(libos_common::Error::WouldBlock)
                    if now_ms.saturating_sub(copying.since_ms) < COPY_WAIT_MS =>
                {
                    self.seat.clipboard.copying = Some(copying);
                    return;
                }
                Err(_) => return,
            },
        };
        match clipboard_stream::read(&mut copying.text, |buf| {
            unix_socket::recv_nowait(reader, buf)
        }) {
            Ok(true) => {}
            Ok(false) => {
                self.seat.clipboard.copying = Some(copying);
                return;
            }
            Err(_) => return,
        }
        let whole = match core::str::from_utf8(&copying.text) {
            Ok(text) => text,
            // Cut within a character at the end: the rest is whole.
            Err(e) => core::str::from_utf8(&copying.text[..e.valid_up_to()]).unwrap_or(""),
        };
        crate::ui::clipboard::set_text(whole);
        self.seat.clipboard.seen = crate::ui::clipboard::generation();
    }
}

fn cancel_source(client: Option<&mut WaylandClient>, source: u32) {
    if let Some(client) = client
        && client.objects.get(&source) == Some(&ObjectRole::DataSource)
    {
        queue_event(client, source, WL_DATA_SOURCE_EVT_CANCELLED, &[]);
    }
}

/// Sends a new writer with the event and returns only the reader.
fn ask_source(client: &mut WaylandClient, source: u32, kind: &str) -> libos_common::Result<i32> {
    if !client.sendq.is_empty() {
        return Err(libos_common::Error::WouldBlock);
    }
    let mut body = Vec::new();
    push_string(&mut body, kind);
    let size = 8 + body.len() as u32;
    let mut wire = Vec::new();
    push_u32(&mut wire, source);
    push_u32(&mut wire, (size << 16) | u32::from(WL_DATA_SOURCE_EVT_SEND));
    wire.extend_from_slice(&body);
    let (reader, writer) = unix_socket::socketpair_stream()?;
    let sent = unix_socket::sendmsg_with_fds(client.fd, &wire, &[writer]);
    close_runtime_socket_fd(writer);
    match sent {
        Ok(sent) if sent > 0 => {
            // The descriptor went with the first bytes: the rest follows.
            client.sendq.extend_from_slice(&wire[sent..]);
            Ok(reader)
        }
        result => {
            close_runtime_socket_fd(reader);
            Err(result.err().unwrap_or(libos_common::Error::WouldBlock))
        }
    }
}

/// Tells a client what the clipboard holds: text, or nothing.
fn offer_clipboard(client: &mut WaylandClient) {
    let devices = objects_with_role(client, ObjectRole::DataDevice);
    let filled = !crate::ui::clipboard::is_empty();
    for device in devices {
        let offer = if filled {
            let id = client.next_server_object;
            client.next_server_object = id.checked_add(1).unwrap_or(SERVER_OBJECTS);
            client.objects.insert(id, ObjectRole::DataOffer);
            let mut body = Vec::new();
            push_u32(&mut body, id);
            queue_event(client, device, WL_DATA_DEVICE_EVT_DATA_OFFER, &body);
            for kind in TEXT_KINDS {
                let mut body = Vec::new();
                push_string(&mut body, kind);
                queue_event(client, id, WL_DATA_OFFER_EVT_OFFER, &body);
            }
            id
        } else {
            0
        };
        let mut body = Vec::new();
        push_u32(&mut body, offer);
        queue_event(client, device, WL_DATA_DEVICE_EVT_SELECTION, &body);
    }
}

/// Writes what the client's pipe takes now. The pipe is closed when the text
/// is in it, which is how the client knows it has it all.
fn write_paste(client: &mut WaylandClient) {
    let Some(paste) = client.pastes.front_mut() else {
        return;
    };
    let rest = &paste.text[paste.at..];
    let written = if rest.is_empty() {
        Ok(0)
    } else {
        unix_socket::write_pipe(paste.fd, &rest[..rest.len().min(COPY_STEP)])
    };
    match written {
        Ok(n) => paste.at += n,
        Err(libos_common::Error::WouldBlock) => return,
        // Nobody reads it any more.
        Err(_) => paste.at = paste.text.len(),
    }
    if paste.at >= paste.text.len() {
        let _ = unix_socket::close(paste.fd);
        client.pastes.pop_front();
    }
}
