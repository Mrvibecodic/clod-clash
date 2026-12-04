use chrono::{Datelike as _, Local};

use crate::config::IVerge;

pub fn decor_now(verge: &IVerge) -> bool {
    decor(verge.enable_new_year_decor, Local::now().month())
}

const fn decor(enabled: Option<bool>, month: u32) -> bool {
    !matches!(enabled, Some(false)) && matches!(month, 12 | 1)
}

#[cfg(test)]
mod tests {
    use super::decor;

    #[test]
    fn only_december_and_january_are_the_season() {
        for month in 1..=12 {
            let season = month == 12 || month == 1;
            assert_eq!(decor(None, month), season, "месяц {month}");
            assert_eq!(decor(Some(true), month), season, "месяц {month}");
            assert!(!decor(Some(false), month), "месяц {month}");
        }
    }
}
