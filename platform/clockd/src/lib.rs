#![cfg_attr(not(test), no_std)]

//! `clockd` owns the top and peripheral clock gate registers of the MT6897. A client asks for a
//! gate by its device tree bank and index. Only a gate whose register facts are proven is touched.

pub mod client;
pub mod gates;
pub mod service;
