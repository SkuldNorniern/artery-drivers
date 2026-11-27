use crate::phy::{Context, Entry, Predicate, for_each_active};
use crate::tables::MAC;

fn collect(table: &[Entry], context: &Context) -> Vec<Entry> {
    let mut out = Vec::new();
    for_each_active::<()>(table, context, |entry| {
        out.push(*entry);
        Ok(())
    })
    .expect("collect");
    out
}

const BRANCH: [Entry; 7] = [
    Entry::If(Predicate {
        cut: 0,
        intf: 0,
        pkg: 0,
        rfe: 1,
        glna: 3,
        gpa: 0,
        alna: 0,
        apa: 0,
    }),
    Entry::Check,
    Entry::Write(0x800, 1),
    Entry::Else,
    Entry::Write(0x800, 3),
    Entry::Endif,
    Entry::Write(0x900, 9),
];

#[test]
fn a_branch_is_taken_only_for_the_context_it_names() {
    let matching = Context {
        rfe: 1,
        glna: 3,
        ..Context::default()
    };
    assert_eq!(
        collect(&BRANCH, &matching),
        vec![Entry::Write(0x800, 1), Entry::Write(0x900, 9)]
    );
    let other = Context {
        rfe: 1,
        glna: 2,
        ..Context::default()
    };
    assert_eq!(
        collect(&BRANCH, &other),
        vec![Entry::Write(0x800, 3), Entry::Write(0x900, 9)]
    );
}

#[test]
fn the_usb_context_takes_the_usb_branch_of_the_mac_table() {
    let usb = Context {
        intf: 2,
        ..Context::default()
    };
    let writes = collect(MAC, &usb);
    assert!(writes.contains(&Entry::Write8(0x011, 0x66)));
    assert!(!writes.contains(&Entry::Write8(0x011, 0x5A)));
}

#[test]
fn a_pci_context_takes_the_else_branch_of_the_mac_table() {
    let pci = Context {
        intf: 1,
        ..Context::default()
    };
    let writes = collect(MAC, &pci);
    assert!(writes.contains(&Entry::Write8(0x011, 0x5A)));
    assert!(!writes.contains(&Entry::Write8(0x011, 0x66)));
}
