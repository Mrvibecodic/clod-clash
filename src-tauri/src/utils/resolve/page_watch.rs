//! Ожила ли страница главного окна.
//!
//! Сторож главного потока (`ui_watchdog`) страницы не видит: она живёт в
//! процессах движка окна, и приложение отвечает системе как ни в чём не бывало,
//! даже если человек смотрит на пустое окно.

use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use clash_verge_logging::{Type, logging};

use crate::process::AsyncHandler;

/// Сколько секунд страница может подниматься. Сразу после загрузки Windows
/// окно бывает серым до полуминуты и оживает само — срок заметно больше.
const COMES_UP_WITHIN_SECS: u32 = 90;

/// Номер страницы, которую окно загружает или показывает.
static EXPECTED_PAGE: AtomicU64 = AtomicU64::new(0);
/// Номер последней страницы, которая показала интерфейс.
static LIVE_PAGE: AtomicU64 = AtomicU64::new(0);

/// Окно начинает загружать страницу. Звать до самой загрузки: страница,
/// успевшая ожить раньше, чем её начали ждать, сошла бы за молчащую.
pub fn expect_a_page() {
    let page = EXPECTED_PAGE.fetch_add(1, Ordering::AcqRel) + 1;
    #[cfg(target_os = "windows")]
    let window = super::page_repair::a_new_page_begins();
    AsyncHandler::spawn(move || async move {
        if stays_silent(page).await {
            logging!(
                error,
                Type::Window,
                "Интерфейс не появился за {} с после загрузки страницы",
                COMES_UP_WITHIN_SECS
            );
            // На macOS о гибели страницы сообщает сама система, на Linux движок
            // о ней молчит: там остаётся запись в журнале.
            #[cfg(target_os = "windows")]
            super::page_repair::see_to(super::page_repair::Trouble::NeverCameUp, window).await;
        }
    });
}

/// Страница ушла вместе с окном или погибла: прежний интерфейс больше не в
/// счёт, и ждать от неё нечего.
pub fn the_page_is_lost() {
    EXPECTED_PAGE.fetch_add(1, Ordering::AcqRel);
}

/// Страница показала интерфейс (или экран сбоя с кнопками).
pub fn the_page_is_up() {
    LIVE_PAGE.store(EXPECTED_PAGE.load(Ordering::Acquire), Ordering::Release);
}

/// Интерфейс страницы, которая сейчас в окне, на месте.
#[cfg(target_os = "windows")]
pub fn is_up() -> bool {
    LIVE_PAGE.load(Ordering::Acquire) == EXPECTED_PAGE.load(Ordering::Acquire)
}

/// Секунды отсчитываются сном задачи, а не часами: часы на Windows идут и во
/// сне компьютера.
async fn stays_silent(page: u64) -> bool {
    for _ in 0..COMES_UP_WITHIN_SECS {
        tokio::time::sleep(Duration::from_secs(1)).await;
        if !is_awaited(page) {
            return false;
        }
    }
    true
}

/// Страница ещё та же, и интерфейса она не показала.
fn is_awaited(page: u64) -> bool {
    EXPECTED_PAGE.load(Ordering::Acquire) == page && LIVE_PAGE.load(Ordering::Acquire) != page
}

#[cfg(test)]
mod tests {
    use super::{EXPECTED_PAGE, is_awaited, the_page_is_lost, the_page_is_up};
    use std::sync::atomic::Ordering;

    /// Один тест на все исходы: номера страниц общие для всего процесса.
    #[test]
    fn a_page_is_awaited_until_it_comes_up_or_another_one_begins() {
        let begin = || EXPECTED_PAGE.fetch_add(1, Ordering::AcqRel) + 1;

        let first = begin();
        assert!(is_awaited(first));
        the_page_is_up();
        assert!(!is_awaited(first), "интерфейс появился");

        let second = begin();
        assert!(is_awaited(second), "прежний интерфейс за новую страницу не отвечает");
        let third = begin();
        assert!(!is_awaited(second), "ждут уже другую страницу");
        assert!(is_awaited(third));

        the_page_is_lost();
        assert!(!is_awaited(third), "окна нет");
    }
}
