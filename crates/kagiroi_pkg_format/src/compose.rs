//! 動いているゲストが自分で世代を組み、像に書く手順。
//!
//! 棚（[`Profile::Shelf`]）のパッケージの中身はもう像にあるので、入れるにも外すにも、新しい世代の
//! 記録と、それを加えた索引を書き足し、使っていない見出しの枠を書き換えるだけで済む。
//!
//! 届いているがまだ入っていない更新（提案）は、使っている範囲の直後に、今の枠の次として置いてある。
//! 今の枠が進むと、そのままでは誰にも見つからなくなる。[`plan`] は、同じ更新を新しい枠の次として
//! 組み直し、新しい使っている範囲の直後に置く。
use crate::digest::Sha256Digest;
use crate::error::Error;
use crate::generation::{Generation, GenerationPackage, PreviousGeneration, Profile};
use crate::image::{
    CurrentGeneration, GenerationRef, IMAGE_BLOCK_BYTES, ImageIndex, ObjectRef, Superblock,
    blocks_for,
};
use crate::image_read::{check_index_update, check_slot_update};
use alloc::string::String;
use alloc::vec::Vec;

/// 今の世代に加える変更。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// 入れる。同じ名前のものとは置き換わる。
    Put(GenerationPackage),
    /// この名前のものを外す。
    Take(String),
}

impl Change {
    fn applied(&self, to: &[GenerationPackage]) -> Vec<GenerationPackage> {
        let name = match self {
            Self::Put(package) => &package.name,
            Self::Take(name) => name,
        };
        let mut packages: Vec<_> = to.iter().filter(|p| p.name != *name).cloned().collect();
        if let Self::Put(package) = self {
            packages.push(package.clone());
        }
        packages
    }
}

/// 届いているがまだ入っていない更新。
#[derive(Debug, Clone)]
pub struct Waiting {
    pub superblock: Superblock,
    pub index: ImageIndex,
    /// 更新が今にする世代。
    pub system: Generation,
    pub user: Generation,
}

/// 書く手順: `appends` を全部書いてから、枠 `slot` に `slot_bytes` を書く。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageChange {
    /// 像の先頭からのバイト位置（ブロックの境目）と中身（ブロックの倍数）。
    pub appends: Vec<(u64, Vec<u8>)>,
    pub slot: usize,
    pub slot_bytes: Vec<u8>,
    pub superblock: Superblock,
    /// 新しい今の世代。
    pub generation: Generation,
}

fn refused(reason: &'static str) -> Error {
    Error::ImageFormat { reason }
}

/// 書き足す場所。
struct Room {
    block: u64,
    appends: Vec<(u64, Vec<u8>)>,
}

impl Room {
    fn put(&mut self, mut bytes: Vec<u8>) -> ObjectRef {
        let object = ObjectRef {
            sha256: Sha256Digest::of(&bytes),
            offset: self.block * IMAGE_BLOCK_BYTES,
            length: bytes.len() as u64,
        };
        self.block += blocks_for(object.length);
        bytes.resize((blocks_for(object.length) * IMAGE_BLOCK_BYTES) as usize, 0);
        self.appends.push((object.offset, bytes));
        object
    }

    /// 索引を置き、`before` の次の枠にする。
    fn index(&mut self, before: &Superblock, index: &ImageIndex) -> Superblock {
        let placed = self.put(index.encode());
        Superblock {
            sequence: before.sequence + 1,
            used_blocks: self.block,
            index_offset: placed.offset,
            index_length: placed.length,
            index_sha256: placed.sha256,
            ..*before
        }
    }
}

/// 世代の表の 1 行を足し、記録を置く。
fn record(
    room: &mut Room,
    objects: &mut Vec<ObjectRef>,
    generations: &mut Vec<GenerationRef>,
    generation: &Generation,
) -> CurrentGeneration {
    let object = room.put(generation.to_canonical().into_bytes());
    let id = object.sha256;
    objects.push(object);
    generations.push(GenerationRef {
        profile: generation.profile,
        number: generation.number,
        id,
    });
    CurrentGeneration {
        number: generation.number,
        id,
    }
}

fn set(superblock: &mut Superblock, profile: Profile, to: CurrentGeneration) -> Result<(), Error> {
    match profile {
        Profile::System => superblock.system = to,
        Profile::User => superblock.user = to,
        Profile::Shelf => return Err(refused("棚に今の世代は無い")),
    }
    Ok(())
}

/// 今の枠 `current`（枠 `current_slot`、索引 `index`）の像で、今の世代 `now` に `change` を加えた
/// 新しい世代を今にする手順。`waiting` は、届いているがまだ入っていない更新。
///
/// 入れるパッケージは索引にあること。説明書きどうしの決まり（[`Generation::check_manifests`]）は、
/// 呼ぶ側が `generation` で確かめる。
pub fn plan(
    current_slot: usize,
    current: &Superblock,
    index: &ImageIndex,
    now: &Generation,
    change: &Change,
    waiting: Option<&Waiting>,
) -> Result<ImageChange, Error> {
    let profile = now.profile;
    let held = current.current(profile);
    if held.number != now.number || held.id != now.id() {
        return Err(refused("変える世代が今の世代でない"));
    }
    let known = waiting.iter().flat_map(|waits| &waits.index.generations);
    let last = known
        .chain(&index.generations)
        .filter(|held| held.profile == profile)
        .map(|held| held.number)
        .max()
        .unwrap_or(0);
    let before = |number, id| Some(PreviousGeneration { number, id });
    let next = Generation::new(
        profile,
        last + 1,
        before(held.number, held.id),
        change.applied(&now.packages),
    )?;
    if next.packages == now.packages {
        return Err(refused("今の世代と同じになる"));
    }

    // What waits stays on the disk with the new state: its files are in the
    // new used range, so the new index has to name them.
    let (mut objects, mut packages) = (index.objects.clone(), index.packages.clone());
    let mut gates = index.gates.clone();
    if let Some(waits) = waiting {
        let new = |sha: &ObjectRef| index.object(&sha.sha256).is_none();
        objects.extend(waits.index.objects.iter().copied().filter(new));
        let new = |id: &Sha256Digest| index.package(id).is_none();
        packages.extend(waits.index.packages.iter().filter(|p| new(&p.id)));
        let new = |id: &Sha256Digest| index.gate(id).is_none();
        gates.extend(waits.index.gates.iter().filter(|g| new(&g.package)));
    }
    if let Some(missing) = next
        .packages
        .iter()
        .find(|package| !packages.iter().any(|known| known.id == package.id))
    {
        return Err(Error::GenerationUnknownPackage { id: missing.id });
    }
    let mut generations = index.generations.clone();
    let start = waiting.map_or(0, |waits| waits.superblock.used_blocks);
    let mut room = Room {
        block: start.max(current.used_blocks),
        appends: Vec::new(),
    };
    let made = record(&mut room, &mut objects, &mut generations, &next);
    let indexed = |objects: &Vec<_>, generations| {
        ImageIndex::new(objects.clone(), packages.clone(), generations)?
            .with_gates(gates.clone())?
            .with_rollbacks(index.rollbacks.clone())
    };
    let next_index = indexed(&objects, generations.clone())?;
    let mut superblock = room.index(current, &next_index);
    set(&mut superblock, profile, made)?;
    let slot_bytes = superblock.encode()?;
    check_slot_update(current, &slot_bytes)?;
    check_index_update(index, &superblock, &next_index.encode())?;

    // The place where the next update is looked for: what lay there before
    // is nothing of this state.
    let head = room.block;
    room.block += 1;
    let mut proposal = alloc::vec![0; IMAGE_BLOCK_BYTES as usize];
    if let Some(waits) = waiting {
        let mut then = superblock;
        let mut any = false;
        for theirs in [&waits.system, &waits.user] {
            let their = waits.superblock.current(theirs.profile);
            if their == current.current(theirs.profile) {
                continue;
            }
            if theirs.profile != profile {
                generations.push(GenerationRef {
                    profile: theirs.profile,
                    number: their.number,
                    id: their.id,
                });
                set(&mut then, theirs.profile, their)?;
                any = true;
                continue;
            }
            let packages = match change {
                // The update brings its own version of it.
                Change::Put(package)
                    if theirs
                        .packages
                        .iter()
                        .any(|p| p.name == package.name && !now.packages.contains(p)) =>
                {
                    theirs.packages.clone()
                }
                _ => change.applied(&theirs.packages),
            };
            let both = Generation::new(
                profile,
                next.number + 1,
                before(made.number, made.id),
                packages,
            )?;
            if both.packages != next.packages {
                let made = record(&mut room, &mut objects, &mut generations, &both);
                set(&mut then, profile, made)?;
                any = true;
            }
        }
        if any {
            let then_index = indexed(&objects, generations)?;
            let placed = room.index(&superblock, &then_index);
            then = Superblock {
                system: then.system,
                user: then.user,
                ..placed
            };
            proposal = then.encode()?;
            check_slot_update(&superblock, &proposal)?;
            check_index_update(&next_index, &then, &then_index.encode())?;
        }
    }
    room.appends.push((head * IMAGE_BLOCK_BYTES, proposal));
    Ok(ImageChange {
        appends: room.appends,
        slot: 1 - current_slot,
        slot_bytes,
        superblock,
        generation: next,
    })
}
