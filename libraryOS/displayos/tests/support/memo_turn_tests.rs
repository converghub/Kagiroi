include!("../../src/ui/shell/spatial/turns.rs");

mod tests {
    use super::*;

    #[test]
    fn repeated_probes_do_not_erase_keys_and_a_reused_slot_never_aliases() {
        let mut h = History::EMPTY;
        let mut shown = Cursor::CLOSED;
        shown.choose(Browse::Toggle, &h);
        assert!(shown.empty());
        let mut row = Row {
            owners: 0x3200,
            ..Row::default()
        };
        h.append(row);
        h.append(row);
        shown.choose(Browse::Latest, &h);
        assert_eq!(shown.serial, Some(1));
        shown.begin(Cursor::CLOSED, 300, true);
        assert_eq!(shown.phase(300), 0.);
        assert_eq!(shown.phase(300 + TRAVEL_MS), 1.);
        shown.begin(Cursor::CLOSED, 300, false);
        assert_eq!(shown.phase(300), 1.);
        row.confirmed = 1;
        h.append(row);
        assert_eq!(h.read(2).unwrap().writes, 1);
        assert!(h.read(2).unwrap().deliveries().is_none());
        for i in 1..=CAPACITY as u64 {
            row.turn = i;
            row.sent += 2;
            row.local += 1;
            h.append(row);
        }
        assert!(h.read(shown.serial.unwrap()).is_none());
        shown.choose(Browse::Newer, &h);
        let oldest = h.read(shown.serial.unwrap()).unwrap();
        assert_eq!((oldest.serial, oldest.index), (3, 0));
        assert_eq!(oldest.row.turn, 1);
        assert_eq!(oldest.count, CAPACITY);
        assert!(oldest.deliveries().is_none());
        shown.choose(Browse::Older, &h);
        assert_eq!(shown.serial, Some(3));
        shown.choose(Browse::Latest, &h);
        let latest = h.read(shown.serial.unwrap()).unwrap();
        assert_eq!(latest.serial, CAPACITY as u64 + 2);
        assert_eq!(latest.index, CAPACITY - 1);
        assert_eq!(latest.deliveries(), Some((1, 2)));
        assert_eq!(latest.writes, 0);
        row.owners = 0x3110;
        row.turn += 2;
        h.append(row);
        let gap = h.read(h.last).unwrap();
        assert_eq!(gap.serial, latest.serial + 1);
        assert_eq!(gap.row.turn, latest.row.turn + 2);
        assert_eq!(gap.changes, 1);
        assert!(gap.deliveries().is_none());
        shown.choose(Browse::Toggle, &h);
        assert_eq!(shown, Cursor::CLOSED);
    }
}
