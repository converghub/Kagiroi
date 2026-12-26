//! 表の形式と、組み替えられるかどうかの判断。値の組み替えそのものは、本物のプログラムで
//! `kagiroi_pkg_tool` の `live_core::carry_tests` が試す。

use super::*;
use alloc::string::ToString;
use alloc::vec;

/// 型を足していく表。
struct Table(Shapes);

impl Table {
    fn new() -> Self {
        Self(Shapes::default())
    }

    fn word(&mut self, word: &str) -> Word {
        let known = self.0.words.iter().position(|one| one == word);
        known.unwrap_or_else(|| {
            self.0.words.push(word.into());
            self.0.words.len() - 1
        }) as Word
    }

    fn add(&mut self, name: &str, size: u64, form: Form) -> Id {
        let say = self.word(name);
        let name = name.bytes().fold(7, |sum: u64, byte| {
            sum.wrapping_mul(31).wrapping_add(byte.into())
        });
        self.0.shapes.push(Shape {
            name,
            say,
            size,
            align: 8,
            library: false,
            shared: false,
            natural: matches!(form, Form::Whole { .. }),
            form,
            start: None,
        });
        self.0.shapes.len() as Id - 1
    }

    fn whole(&mut self, size: u64) -> Id {
        self.add(
            &alloc::format!("u{}", size * 8),
            size,
            Form::Whole { signed: false },
        )
    }

    fn fields(&mut self, name: &str, size: u64, fields: &[(&str, u32, Id)]) -> Id {
        let fields = fields
            .iter()
            .map(|&(name, at, of)| Field {
                name: self.word(name),
                at,
                of,
                start: None,
            })
            .collect();
        self.add(name, size, Form::Fields(fields))
    }

    /// 状態が `of` の表。
    fn held(mut self, of: Id) -> Shapes {
        self.0.state = Some(of);
        self.0
    }
}

fn troubles(was: &Shapes, now: &Shapes) -> Vec<String> {
    Plan::new(was, now).troubles()
}

/// どの形も 1 つずつ持つ表。
fn every_form() -> Shapes {
    let mut table = Table::new();
    let byte = table.whole(1);
    let short = table.whole(2);
    let long = table.whole(8);
    let plain = table.add("f64", 8, Form::Plain);
    let some = table.word("Some");
    let none = table.word("None");
    let variants = Form::Variants {
        tag: Some(Slot { at: 0, width: 8 }),
        of: vec![
            Variant {
                name: none,
                value: Some(0),
                of: None,
            },
            Variant {
                name: some,
                value: None,
                of: Some(long),
            },
        ],
    };
    let maybe = table.add("Option", 16, variants);
    let names = table.add("Side", 1, Form::Names(vec![(0, none), (1, some)]));
    let forms = [
        ("row", 24, Form::Row { of: long, count: 3 }),
        ("Box", 8, Form::Owner { of: maybe }),
        ("&", 8, Form::Reference { of: names }),
        ("*const", 8, Form::Address { of: Some(plain) }),
        ("*const ()", 8, Form::Address { of: None }),
        (
            "&[u16]",
            16,
            Form::Slice {
                of: short,
                owner: false,
                at: 0,
                length: 8,
            },
        ),
        (
            "Vec",
            24,
            Form::List {
                of: byte,
                at: 8,
                capacity: 0,
                length: 16,
            },
        ),
        (
            "VecDeque",
            32,
            Form::Ring {
                of: byte,
                at: 8,
                capacity: 0,
                first: 16,
                length: 24,
            },
        ),
        (
            "ArrayVec",
            40,
            Form::Shelf {
                of: long,
                at: 8,
                count: 4,
                live: Live::Length(Slot { at: 0, width: 4 }),
            },
        ),
        (
            "Ring",
            49,
            Form::Shelf {
                of: long,
                at: 0,
                count: 4,
                live: Live::Ends {
                    front: 32,
                    back: 40,
                    full: Some(48),
                },
            },
        ),
        (
            "Once",
            16,
            Form::Once {
                of: long,
                status: 8,
                value: 0,
            },
        ),
        ("MaybeUninit", 8, Form::Maybe { of: long }),
        ("fn()", 8, Form::Function),
        (
            "dyn Draw",
            16,
            Form::Object {
                owner: true,
                at: 0,
                table: 8,
                subject: 11,
                methods: 12,
            },
        ),
        (
            "Other",
            4,
            Form::Unknown {
                pointers: true,
                inside: 13,
            },
        ),
    ];
    let mut at = 0;
    let mut fields = Vec::new();
    for (name, size, form) in forms {
        let of = table.add(name, size, form);
        fields.push((name, at, of));
        at += (size as u32).next_multiple_of(8);
    }
    let all = table.fields("All", at.into(), &fields);
    let say = table.word("ALL");
    table.0.roots.push(Root {
        name: 21,
        say,
        at: 0x40_0000,
        of: all,
        image: vec![(3, [1, 2, 3].into()), (90, [9].into())],
    });
    table.0.shapes[all as usize].start = Some(vec![5; at as usize].into());
    table.0.code = vec![
        Code {
            at: 0x1000,
            name: 31,
            table: None,
        },
        Code {
            at: 0x2000,
            name: 32,
            table: Some((all, 11)),
        },
    ];
    table.held(all)
}

#[test]
fn a_table_comes_back_as_it_was_and_no_part_of_one_does() {
    let shapes = every_form();
    let bytes = shapes.encode();
    assert_eq!(Shapes::decode(&bytes).as_ref(), Some(&shapes));
    for length in 0..bytes.len() {
        assert_eq!(Shapes::decode(&bytes[..length]), None, "{length}");
    }
    let longer = [&bytes[..], &[0]].concat();
    assert_eq!(Shapes::decode(&longer), None);
}

#[test]
fn a_table_that_points_outside_itself_is_refused() {
    let broken: [fn(&mut Shapes); 7] = [
        |shapes| shapes.state = Some(99),
        |shapes| shapes.roots[0].of = 99,
        |shapes| shapes.roots[0].image[1].0 = 1 << 20,
        |shapes| shapes.shapes[0].say = 99,
        |shapes| shapes.shapes[0].align = 3,
        |shapes| shapes.shapes[0].size = 3,
        |shapes| shapes.code.reverse(),
    ];
    for change in broken {
        let mut shapes = every_form();
        change(&mut shapes);
        assert_eq!(Shapes::decode(&shapes.encode()), None);
    }
}

/// `Held { count, <field> }`。
fn with_field(field: &str, natural: bool, start: Option<&[u8]>) -> Shapes {
    let mut table = Table::new();
    let long = table.whole(8);
    let other = table.add("Picture", 8, Form::Plain);
    table.0.shapes[other as usize].natural = natural;
    let held = table.fields("Held", 16, &[("count", 0, long), (field, 8, other)]);
    if let Form::Fields(fields) = &mut table.0.shapes[held as usize].form {
        fields[1].start = start.map(Into::into);
    }
    table.held(held)
}

fn plain_held() -> Shapes {
    let mut table = Table::new();
    let long = table.whole(8);
    let held = table.fields("Held", 8, &[("count", 0, long)]);
    table.held(held)
}

#[test]
fn a_new_field_needs_something_to_begin_from() {
    let was = plain_held();
    let said = troubles(&was, &with_field("view", false, None));
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains("live_start!(Held.view: Picture = はじめの値);"),
        "{said:?}"
    );
    for now in [
        with_field("view", true, None),
        with_field("view", false, Some(&[1; 8])),
    ] {
        assert_eq!(troubles(&was, &now), Vec::<String>::new());
        assert!(Plan::new(&was, &now).changes());
        assert_eq!(Plan::new(&was, &now).reshaped(), ["Held"]);
        let news = Plan::new(&was, &now).news();
        assert!(
            matches!(&news[..], [News::Added { whole, field, .. }] if whole == "Held" && field == "view"),
            "{news:?}"
        );
        // 前の版には要らない欄なので、戻るときに決めることは無い。
        assert_eq!(troubles(&now, &was), Vec::<String>::new());
    }
    assert!(!Plan::new(&was, &was).changes());
}

#[test]
fn what_the_kernel_shares_keeps_its_shape() {
    let table = |count: u64| {
        let mut table = Table::new();
        let long = table.whole(8);
        let row = table.add("Ring", count * 8, Form::Row { of: long, count });
        table.0.shapes[row as usize].shared = true;
        let held = table.fields("Held", count * 8, &[("ring", 0, row)]);
        table.held(held)
    };
    assert_eq!(troubles(&table(4), &table(4)), Vec::<String>::new());
    let said = troubles(&table(4), &table(5));
    assert!(
        said.len() == 1 && said[0].starts_with("Ring: カーネルや装置も使う形"),
        "{said:?}"
    );
}

#[test]
fn the_keys_of_a_map_keep_their_order() {
    let table = |names: [&str; 2]| {
        let mut table = Table::new();
        let long = table.whole(8);
        let names = names.map(|name| table.word(name));
        let key = table.add("Side", 1, Form::Names(vec![(0, names[0]), (1, names[1])]));
        let tree = Form::Tree(Box::new(Tree {
            key,
            value: long,
            node: 0,
            height: 8,
            length: 16,
            leaf: (112, 8),
            inner: (208, 8),
            parent: 0,
            parent_index: 96,
            count: 98,
            keys: 100,
            values: 8,
            edges: 112,
        }));
        let map = table.add("BTreeMap", 24, tree);
        let held = table.fields("Held", 24, &[("map", 0, map)]);
        table.held(held)
    };
    let was = table(["Left", "Right"]);
    assert_eq!(
        troubles(&was, &table(["Left", "Right"])),
        Vec::<String>::new()
    );
    let said = troubles(&was, &table(["Right", "Left"]));
    assert!(
        said.iter()
            .any(|one| one.contains("鍵の並び順が変わりました")),
        "{}",
        said.join("\n").to_string()
    );
}

/// 壊れた表は断るか、番号と位置が正しい別の表になる。どちらでも、使う側は倒れない。
#[test]
fn a_changed_byte_never_leads_outside_the_table() {
    let shapes = every_form();
    let bytes = shapes.encode();
    for at in 0..bytes.len() {
        for bit in [0x01, 0x10, 0x80] {
            let mut bytes = bytes.clone();
            bytes[at] ^= bit;
            if let Some(other) = Shapes::decode(&bytes) {
                assert_eq!(Shapes::decode(&other.encode()), Some(other.clone()));
                troubles(&shapes, &other);
                troubles(&other, &shapes);
            }
        }
    }
}
