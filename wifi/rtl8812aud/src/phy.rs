pub const INTERFACE_USB: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    Write8(u16, u8),
    Write(u16, u32),
    Rf(u16, u32),
    Sleep(u32),
    If(Predicate),
    Elif(Predicate),
    Else,
    Endif,
    Check,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Predicate {
    pub cut: u8,
    pub intf: u8,
    pub pkg: u8,
    pub rfe: u8,
    pub glna: u8,
    pub gpa: u8,
    pub alna: u8,
    pub apa: u8,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Context {
    pub cut: u8,
    pub intf: u8,
    pub pkg: u8,
    pub rfe: u8,
    pub glna: u8,
    pub gpa: u8,
    pub alna: u8,
    pub apa: u8,
}

impl Predicate {
    fn matches(&self, context: &Context) -> bool {
        if self.cut != 0 && self.cut != context.cut {
            return false;
        }
        if self.pkg != 0 && self.pkg != context.pkg {
            return false;
        }
        if self.intf != 0 && self.intf != context.intf {
            return false;
        }
        if self.rfe & 0x0F == 0 {
            return true;
        }
        if self.rfe & context.rfe != self.rfe {
            return false;
        }
        let types = [
            (0x01, self.glna, context.glna),
            (0x02, self.gpa, context.gpa),
            (0x04, self.alna, context.alna),
            (0x08, self.apa, context.apa),
        ];
        types
            .iter()
            .all(|&(bit, wanted, have)| self.rfe & bit == 0 || wanted == have)
    }
}

pub fn for_each_active<E>(
    table: &[Entry],
    context: &Context,
    mut apply: impl FnMut(&Entry) -> Result<(), E>,
) -> Result<(), E> {
    let mut branch = Predicate::default();
    let mut matched = true;
    let mut skipped = false;
    for entry in table {
        match entry {
            Entry::If(predicate) | Entry::Elif(predicate) => branch = *predicate,
            Entry::Else => matched = !skipped,
            Entry::Endif => {
                matched = true;
                skipped = false;
            }
            Entry::Check => {
                if skipped {
                    matched = false;
                } else if branch.matches(context) {
                    matched = true;
                    skipped = true;
                } else {
                    matched = false;
                    skipped = false;
                }
            }
            other => {
                if matched {
                    apply(other)?;
                }
            }
        }
    }
    Ok(())
}
