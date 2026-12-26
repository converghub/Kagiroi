//! Windows PE static TLS for the console's single private x86-64 thread.
//! Only virtual addresses from this session appear in the GS-relative TEB.
//! Callback addresses are captured before execution, never read back from
//! mutable guest memory during process startup or shutdown.
use super::*;
use layout::Object;

struct Template {
    slot: u64,
    index_address: u64,
    source: u64,
    initialized: u64,
    offset: u64,
}

/// Reserve the TEB and TLS vector in the same 128 MiB budget as all images,
/// stacks and TLS blocks. Desktop programs also use the TEB without TLS.
pub(super) fn install(
    objects: &[Object],
    catalog: &mut link::Catalog,
    stack_base: u64,
) -> Result<Option<(u64, u64)>> {
    let mut templates = Vec::new();
    // Desktop also keeps the PEB and process parameters adjacent. Keep
    // the first template aligned to the strongest PE alignment (8192).
    let mut span = if cfg!(feature = "kapp") {
        6 * PAGE
    } else {
        2 * PAGE
    };
    for (i, object) in objects.iter().enumerate() {
        let (rva, size) = object.tls;
        if size == 0 {
            continue;
        }
        check(size == 40 && rva % 8 == 0, "invalid PE TLS directory")?;
        let fields = object.table(rva, size)?;
        let flags = fields.u32(36)?;
        let alignment = (flags >> 20) & 15;
        check(
            flags & !0x00f00000 == 0 && alignment <= 14,
            "invalid PE TLS alignment",
        )?;
        let start = object.relocated_rva(rva)?;
        let end = object.relocated_rva(rva + 8)?;
        let (source, initialized) = match (start, end) {
            (None, None) => (0, 0),
            (Some(lo), Some(hi)) if lo <= hi => {
                if hi > lo {
                    object.table(lo, hi - lo)?;
                }
                (object.base + lo, hi - lo)
            }
            _ => return Err("invalid PE TLS template".into()),
        };
        let index = object
            .relocated_rva(rva + 16)?
            .ok_or("missing PE TLS index")?;
        check(index % 4 == 0, "misaligned PE TLS index")?;
        object.writable(index, 4)?;
        if let Some(array) = object.relocated_rva(rva + 24)? {
            check(array % 8 == 0, "misaligned PE TLS callbacks")?;
            let callbacks = &mut catalog.modules[i].callbacks;
            loop {
                let offset = 8 * callbacks.len() as u64;
                object.table(array, offset + 8)?;
                let Some(callback) = object.relocated_rva(array + offset)? else {
                    break;
                };
                check(callbacks.len() < 64, "too many PE TLS callbacks")?;
                object.executable(callback)?;
                callbacks.push(object.base + callback);
            }
        }
        templates.push(Template {
            slot: i as u64,
            index_address: object.base + index,
            source,
            initialized,
            offset: span,
        });
        // The strongest legal alignment in the directory is 8192 bytes.
        // Keep even an empty callback-only block distinct from its peers.
        let bytes = initialized + fields.u32(32)?;
        span += (bytes.max(1) + 8191) & !8191;
        check(span <= 128 * 1024 * 1024, "PE TLS memory limit")?;
    }
    if templates.is_empty() && !cfg!(feature = "kapp") {
        return Ok(None);
    }
    let teb = layout::private_space(objects, None, span)?;
    // TEB.TlsSlots and LastStatusValue live in the second TEB page.
    let vector = teb
        + if cfg!(feature = "kapp") {
            4 * PAGE
        } else {
            PAGE
        };
    map(teb, span)?;
    store(teb + 0x08, STACK_TOP)?;
    store(teb + 0x10, stack_base)?;
    store(teb + 0x30, teb)?;
    store(teb + 0x58, vector)?;
    for t in templates {
        store(vector + 8 * t.slot, teb + t.offset)?;
        write(t.index_address, &(t.slot as u32).to_le_bytes())?;
        // Copy the relocated initialized bytes. The fresh mapping supplies
        // zero-fill, including a possibly large uninitialized tail.
        let mut buffer = [0; PAGE as usize];
        let mut copied = 0;
        while copied < t.initialized {
            let n = (t.initialized - copied).min(PAGE);
            read(t.source + copied, &mut buffer[..n as usize])?;
            write(teb + t.offset + copied, &buffer[..n as usize])?;
            copied += n;
        }
    }
    cpu::set_reg(18, teb);
    Ok(Some((teb, teb + span)))
}
