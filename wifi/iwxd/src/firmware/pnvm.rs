use super::Error;
use super::tlv::{Tlvs, le16, le32};

pub const MAX_CHUNKS: usize = 64;

const KIND_SEC_RT: u32 = 19;
const KIND_HW_TYPE: u32 = 58;
const KIND_PNVM_VERSION: u32 = 62;
const KIND_PNVM_SKU: u32 = 64;
const RETIRED_SEPARATOR: u32 = 0xDDDD_EEEE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    pub mac_type: u16,
    pub rf_id: u16,
    pub sku: [u32; 3],
}

#[derive(Debug, Clone)]
pub struct Pnvm<'a> {
    pub version: u32,
    chunks: [&'a [u8]; MAX_CHUNKS],
    count: usize,
}

fn sku_of(data: &[u8]) -> Result<[u32; 3], Error> {
    match (le32(data, 0), le32(data, 4), le32(data, 8)) {
        (Some(a), Some(b), Some(c)) => Ok([a, b, c]),
        _ => Err(Error::BadLength(KIND_PNVM_SKU)),
    }
}

impl<'a> Pnvm<'a> {
    pub fn parse(bytes: &'a [u8], target: Target) -> Result<Self, Error> {
        let mut walk = Tlvs::new(bytes);
        let mut refusal = Error::NoMatch;
        while let Some(tlv) = walk.next() {
            let tlv = tlv?;
            if tlv.kind != KIND_PNVM_SKU || sku_of(tlv.data)? != target.sku {
                continue;
            }
            match Self::section(walk, target) {
                Ok(found) => return Ok(found),
                Err(error) => refusal = error,
            }
        }
        Err(refusal)
    }

    fn section(walk: Tlvs<'a>, target: Target) -> Result<Self, Error> {
        let mut pnvm = Self {
            version: 0,
            chunks: [&[]; MAX_CHUNKS],
            count: 0,
        };
        let mut hardware = false;
        for tlv in walk {
            let tlv = tlv?;
            match tlv.kind {
                KIND_PNVM_SKU => break,
                KIND_PNVM_VERSION => {
                    pnvm.version = le32(tlv.data, 0).ok_or(Error::BadLength(tlv.kind))?
                }
                KIND_HW_TYPE if !hardware => {
                    let (Some(mac), Some(rf)) = (le16(tlv.data, 0), le16(tlv.data, 2)) else {
                        return Err(Error::BadLength(tlv.kind));
                    };
                    hardware = mac == target.mac_type && rf == target.rf_id;
                }
                KIND_SEC_RT => {
                    let offset = le32(tlv.data, 0).ok_or(Error::BadLength(tlv.kind))?;
                    if offset == RETIRED_SEPARATOR {
                        continue;
                    }
                    let slot = pnvm
                        .chunks
                        .get_mut(pnvm.count)
                        .ok_or(Error::TooManySections)?;
                    *slot = &tlv.data[4..];
                    pnvm.count += 1;
                }
                _ => {}
            }
        }
        if !hardware || pnvm.count == 0 {
            return Err(Error::NoMatch);
        }
        Ok(pnvm)
    }

    pub fn chunks(&self) -> &[&'a [u8]] {
        &self.chunks[..self.count]
    }

    pub fn bytes(&self) -> usize {
        self.chunks().iter().map(|chunk| chunk.len()).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synthetic::{self, MAC_TYPE, RF_ID, SKU, TARGET};

    #[test]
    fn pnvm_chunks_keep_file_order_and_bytes_sums_them() {
        let bytes = synthetic::pnvm();
        let pnvm = Pnvm::parse(&bytes, TARGET).unwrap();
        assert_eq!(pnvm.chunks().len(), 2);
        assert_eq!(pnvm.chunks()[0], &[0xa5u8; 96][..]);
        assert_eq!(pnvm.chunks()[1], &[0x5au8; 40][..]);
        assert_eq!(pnvm.bytes(), 96 + 40);
    }

    #[test]
    fn pnvm_refuses_a_target_with_another_sku_or_rf_id() {
        let bytes = synthetic::pnvm();
        let other_sku = Target {
            sku: [1, 2, 3],
            ..TARGET
        };
        assert_eq!(Pnvm::parse(&bytes, other_sku).unwrap_err(), Error::NoMatch);
        let other_rf = Target {
            rf_id: TARGET.rf_id + 1,
            ..TARGET
        };
        assert_eq!(Pnvm::parse(&bytes, other_rf).unwrap_err(), Error::NoMatch);
    }

    #[test]
    fn pnvm_keeps_searching_past_a_sku_match_with_other_hardware() {
        let mut bytes = synthetic::pnvm_sku(SKU);
        for entry in synthetic::pnvm_section(1, 0x999, 0x999, &[&[1; 4]]) {
            bytes.extend(entry);
        }
        bytes.extend(synthetic::pnvm_sku(SKU));
        for entry in synthetic::pnvm_section(2, MAC_TYPE, RF_ID, &[&[7; 4]]) {
            bytes.extend(entry);
        }
        let pnvm = Pnvm::parse(&bytes, TARGET).unwrap();
        assert_eq!(pnvm.version, 2);
    }

    #[test]
    fn truncated_matching_pnvm_section_is_reported_as_truncated() {
        let mut bytes = synthetic::pnvm();
        bytes.truncate(bytes.len() - 5);
        assert_eq!(Pnvm::parse(&bytes, TARGET).unwrap_err(), Error::Truncated);
    }
}
