use clockproto::Bank;

/// The register facts clockd needs to drive a gate. The offsets are into the bank's window and
/// `bit` is the gate's bit in the set, clear and status registers. A gate without these facts is
/// refused, so a wrong offset can never reach a register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegisterFacts {
    pub set: u32,
    pub clear: u32,
    pub status: u32,
    pub bit: u8,
}

/// One clock gate, named by the bank and index the device tree gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gate {
    pub bank: Bank,
    pub index: u16,
    pub name: &'static str,
    pub facts: Option<RegisterFacts>,
}

/// The gates clockd knows. Every entry is refused until its register facts are proven; the facts
/// and their sources are in the MT6897 clock facts note.
pub const GATES: &[Gate] = &[
    Gate {
        bank: Bank::Topckgen,
        index: 239,
        name: "usb_ck",
        facts: None,
    },
    Gate {
        bank: Bank::Topckgen,
        index: 240,
        name: "ssusb_xhci_ck",
        facts: None,
    },
    Gate {
        bank: Bank::PericfgAo,
        index: 21,
        name: "peraop_ssusb0_frmcnt",
        facts: None,
    },
];

/// The gate a bank and index name, or `None` when the table has no such gate.
pub fn find(gates: &[Gate], bank: Bank, index: u16) -> Option<&Gate> {
    gates
        .iter()
        .find(|gate| gate.bank == bank && gate.index == index)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_usb_clock_indices_of_the_device_tree_name_their_gates() {
        assert_eq!(
            find(GATES, Bank::Topckgen, 239).map(|g| g.name),
            Some("usb_ck")
        );
        assert_eq!(
            find(GATES, Bank::Topckgen, 240).map(|g| g.name),
            Some("ssusb_xhci_ck")
        );
        assert_eq!(
            find(GATES, Bank::PericfgAo, 21).map(|g| g.name),
            Some("peraop_ssusb0_frmcnt")
        );
    }

    #[test]
    fn an_index_in_the_other_bank_names_no_gate() {
        assert_eq!(find(GATES, Bank::PericfgAo, 239), None);
        assert_eq!(find(GATES, Bank::Topckgen, 21), None);
    }
}
