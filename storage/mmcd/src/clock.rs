//! The MSDC clock gates, named as the stock device tree names its `clock-names`. clockd serves gates
//! by controller and index. The request exchange is not wired until clockd is on main, so the bring-up
//! refuses before it reaches a register.

/// The clock controller a gate belongs to, by its device tree node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Controller {
    /// `topckgen@10000000`, device tree phandle 0x1a.
    Topckgen,
    /// `pericfg_ao@11036000`, device tree phandle 0x1b.
    PericfgAo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gate {
    pub name: &'static str,
    pub controller: Controller,
    pub index: u16,
}

/// The four clocks of `mmc@11240000`, in the node's `clock-names` order.
pub const GATES: [Gate; 4] = [
    Gate {
        name: "source",
        controller: Controller::Topckgen,
        index: 0x18,
    },
    Gate {
        name: "axi_cg",
        controller: Controller::PericfgAo,
        index: 0x17,
    },
    Gate {
        name: "hclk",
        controller: Controller::PericfgAo,
        index: 0x18,
    },
    Gate {
        name: "source_cg",
        controller: Controller::PericfgAo,
        index: 0x16,
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gates_are_the_clock_names_and_indices_of_the_msdc_node() {
        let names: Vec<(&str, Controller, u16)> = GATES
            .iter()
            .map(|gate| (gate.name, gate.controller, gate.index))
            .collect();
        assert_eq!(
            names,
            [
                ("source", Controller::Topckgen, 0x18),
                ("axi_cg", Controller::PericfgAo, 0x17),
                ("hclk", Controller::PericfgAo, 0x18),
                ("source_cg", Controller::PericfgAo, 0x16),
            ]
        );
    }
}
