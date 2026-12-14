//! The MT6897 USB host as the ROW device tree describes it. Addresses and indices are the ones in
//! the merged tree of the ROW build. The facts note records where each value comes from.

use crate::ippc::Mode;

/// The match key of the xHCI child node, `xhci0@11200000`, under the MTU3 node `usb0@11201000`.
pub const MATCH: &str = "mediatek,mtk-xhci@11200000";

/// The xHCI register window, as the tree declares it: 4 KiB at the base of the child node.
pub const XHCI_BASE: u64 = 0x1120_0000;
pub const XHCI_BYTES: u32 = 0x1000;

/// The IPPC window, the second `reg` entry of the MTU3 parent. It is not a node of its own.
pub const IPPC_BASE: u64 = 0x1120_3e00;
pub const IPPC_BYTES: u32 = 0x100;

/// The interrupt the xHCI child declares: SPI 161, level high.
pub const XHCI_SPI: u32 = 161;

/// Clock indices the MTU3 node names, `sys_ck` and `host_ck` in `topckgen` and `frmcnt_ck` in
/// `pericfg_ao`. The tree gives only indices; the clock names come from the clock driver.
pub const TOPCKGEN_SYS_CLOCK: u16 = 239;
pub const TOPCKGEN_HOST_CLOCK: u16 = 240;
pub const PERICFG_FRMCNT_CLOCK: u16 = 21;

/// The `dr_mode` the MTU3 node declares. A host-only bring-up needs a role decision first.
pub const DR_MODE: Mode = Mode::Otg;
