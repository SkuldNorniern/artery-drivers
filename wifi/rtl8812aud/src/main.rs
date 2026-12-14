#![cfg_attr(target_os = "artery", no_std)]
#![no_main]

#[cfg(target_os = "artery")]
use rtl8812aud::run;

#[cfg(target_os = "artery")]
artery_program::entry!(run);
