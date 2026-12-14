#![cfg_attr(not(test), no_std)]

//! `pinctrld` owns the MT6897 pin controller. A client names a pin by its device tree name and
//! asks for a mux mode, a direction, a level or a pull. Only a field whose register facts are
//! proven is written, and only for a pin the client's grant covers.

pub mod pins;
pub mod service;
