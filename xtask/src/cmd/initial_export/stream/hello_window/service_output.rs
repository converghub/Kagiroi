use anyhow::{Context, Result, ensure};
use serde_json::Value;
use sha2::{Digest, Sha256};

type Spawn = (u32, u64, u64);

#[derive(Default)]
pub(super) struct ServiceOutput {
    owner: Option<Spawn>,
    bytes: Vec<u8>,
}

impl ServiceOutput {
    pub(super) fn push(&mut self, owner: Spawn, offset: usize, bytes: &[u8]) -> Result<()> {
        ensure!(
            offset == self.bytes.len()
                && !bytes.is_empty()
                && bytes.len() <= abi::klog2::SELF_HOST_SERVICE_FRAGMENT_BYTES
                && self.owner.is_none_or(|previous| previous == owner)
                && bytes.len() <= abi::klog2::SELF_HOST_SERVICE_OUTPUT_MAX - offset,
            "SELF_HOST_OUTPUT_SEQUENCE_INVALID"
        );
        self.bytes.try_reserve(bytes.len())?;
        self.bytes.extend_from_slice(bytes);
        self.owner = Some(owner);
        Ok(())
    }

    pub(super) fn verify(&self, owner: Spawn, record: &Value) -> Result<&[u8]> {
        ensure!(
            self.owner == Some(owner) && record["service_compiled"] == true,
            "SELF_HOST_OUTPUT_OWNER_MISMATCH"
        );
        let (elf, tail) = image(&self.bytes, &record["elf_sha256"])?;
        ensure!(tail.is_empty(), "SELF_HOST_OUTPUT_TRAILING_BYTES");
        Ok(elf)
    }
}

fn image<'a>(input: &'a [u8], digest: &Value) -> Result<(&'a [u8], &'a [u8])> {
    let (size, data) = input
        .split_first_chunk::<4>()
        .context("SELF_HOST_OUTPUT_MISSING_LENGTH")?;
    let size = u32::from_le_bytes(*size) as usize;
    ensure!(
        (64..=2 * 1024 * 1024).contains(&size),
        "SELF_HOST_OUTPUT_SIZE_INVALID"
    );
    let (elf, tail) = data
        .split_at_checked(size)
        .context("SELF_HOST_OUTPUT_TRUNCATED")?;
    ensure!(
        elf.starts_with(b"\x7fELF\x02\x01\x01")
            && u16::from_le_bytes(elf[16..18].try_into()?) == 2
            && u16::from_le_bytes(elf[18..20].try_into()?) == 183
            && digest.as_str() == Some(hex::encode(Sha256::digest(elf)).as_str()),
        "SELF_HOST_OUTPUT_ELF_MISMATCH"
    );
    Ok((elf, tail))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn transfers_only_the_digest_bound_image_from_the_waited_spawn() {
        let owner = (42, 16, 1);
        let mut elf = [0u8; 128];
        elf[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        elf[16..18].copy_from_slice(&2u16.to_le_bytes());
        elf[18..20].copy_from_slice(&183u16.to_le_bytes());
        let mut data = (elf.len() as u32).to_le_bytes().to_vec();
        data.extend(elf);
        let mut output = ServiceOutput::default();
        for (i, chunk) in data.chunks(37).enumerate() {
            output.push(owner, i * 37, chunk).unwrap();
        }
        let expected =
            json!({"service_compiled":true,"elf_sha256":hex::encode(Sha256::digest(elf))});
        assert_eq!(output.verify(owner, &expected).unwrap(), elf);
        assert!(output.verify((42, 16, 2), &expected).is_err());
        assert!(output.push(owner, 0, &[3]).is_err());
        assert!(output.push((42, 16, 2), data.len(), &[3]).is_err());
        for index in [0, 4, 100, 131] {
            output.bytes[index] ^= 1;
            assert!(output.verify(owner, &expected).is_err());
            output.bytes[index] ^= 1;
        }
        output.push(owner, data.len(), &[3]).unwrap();
        assert!(output.verify(owner, &expected).is_err());
    }
}
