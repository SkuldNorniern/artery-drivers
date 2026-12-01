use crate::elf::{Error as ElfError, symbol_bytes, synthetic_object};
use crate::format::{Error as FormatError, convert};
use crate::{Cut, Error, Kind, PARTS, Part, cut};
use blake3::hash;

const SYMBOL: &str = "ucode29_mimo";

fn digest(bytes: &[u8]) -> &'static str {
    Box::leak(hash(bytes).to_hex().as_str().to_owned().into_boxed_str())
}

#[test]
fn symbol_bytes_returns_exactly_the_bytes_of_the_named_object() {
    let rodata = [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
    let object = synthetic_object(&rodata, &[("other", 1, 0, 4), (SYMBOL, 1, 4, 8)]);
    assert_eq!(symbol_bytes(&object, SYMBOL), Ok(&rodata[4..12]));
}

#[test]
fn a_symbol_that_is_not_in_the_object_is_refused() {
    let object = synthetic_object(&[0; 8], &[("other", 1, 0, 8)]);
    assert_eq!(symbol_bytes(&object, SYMBOL), Err(ElfError::Missing));
}

#[test]
fn a_symbol_defined_twice_is_refused_rather_than_picking_one() {
    let object = synthetic_object(&[0; 16], &[(SYMBOL, 1, 0, 8), (SYMBOL, 1, 8, 8)]);
    assert_eq!(symbol_bytes(&object, SYMBOL), Err(ElfError::Duplicate));
}

#[test]
fn an_undefined_symbol_is_refused() {
    let object = synthetic_object(&[0; 8], &[(SYMBOL, 0, 0, 8)]);
    assert_eq!(symbol_bytes(&object, SYMBOL), Err(ElfError::Undefined));
}

#[test]
fn a_symbol_that_runs_past_its_section_is_refused() {
    let object = synthetic_object(&[0; 8], &[(SYMBOL, 1, 4, 8)]);
    assert_eq!(symbol_bytes(&object, SYMBOL), Err(ElfError::OutOfSection));
}

#[test]
fn bytes_that_are_not_an_elf_object_are_refused() {
    assert_eq!(
        symbol_bytes(b"not an object at all, just text", SYMBOL),
        Err(ElfError::NotElf)
    );
}

#[test]
fn ucode_words_are_big_endian_under_a_byte_length_header() {
    let bytes = [0x78, 0x56, 0x34, 0x12, 0xaa, 0xbb, 0xcc, 0xdd];
    let out = convert(Kind::Ucode, &bytes).unwrap();
    assert_eq!(
        out,
        [
            b'u', 1, 0, 0, 0, 0, 0, 8, 0x12, 0x34, 0x56, 0x78, 0xdd, 0xcc, 0xbb, 0xaa
        ]
    );
}

#[test]
fn ucode_whose_length_is_not_whole_words_is_refused() {
    assert_eq!(convert(Kind::Ucode, &[0; 6]), Err(FormatError::UcodeLength));
}

#[test]
fn initvals_records_become_two_or_four_byte_entries_under_a_count_header() {
    let mut records = Vec::new();
    records.extend([0x86, 0x06, 0x02, 0x00, 0xd0, 0x09, 0x00, 0x00]);
    records.extend([0x60, 0x01, 0x04, 0x00, 0x03, 0x00, 0x01, 0x00]);
    let out = convert(Kind::Initvals, &records).unwrap();
    assert_eq!(
        out,
        [
            b'i', 1, 0, 0, 0, 0, 0, 2, 0x06, 0x86, 0x09, 0xd0, 0x81, 0x60, 0x00, 0x01, 0x00, 0x03
        ]
    );
}

#[test]
fn initvals_value_too_wide_for_two_bytes_is_refused() {
    let record = [0x86, 0x06, 0x02, 0x00, 0x00, 0x00, 0x01, 0x00];
    assert_eq!(
        convert(Kind::Initvals, &record),
        Err(FormatError::ValueSize)
    );
}

#[test]
fn cut_writes_each_part_when_its_digest_matches() {
    let rodata = [0x78, 0x56, 0x34, 0x12];
    let object = synthetic_object(&rodata, &[(SYMBOL, 1, 0, 4)]);
    let expected = convert(Kind::Ucode, &rodata).unwrap();
    let parts = [Part {
        symbol: SYMBOL,
        kind: Kind::Ucode,
        package: "bcm4331-ucode@6.30.163.46",
        blake3: digest(&expected),
    }];
    assert_eq!(
        cut(&object, &parts),
        Ok(vec![Cut {
            package: "bcm4331-ucode@6.30.163.46",
            bytes: expected
        }])
    );
}

#[test]
fn cut_refuses_a_part_whose_digest_differs_from_the_known_one() {
    let object = synthetic_object(&[0x78, 0x56, 0x34, 0x12], &[(SYMBOL, 1, 0, 4)]);
    let parts = [Part {
        symbol: SYMBOL,
        kind: Kind::Ucode,
        package: "bcm4331-ucode@6.30.163.46",
        blake3: digest(b"some other firmware"),
    }];
    assert_eq!(
        cut(&object, &parts),
        Err(Error::Digest("bcm4331-ucode@6.30.163.46"))
    );
}

#[test]
fn known_parts_name_the_three_bcm4331_packages_at_6_30_163_46() {
    let packages: Vec<&str> = PARTS.iter().map(|part| part.package).collect();
    assert_eq!(
        packages,
        [
            "bcm4331-ucode@6.30.163.46",
            "bcm4331-initvals@6.30.163.46",
            "bcm4331-bsinit@6.30.163.46"
        ]
    );
}
