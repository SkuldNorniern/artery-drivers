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

/// The gates clockd knows, each with the register facts that let clockd touch it.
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
    Gate {
        bank: Bank::Mmsys,
        index: 0x01,
        name: "mutex0",
        facts: None,
    },
    Gate {
        bank: Bank::Mmsys,
        index: 0x14,
        name: "dsc_wrap0",
        facts: None,
    },
    Gate {
        bank: Bank::Mmsys,
        index: 0x15,
        name: "dsi0_engine",
        facts: None,
    },
    Gate {
        bank: Bank::Mmsys,
        index: 0x2b,
        name: "dsi0_digital",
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

    // Rule: the display gates are the indices the panel's device tree nodes name, so a clock
    // request for the DSI engine reaches the gate the DSI node's clock list names.
    #[test]
    fn the_display_clock_indices_of_the_device_tree_name_their_gates() {
        assert_eq!(
            find(GATES, Bank::Mmsys, 0x15).map(|g| g.name),
            Some("dsi0_engine")
        );
        assert_eq!(
            find(GATES, Bank::Mmsys, 0x2b).map(|g| g.name),
            Some("dsi0_digital")
        );
        assert_eq!(
            find(GATES, Bank::Mmsys, 0x14).map(|g| g.name),
            Some("dsc_wrap0")
        );
    }

    #[test]
    fn an_index_in_the_other_bank_names_no_gate() {
        assert_eq!(find(GATES, Bank::PericfgAo, 239), None);
        assert_eq!(find(GATES, Bank::Topckgen, 21), None);
    }
}
