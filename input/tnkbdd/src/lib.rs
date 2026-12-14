#![cfg_attr(not(test), no_std)]

//! The pogo keyboard of the TB375FC. `frame` reads the UART framing, `report` turns a key report
//! into key edges, and `attach` decides when the keyboard is on the connector.

pub mod attach;
pub mod frame;
pub mod pins;
pub mod report;
pub mod uart;
