use super::Error;
use super::pnvm::{Pnvm, Target};
use super::tlv::Tlvs;
use super::ucode::{
    API_NEW_VERSION, CAPA_FRAGMENTED_PNVM_IMG, CAPA_TLC_OFFLOAD, FLAG_MFP, Ucode, Version,
};
use crate::synthetic::{self, TARGET, container, section, tlv, word};

#[test]
fn a_container_yields_its_header_and_flags_and_loader() {
    let bytes = synthetic::ucode();
    let ucode = Ucode::parse(&bytes).unwrap();
    assert_eq!(ucode.human, b"77.synthetic.");
    assert_eq!(ucode.version, 0x4d00_0000);
    assert_eq!(ucode.build, 9001);
    assert_eq!(ucode.flags & FLAG_MFP, FLAG_MFP);
    assert_eq!(ucode.loader, synthetic::LOADER);
    assert_eq!(ucode.cpus, 2);
    assert_eq!(ucode.phy_sku, Some(0x30));
    assert_eq!(ucode.stations, Some(16));
    assert_eq!(
        ucode.firmware_version,
        Some(Version {
            major: 77,
            minor: 0xdead,
            local: 3
        })
    );
}

#[test]
fn api_and_capability_words_are_addressed_by_index_and_bit() {
    let bytes = synthetic::ucode();
    let ucode = Ucode::parse(&bytes).unwrap();
    assert!(ucode.has_api(API_NEW_VERSION));
    assert!(!ucode.has_api(API_NEW_VERSION + 1));
    assert!(ucode.has_capa(CAPA_FRAGMENTED_PNVM_IMG));
    assert!(!ucode.has_capa(CAPA_TLC_OFFLOAD));
    assert!(!ucode.has_capa(10_000));
}

#[test]
fn sections_split_into_lmac_umac_and_paging_at_the_separators() {
    let bytes = synthetic::ucode();
    let ucode = Ucode::parse(&bytes).unwrap();
    let image = ucode.image().unwrap();
    assert_eq!(image.lmac.len(), 2);
    assert_eq!(image.lmac[0].data.len(), 300);
    assert_eq!(image.lmac[1].offset, 0x200);
    assert_eq!(image.umac.len(), 1);
    assert_eq!(image.umac[0].data.len(), 4096);
    assert_eq!(image.paging.len(), 1);
    assert_eq!(image.paging[0].data, &[4u8; 64]);
}

#[test]
fn an_image_without_separators_is_all_lmac() {
    let bytes = container(&[
        section(19, 0x100, &[1; 8]),
        section(19, 0x200, &[2; 8]),
        tlv(52, b"iml"),
    ]);
    let ucode = Ucode::parse(&bytes).unwrap();
    let image = ucode.image().unwrap();
    assert_eq!(image.lmac.len(), 2);
    assert!(image.umac.is_empty() && image.paging.is_empty());
}

#[test]
fn command_versions_are_looked_up_by_command_and_group() {
    let bytes = synthetic::ucode();
    let ucode = Ucode::parse(&bytes).unwrap();
    assert_eq!(ucode.cmd_version(0x4, 0x0), Some((3, 1)));
    assert_eq!(ucode.cmd_version(0xfe, 0xc), Some((2, 0)));
    assert_eq!(ucode.cmd_version(0x4, 0xc), None);
}

#[test]
fn unknown_kinds_are_skipped() {
    let mut bytes = synthetic::ucode();
    bytes.extend(tlv(0x0fff_0000, b"later-api"));
    assert!(Ucode::parse(&bytes).is_ok());
}

#[test]
fn a_container_without_the_magic_is_refused() {
    let mut bytes = synthetic::ucode();
    bytes[4] ^= 1;
    assert_eq!(Ucode::parse(&bytes).unwrap_err(), Error::BadMagic);
    let mut legacy = synthetic::ucode();
    legacy[0] = 1;
    assert_eq!(Ucode::parse(&legacy).unwrap_err(), Error::BadMagic);
}

#[test]
fn a_tlv_that_runs_past_the_end_is_refused() {
    let bytes = synthetic::ucode();
    let cut = &bytes[..bytes.len() - 3];
    assert_eq!(Ucode::parse(cut).unwrap_err(), Error::Truncated);
    assert_eq!(Ucode::parse(&bytes[..40]).unwrap_err(), Error::Truncated);
}

#[test]
fn a_fixed_size_tlv_of_the_wrong_size_is_refused() {
    let bytes = container(&[section(19, 0, &[0; 4]), tlv(52, b"iml"), tlv(29, &[0; 4])]);
    assert_eq!(Ucode::parse(&bytes).unwrap_err(), Error::BadLength(29));
}

#[test]
fn a_cpu_count_outside_one_or_two_is_refused() {
    let bytes = container(&[tlv(27, &word(3))]);
    assert_eq!(Ucode::parse(&bytes).unwrap_err(), Error::BadValue(27));
}

#[test]
fn a_container_with_no_sections_or_no_loader_is_refused() {
    let none = container(&[tlv(52, b"iml")]);
    assert_eq!(Ucode::parse(&none).unwrap_err(), Error::NoSections);
    let no_loader = container(&[section(19, 0, &[0; 4])]);
    assert_eq!(Ucode::parse(&no_loader).unwrap_err(), Error::NoLoader);
}

#[test]
fn more_sections_than_the_device_table_holds_is_refused() {
    let many: Vec<_> = (0..200).map(|_| section(19, 1, &[0; 4])).collect();
    let bytes = container(&many);
    assert_eq!(Ucode::parse(&bytes).unwrap_err(), Error::TooManySections);
    let sixty_five: Vec<_> = (0..65)
        .map(|_| section(19, 1, &[0; 4]))
        .chain([tlv(52, b"iml")])
        .collect();
    let bytes = container(&sixty_five);
    let ucode = Ucode::parse(&bytes).unwrap();
    assert_eq!(ucode.image().unwrap_err(), Error::TooManySections);
}

#[test]
fn the_tlv_walker_pads_to_four_bytes_and_tolerates_a_missing_final_pad() {
    let mut bytes = tlv(1, &[1, 2, 3]);
    bytes.extend(tlv(2, &[9, 9, 9, 9, 9]));
    bytes.truncate(bytes.len() - 3);
    let all: Vec<_> = Tlvs::new(&bytes).collect::<Result<_, _>>().unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].data, &[1, 2, 3]);
    assert_eq!(all[1].data, &[9, 9, 9, 9, 9]);
}

#[test]
fn pnvm_selects_the_section_for_the_device_sku_and_keeps_chunk_order() {
    let bytes = synthetic::pnvm();
    let pnvm = Pnvm::parse(&bytes, TARGET).unwrap();
    assert_eq!(pnvm.version, 0x0102_0304);
    assert_eq!(pnvm.chunks().len(), 2);
    assert_eq!(pnvm.chunks()[0], &[0xa5u8; 96][..]);
    assert_eq!(pnvm.chunks()[1], &[0x5au8; 40][..]);
    assert_eq!(pnvm.bytes(), 136);
}

#[test]
fn pnvm_for_another_sku_or_hardware_is_not_a_match() {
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
fn pnvm_continues_to_a_later_section_when_the_first_sku_match_has_wrong_hardware() {
    let mut bytes = synthetic::pnvm_sku(synthetic::SKU);
    for entry in synthetic::pnvm_section(1, 0x999, 0x999, &[&[1; 4]]) {
        bytes.extend(entry);
    }
    bytes.extend(synthetic::pnvm_sku(synthetic::SKU));
    for entry in synthetic::pnvm_section(2, synthetic::MAC_TYPE, synthetic::RF_ID, &[&[7; 4]]) {
        bytes.extend(entry);
    }
    let pnvm = Pnvm::parse(&bytes, TARGET).unwrap();
    assert_eq!(pnvm.version, 2);
}

#[test]
fn pnvm_with_a_truncated_matching_section_reports_the_truncation() {
    let mut bytes = synthetic::pnvm();
    bytes.truncate(bytes.len() - 5);
    assert_eq!(Pnvm::parse(&bytes, TARGET).unwrap_err(), Error::Truncated);
}
