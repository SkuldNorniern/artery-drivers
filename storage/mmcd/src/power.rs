//! The card supply, asked of powerd. powerd holds the two microSD rails and refuses both until
//! their regulator facts are proven, so a refusal here keeps the card unpowered and the slot
//! untouched.

use powerport::message::{Rail, Reply};

use crate::refusal::Refusal;

/// The card rails in the order they come up: the I/O supply first, then the card supply.
pub const CARD_RAILS: [Rail; 2] = [Rail::CardVqmmc, Rail::CardVmmc];

/// Whether a powerd answer brings `asked` on. Only a `Set` that names the asked rail and reports it
/// on counts: a refusal, a silent service and an answer about another rail all leave the card off.
pub fn supply_on(asked: Rail, reply: Option<Reply>) -> Result<(), Refusal> {
    match reply {
        Some(Reply::Set { rail, on: true }) if rail == asked => Ok(()),
        _ => Err(Refusal::CardPowerNotProven),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use powerport::message::Refusal as PowerRefusal;

    #[test]
    fn a_refused_card_rail_is_not_taken_for_a_powered_card() {
        for rail in CARD_RAILS {
            assert_eq!(
                supply_on(rail, Some(Reply::Refused(PowerRefusal::NotProven))),
                Err(Refusal::CardPowerNotProven)
            );
        }
    }

    #[test]
    fn a_silent_powerd_leaves_the_card_unpowered() {
        assert_eq!(
            supply_on(Rail::CardVmmc, None),
            Err(Refusal::CardPowerNotProven)
        );
    }

    #[test]
    fn an_answer_about_the_other_card_rail_does_not_power_this_one() {
        let other = Reply::Set {
            rail: Rail::CardVqmmc,
            on: true,
        };
        assert_eq!(
            supply_on(Rail::CardVmmc, Some(other)),
            Err(Refusal::CardPowerNotProven)
        );
    }

    #[test]
    fn a_rail_reported_on_powers_the_card() {
        let on = Reply::Set {
            rail: Rail::CardVmmc,
            on: true,
        };
        assert_eq!(supply_on(Rail::CardVmmc, Some(on)), Ok(()));
    }
}
