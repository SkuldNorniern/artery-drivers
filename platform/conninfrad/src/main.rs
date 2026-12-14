#![cfg_attr(target_os = "artery", no_std)]
#![no_main]

#[cfg(target_os = "artery")]
use conninfrad::run;

#[cfg(target_os = "artery")]
artery_program::entry!(run);
