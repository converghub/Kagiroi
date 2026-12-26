// `zwp_text_input_manager_v3` and `zwp_text_input_v3` (version 1) on the
// wire: what a client says of its text field, and what it is told of the
// keyboard. `ui::client_seat::text_input` holds the rules.

const TEXT_INPUT_MANAGER_DESTROY: u16 = 0;
const TEXT_INPUT_MANAGER_GET: u16 = 1;
const TEXT_INPUT_DESTROY: u16 = 0;
const TEXT_INPUT_ENABLE: u16 = 1;
const TEXT_INPUT_DISABLE: u16 = 2;
const TEXT_INPUT_SET_CONTENT_TYPE: u16 = 5;
const TEXT_INPUT_SET_CURSOR_RECTANGLE: u16 = 6;
const TEXT_INPUT_COMMIT: u16 = 7;

/// A ping right behind what is composed. A client answers in order, so what
/// it draws after the pong shows it; before that it may draw for another
/// reason, such as its caret that blinks.
#[derive(Clone, Copy)]
struct PreeditPing {
    serial: u32,
    surface: u32,
    /// The commits its surface had when the pong came.
    heard: Option<u32>,
}

fn ping_preedit(client: &mut WaylandClient, surface: u32) {
    let shell = (client.objects.iter()).find(|(_, role)| **role == ObjectRole::XdgWmBase);
    if let Some(shell) = shell.map(|(id, _)| *id) {
        let serial = client.next_serial();
        queue_xdg_wm_base_ping(client, shell, serial);
        client.preedit_ping = Some(PreeditPing {
            serial,
            surface,
            heard: None,
        });
    }
}

fn preedit_pong(client: &mut WaylandClient, serial: u32) {
    let surfaces = &client.surfaces;
    if let Some(ping) = (client.preedit_ping.as_mut()).filter(|ping| ping.serial == serial) {
        ping.heard = surfaces.get(&ping.surface).map(|s| s.commit_count);
    }
}

/// Whether the client has drawn what is composed since `ping_preedit`.
fn drew_preedit(client: &WaylandClient) -> bool {
    client.preedit_ping.as_ref().is_some_and(|ping| {
        let drawn = client.surfaces.get(&ping.surface).map(|s| s.commit_count);
        ping.heard.is_some() && drawn != ping.heard
    })
}

fn handle_text_input_manager_request(
    client: &mut WaylandClient,
    id: u32,
    opcode: u16,
    body: &[u8],
) -> bool {
    match opcode {
        TEXT_INPUT_MANAGER_DESTROY => {
            remove_object(client, id);
            queue_delete_id(client, 1, id);
        }
        TEXT_INPUT_MANAGER_GET => {
            let mut cur = ParseCursor::new(body);
            let (Some(input), Some(seat)) = (cur.read_u32(), cur.read_u32()) else {
                return false;
            };
            if input == 0
                || client.objects.contains_key(&input)
                || client.objects.get(&seat) != Some(&ObjectRole::Seat)
            {
                return false;
            }
            // It hears of the keyboard with the next service of the seat.
            client.objects.insert(input, ObjectRole::TextInput);
            client.text_inputs.insert(input, Default::default());
        }
        _ => {}
    }
    true
}

fn handle_text_input_request(
    client: &mut WaylandClient,
    id: u32,
    opcode: u16,
    body: &[u8],
) -> bool {
    if opcode == TEXT_INPUT_DESTROY {
        remove_object(client, id);
        queue_delete_id(client, 1, id);
        return true;
    }
    let other = client
        .text_inputs
        .iter()
        .any(|(other, input)| *other != id && input.field().is_some());
    let Some(input) = client.text_inputs.get_mut(&id) else {
        return true;
    };
    match opcode {
        TEXT_INPUT_ENABLE => input.enable(true),
        TEXT_INPUT_DISABLE => input.enable(false),
        TEXT_INPUT_SET_CONTENT_TYPE => {
            let mut cur = ParseCursor::new(body);
            let (Some(hint), Some(purpose)) = (cur.read_u32(), cur.read_u32()) else {
                return false;
            };
            input.content_type(hint, purpose);
        }
        TEXT_INPUT_SET_CURSOR_RECTANGLE => {
            let Some(r) = read_rect(body) else {
                return false;
            };
            input.caret([r.x, r.y, r.w, r.h]);
        }
        TEXT_INPUT_COMMIT => input.commit(other),
        // The text around the caret and why it changed: nothing here reads
        // it, so none of it is kept.
        _ => {}
    }
    true
}
