use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use dark_light::{Mode as SystemTheme, detect as detect_system_theme};
use tauri::utils::config::Color;
use tauri::webview::PageLoadEvent;
use tauri::{LogicalSize, PhysicalPosition, PhysicalSize, Theme, WebviewWindow};

use crate::{
    config::Config,
    core::handle,
    process::AsyncHandler,
    utils::resolve::{page_watch, window_script::build_window_initial_script},
};
use clash_verge_logging::{Type, logging, logging_error};

const DARK_BACKGROUND_COLOR: Color = Color(14, 17, 22, 255);
const LIGHT_BACKGROUND_COLOR: Color = Color(241, 244, 249, 255);
const DARK_BACKGROUND_HEX: &str = "#0E1116";
const LIGHT_BACKGROUND_HEX: &str = "#F1F4F9";

const MINIMAL_WIDTH: f64 = 520.0;
const MINIMAL_HEIGHT: f64 = 520.0;

const SHOW_FALLBACK_DELAY: Duration = Duration::from_secs(10);

#[cfg(target_os = "linux")]
const DEFAULT_DECORATIONS: bool = false;
#[cfg(not(target_os = "linux"))]
const DEFAULT_DECORATIONS: bool = true;

#[cfg(target_os = "windows")]
const WEBVIEW2_BROWSER_ARGS: &str = concat!(
    "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection",
    " --disable-renderer-backgrounding",
    " --disable-background-timer-throttling",
    " --disable-backgrounding-occluded-windows",
);

fn spawn_show_fallback(window: &WebviewWindow, shown: Arc<AtomicBool>) {
    let window = window.clone();
    AsyncHandler::spawn(move || async move {
        tokio::time::sleep(SHOW_FALLBACK_DELAY).await;
        if shown.swap(true, Ordering::AcqRel) {
            return;
        }

        logging!(
            warn,
            Type::Window,
            "the page did not finish loading in time; showing the window as it is"
        );
        logging_error!(Type::Window, window.show());
        logging_error!(Type::Window, window.set_focus());
    });
}

const fn restored_window_size_is_too_small(width: u32, height: u32) -> bool {
    width < MINIMAL_WIDTH as u32 || height < MINIMAL_HEIGHT as u32
}

const MIN_VISIBLE_WIDTH: i32 = 100;
const MIN_VISIBLE_HEIGHT: i32 = 50;

fn is_reachable(window: &WebviewWindow, pos: PhysicalPosition<i32>) -> bool {
    let (Ok(size), Ok(monitors)) = (window.outer_size(), window.available_monitors()) else {
        return true;
    };
    monitors.is_empty()
        || monitors.iter().any(|monitor| {
            let m_pos = monitor.position();
            let m_size = monitor.size();
            let overlap_x = (pos.x + size.width as i32).min(m_pos.x + m_size.width as i32) - pos.x.max(m_pos.x);
            let overlap_y = (pos.y + size.height as i32).min(m_pos.y + m_size.height as i32) - pos.y.max(m_pos.y);
            overlap_x >= MIN_VISIBLE_WIDTH && overlap_y >= MIN_VISIBLE_HEIGHT
        })
}

const SIMPLE_MODE_SIZE: (f64, f64) = (560.0, 720.0);
const ADVANCED_MODE_SIZE: (f64, f64) = (1100.0, 760.0);

async fn effective_simple_mode() -> bool {
    let verge = Config::verge().await.latest_arc();
    if let Some(choice) = verge.simple_mode {
        return choice;
    }
    let profiles = Config::profiles().await.latest_arc();
    profiles
        .current
        .as_ref()
        .and_then(|uid| profiles.get_item(uid).ok())
        .and_then(|item| item.simple_mode)
        .unwrap_or(true)
}

const fn stored_mode_size(verge: &crate::config::IVerge, simple: bool) -> Option<(u32, u32)> {
    if simple {
        verge.window_size_simple
    } else {
        verge.window_size_advanced
    }
}

const fn stored_mode_pos(verge: &crate::config::IVerge, simple: bool) -> Option<(i32, i32)> {
    if simple {
        verge.window_pos_simple
    } else {
        verge.window_pos_advanced
    }
}

const fn default_mode_size(simple: bool) -> (f64, f64) {
    if simple { SIMPLE_MODE_SIZE } else { ADVANCED_MODE_SIZE }
}

/// Подгон ведёт только высоту, и пока он включён, её не запоминаем — иначе
/// «размер режима» стал бы памятью высоты последнего баннера; остаётся прежняя
/// сохранённая или высота режима по умолчанию. Ширину человек выбирает и при
/// подгоне — её запоминаем всегда.
const fn size_to_remember(current: (u32, u32), height_while_fitting: Option<u32>) -> (u32, u32) {
    match height_while_fitting {
        Some(height) => (current.0, height),
        None => current,
    }
}

fn height_kept_while_fitting(verge: &crate::config::IVerge, simple: bool) -> u32 {
    stored_mode_size(verge, simple).map_or_else(|| default_mode_size(simple).1 as u32, |(_, height)| height)
}

pub async fn save_window_size_for_mode(window: &WebviewWindow, simple: bool, on_home: bool) {
    // Подгона вне Главной нет: окно уже на том месте, куда его поставил человек.
    if !on_home {
        *PLACE_AFTER_FIT.lock() = None;
    }
    if window.is_maximized().unwrap_or(false) || window.is_fullscreen().unwrap_or(false) {
        return;
    }
    let Ok(size) = window.inner_size() else { return };
    let scale = window.scale_factor().unwrap_or(1.0);
    let logical: LogicalSize<f64> = size.to_logical(scale);
    if restored_window_size_is_too_small(logical.width as u32, logical.height as u32) {
        return;
    }
    let height_while_fitting = if window_fit_content_enabled().await {
        let verge = Config::verge().await.latest_arc();
        Some(height_kept_while_fitting(&verge, simple))
    } else {
        None
    };
    let size = Some(size_to_remember(
        (logical.width as u32, logical.height as u32),
        height_while_fitting,
    ));
    let pos = window.outer_position().ok().map(|pos| (pos.x, pos.y));
    let patch = crate::config::IVerge {
        window_size_simple: if simple { size } else { None },
        window_size_advanced: if simple { None } else { size },
        window_pos_simple: if simple { pos } else { None },
        window_pos_advanced: if simple { None } else { pos },
        ..Default::default()
    };
    logging_error!(Type::Window, crate::feat::patch_verge(&patch, false).await);
}

pub async fn apply_window_size_for_mode(window: &WebviewWindow, simple: bool, on_home: bool) {
    if window.is_maximized().unwrap_or(false) || window.is_fullscreen().unwrap_or(false) {
        return;
    }
    let (stored, stored_pos) = {
        let verge = Config::verge().await.latest_arc();
        (stored_mode_size(&verge, simple), stored_mode_pos(&verge, simple))
    };
    let (width, height) = stored
        .map(|(w, h)| (f64::from(w), f64::from(h)))
        .unwrap_or_else(|| default_mode_size(simple));
    let size = LogicalSize::new(width.max(MINIMAL_WIDTH), height.max(MINIMAL_HEIGHT));
    forget_the_last_fit();
    logging_error!(Type::Window, window.set_size(size));
    let place = stored_pos
        .map(|(x, y)| PhysicalPosition::new(x, y))
        .filter(|place| is_reachable(window, *place));
    if place.is_none() {
        logging_error!(Type::Window, window.center());
    }
    keep_window_on_screen(window, place, size);
    if on_home && window_fit_content_enabled().await {
        *PLACE_AFTER_FIT.lock() = place;
    }
}

fn place_on_screen(place: i32, start: i32, room: u32, length: u32) -> i32 {
    let last = start + room as i32 - length as i32;
    place.clamp(start, last.max(start))
}

/// Место и размер — от того, кто их поставил: система отдаёт новые не сразу (Linux).
fn keep_window_on_screen(window: &WebviewWindow, place: Option<PhysicalPosition<i32>>, inner: LogicalSize<f64>) {
    if let Some(place) = place {
        logging_error!(Type::Window, window.set_position(place));
    }
    let monitor = match window.current_monitor() {
        Ok(Some(monitor)) => monitor,
        _ => match window.primary_monitor() {
            Ok(Some(monitor)) => monitor,
            _ => return,
        },
    };
    let area = monitor.work_area();
    let (Ok(current), Ok(outer), Ok(old_inner)) = (window.outer_position(), window.outer_size(), window.inner_size())
    else {
        return;
    };
    let pos = place.unwrap_or(current);
    let inner: PhysicalSize<u32> = inner.to_physical(window.scale_factor().unwrap_or(1.0));
    let width = inner.width + outer.width.saturating_sub(old_inner.width);
    let height = inner.height + outer.height.saturating_sub(old_inner.height);

    let fit_width = width.min(area.size.width);
    let fit_height = height.min(area.size.height);
    if fit_width != width || fit_height != height {
        logging_error!(Type::Window, window.set_size(PhysicalSize::new(fit_width, fit_height)));
    }

    let new_x = place_on_screen(pos.x, area.position.x, area.size.width, fit_width);
    let new_y = place_on_screen(pos.y, area.position.y, area.size.height, fit_height);
    if new_x != pos.x || new_y != pos.y {
        logging_error!(Type::Window, window.set_position(PhysicalPosition::new(new_x, new_y)));
    }
}

const FIT_BOTTOM_MARGIN: f64 = 8.0;

pub async fn window_fit_content_enabled() -> bool {
    Config::verge().await.latest_arc().window_fit_content.unwrap_or(true)
}

fn content_height_ceiling(window: &WebviewWindow) -> Option<f64> {
    let monitor = match window.current_monitor() {
        Ok(Some(monitor)) => monitor,
        _ => window.primary_monitor().ok().flatten()?,
    };
    let (Ok(outer), Ok(inner)) = (window.outer_size(), window.inner_size()) else {
        return None;
    };
    let scale = window.scale_factor().unwrap_or(1.0);
    let area_height = f64::from(monitor.work_area().size.height) / scale;
    let frame = f64::from(outer.height.saturating_sub(inner.height)) / scale;
    Some((area_height - frame - FIT_BOTTOM_MARGIN).max(MINIMAL_HEIGHT))
}

const fn clamp_fit_height(content: f64, ceiling: f64) -> f64 {
    if !content.is_finite() {
        return MINIMAL_HEIGHT;
    }
    content.clamp(MINIMAL_HEIGHT, ceiling.max(MINIMAL_HEIGHT))
}

/// Последняя высота, которую подгон поставил окну.
static LAST_FIT: parking_lot::Mutex<Option<f64>> = parking_lot::Mutex::new(None);

/// Место запомнено при высоте содержимого, а новое окно выше и до подгона
/// прижато к экрану; подгон возвращает его сюда.
static PLACE_AFTER_FIT: parking_lot::Mutex<Option<PhysicalPosition<i32>>> = parking_lot::Mutex::new(None);

/// Своя смена размера окна приложением (новое окно, размер режима) — не
/// система: после неё подгон снова сажает окно на содержимое.
fn forget_the_last_fit() {
    *LAST_FIT.lock() = None;
    *PLACE_AFTER_FIT.lock() = None;
}

/// Содержимое то же, а высота окна уже не та, что поставил подгон: её
/// поставила система (Snap, плитки, отказ тайлинга). Перебивать её значило бы
/// выбивать окно из раскладки; новая высота содержимого — уже другая попытка.
fn the_system_set_the_height(last_fit: Option<f64>, target: f64, current: f64) -> bool {
    last_fit.is_some_and(|fitted| (fitted - target).abs() < 1.0 && (fitted - current).abs() >= 1.0)
}

/// Посадить окно на высоту содержимого. Возвращает потолок рабочей области
/// (выше него фронт поджимает вёрстку) или `None`, пока человек тянет край
/// окна: подгон повторит попытку, когда перетаскивание закончится.
pub async fn fit_window_to_content(window: &WebviewWindow, content_height: f64) -> Option<f64> {
    let ceiling = content_height_ceiling(window).unwrap_or(MINIMAL_HEIGHT);
    if window.is_maximized().unwrap_or(false) || window.is_fullscreen().unwrap_or(false) {
        return Some(ceiling);
    }
    if window.is_minimized().unwrap_or(false) || !window.is_visible().unwrap_or(true) {
        return Some(ceiling);
    }
    let place = PLACE_AFTER_FIT.lock().take();
    if super::manual_resize::the_person_took_the_height() || !window_fit_content_enabled().await {
        return Some(ceiling);
    }
    if super::manual_resize::a_person_is_resizing(window).await {
        return None;
    }
    let target = clamp_fit_height(content_height, ceiling);
    let Ok(inner) = window.inner_size() else {
        return Some(ceiling);
    };
    if inner.width == 0 || inner.height == 0 {
        return Some(ceiling);
    }
    let scale = window.scale_factor().unwrap_or(1.0);
    let current: LogicalSize<f64> = inner.to_logical(scale);
    if (current.height - target).abs() < 1.0 {
        if place.is_some() {
            keep_window_on_screen(window, place, current);
        }
        return Some(ceiling);
    }
    if the_system_set_the_height(*LAST_FIT.lock(), target, current.height) {
        return Some(ceiling);
    }
    *LAST_FIT.lock() = Some(target);
    let size = LogicalSize::new(current.width, target);
    logging_error!(Type::Window, window.set_size(size));
    keep_window_on_screen(window, place, size);
    // Содержимое ещё догружается: место держим, пока высота не устоится.
    *PLACE_AFTER_FIT.lock() = place;
    Some(ceiling)
}

#[cfg(test)]
mod fit_tests {
    use super::{MINIMAL_HEIGHT, clamp_fit_height, place_on_screen, the_system_set_the_height};

    #[test]
    fn a_window_stays_in_its_place_if_it_fits_the_screen() {
        assert_eq!(place_on_screen(200, 0, 900, 632), 200);
        assert_eq!(place_on_screen(200, 0, 900, 720), 180);
        assert_eq!(place_on_screen(-30, 0, 900, 720), 0);
        assert_eq!(place_on_screen(50, 40, 500, 720), 40, "выше экрана — от верхнего края");
    }

    /// Высоту, которую поставила система, подгон не перебивает, пока не
    /// сменилось содержимое; первую подгонку и новое содержимое — ставит.
    #[test]
    fn a_height_the_system_set_is_kept_until_the_content_changes() {
        let fitted = Some(600.0);
        assert!(
            the_system_set_the_height(fitted, 600.0, 900.0),
            "тайлинг вернул прежнюю"
        );
        assert!(the_system_set_the_height(fitted, 600.0, 1040.0), "Snap во всю высоту");
        assert!(
            !the_system_set_the_height(fitted, 640.0, 1040.0),
            "содержимое стало другим"
        );
        assert!(!the_system_set_the_height(fitted, 600.0, 600.4), "высота наша");
        assert!(!the_system_set_the_height(None, 600.0, 900.0), "подгонки ещё не было");
    }

    #[test]
    fn content_height_wins_between_the_bounds() {
        assert!((clamp_fit_height(720.0, 900.0) - 720.0).abs() < f64::EPSILON);
    }

    #[test]
    fn ceiling_caps_tall_content() {
        assert!((clamp_fit_height(1200.0, 900.0) - 900.0).abs() < f64::EPSILON);
    }

    #[test]
    fn never_below_the_window_minimum() {
        assert!((clamp_fit_height(120.0, 900.0) - MINIMAL_HEIGHT).abs() < f64::EPSILON);
        assert!((clamp_fit_height(700.0, 300.0) - MINIMAL_HEIGHT).abs() < f64::EPSILON);
    }

    #[test]
    fn broken_measurement_falls_back_to_the_minimum() {
        assert!((clamp_fit_height(f64::NAN, 900.0) - MINIMAL_HEIGHT).abs() < f64::EPSILON);
    }
}

pub async fn build_new_window() -> Result<WebviewWindow, String> {
    let app_handle = handle::Handle::app_handle();
    forget_the_last_fit();

    let config = Config::verge().await;
    let latest = config.latest_arc();
    let initial_theme_mode = match latest.theme_mode.as_deref() {
        Some("dark") => "dark",
        Some("light") => "light",
        _ => "system",
    };

    let resolved_theme = match initial_theme_mode {
        "dark" => Some(Theme::Dark),
        "light" => Some(Theme::Light),
        _ => None,
    };

    let prefers_dark_background = match resolved_theme {
        Some(Theme::Dark) => true,
        Some(Theme::Light) => false,
        _ => !matches!(detect_system_theme().ok(), Some(SystemTheme::Light)),
    };

    let background_color = if prefers_dark_background {
        DARK_BACKGROUND_COLOR
    } else {
        LIGHT_BACKGROUND_COLOR
    };

    let initial_script = build_window_initial_script(
        initial_theme_mode,
        DARK_BACKGROUND_HEX,
        LIGHT_BACKGROUND_HEX,
        crate::utils::new_year::decor_now(&latest),
    );

    let shown = Arc::new(AtomicBool::new(false));
    let shown_on_load = Arc::clone(&shown);
    let simple = effective_simple_mode().await;
    let (width, height) = default_mode_size(simple);

    let mut builder = tauri::WebviewWindowBuilder::new(app_handle, "main", tauri::WebviewUrl::App("/".into()))
        .title(crate::constants::branding::APP_NAME)
        .center()
        .decorations(DEFAULT_DECORATIONS)
        .fullscreen(false)
        .inner_size(width, height)
        .min_inner_size(MINIMAL_WIDTH, MINIMAL_HEIGHT)
        .visible(false)
        .initialization_script(&initial_script)
        .general_autofill_enabled(false)
        .on_page_load(move |window, payload| {
            if payload.event() != PageLoadEvent::Finished {
                // Прежняя страница ушла вместе со слушателями; новая скажет о
                // себе, когда заберёт очередь.
                crate::core::notification::frontend_stopped_listening();
                page_watch::expect_a_page();
                return;
            }

            // Следующие загрузки бывают и у спрятанного в трей окна: вместо
            // погибшей страницы движок сам грузит страницу сбоя. На macOS
            // перезагрузка идёт перед показом, и показать окно должна она.
            let shown_before = shown_on_load.swap(true, Ordering::AcqRel);
            if shown_before && !cfg!(target_os = "macos") {
                return;
            }

            logging_error!(Type::Window, window.show());
            logging_error!(Type::Window, window.set_focus());
        });

    #[cfg(target_os = "windows")]
    let spare_data = super::webview_runtime::spare_data_folder();
    #[cfg(target_os = "windows")]
    {
        builder = builder.additional_browser_args(WEBVIEW2_BROWSER_ARGS);
        if let Some(folder) = spare_data.clone() {
            builder = builder.data_directory(folder);
        }
    }

    if let Some(theme) = resolved_theme {
        builder = builder.theme(Some(theme));
    }

    builder = builder.background_color(background_color);

    #[cfg(target_os = "windows")]
    super::page_repair::a_window_is_being_built(&shown);
    page_watch::expect_a_page();

    // Иначе на одном-двух процессорах запуск ядра ждал бы окно.
    match tokio::task::block_in_place(|| builder.build()) {
        Ok(window) => {
            #[cfg(target_os = "windows")]
            {
                super::page_repair::listen_to_the_engine(&window);
                super::webview_runtime::remember_which_data_opened(spare_data.is_some());
            }
            logging_error!(Type::Window, window.set_background_color(Some(background_color)));
            apply_window_size_for_mode(&window, simple, true).await;
            // Сторож главного потока — с первого построенного окна (или с
            // конца запуска, если окно не открывали): раньше поток занят
            // запуском, и долгий старт сошёл бы за зависание.
            #[cfg(target_os = "windows")]
            logging_error!(
                Type::Window,
                window.run_on_main_thread(crate::utils::ui_watchdog::start)
            );
            #[cfg(target_os = "windows")]
            super::manual_resize::watch(&window);
            spawn_show_fallback(&window, shown);
            #[cfg(target_os = "macos")]
            take_webview_needs_reload();
            Ok(window)
        }
        Err(e) => {
            page_watch::the_page_is_lost();
            Err(e.to_string())
        }
    }
}

#[cfg(target_os = "macos")]
static WEBVIEW_NEEDS_RELOAD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(target_os = "macos")]
pub fn take_webview_needs_reload() -> bool {
    WEBVIEW_NEEDS_RELOAD.swap(false, std::sync::atomic::Ordering::SeqCst)
}

#[cfg(target_os = "macos")]
pub fn on_web_content_process_terminated(webview: &tauri::Webview) {
    crate::core::notification::frontend_stopped_listening();
    if handle::Handle::global().is_exiting() {
        return;
    }

    logging!(
        warn,
        Type::Window,
        "процесс рендеринга WebView завершён системой (label={}), начало восстановления",
        webview.label()
    );

    let window = webview.window();
    let is_user_visible = window.is_visible().unwrap_or(false) && !window.is_minimized().unwrap_or(false);

    let is_main_window = webview.label() == "main";
    let reload_now = is_user_visible || !is_main_window;

    if !reload_now {
        WEBVIEW_NEEDS_RELOAD.store(true, std::sync::atomic::Ordering::SeqCst);
        logging!(
            info,
            Type::Window,
            "окно не видно, страница перезагрузится при следующем открытии окна"
        );
    }

    let webview = webview.clone();
    crate::process::AsyncHandler::spawn(move || async move {
        if let Err(err) = crate::utils::window_manager::WindowManager::close_the_page_streams() {
            logging!(
                warn,
                Type::Window,
                "не удалось очистить подключения Mihomo WebSocket: {err}"
            );
        } else {
            logging!(info, Type::Window, "все подключения Mihomo WebSocket очищены");
        }
        if reload_now {
            logging_error!(Type::Window, webview.reload());
        }
    });
}

#[cfg(target_os = "macos")]
pub fn reload_main_window_if_needed() {
    if !take_webview_needs_reload() {
        return;
    }
    let Some(window) = crate::utils::window_manager::WindowManager::get_main_window() else {
        return;
    };
    logging!(
        info,
        Type::Window,
        "процесс рендеринга был завершён системой, страница перезагружена после фокуса окна"
    );
    if let Err(e) = window.reload() {
        logging!(warn, Type::Window, "не удалось перезагрузить страницу: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ADVANCED_MODE_SIZE, SIMPLE_MODE_SIZE, height_kept_while_fitting, restored_window_size_is_too_small,
        size_to_remember,
    };

    /// Ширину, выбранную человеком, помним и при подгоне; высоту подгона — нет.
    #[test]
    fn the_width_is_kept_while_the_height_is_fitted() {
        assert_eq!(size_to_remember((700, 610), Some(720)), (700, 720));
        assert_eq!(size_to_remember((700, 610), None), (700, 610));
    }

    #[test]
    fn while_fitting_the_height_stays_the_stored_or_the_default_one() {
        let verge = crate::config::IVerge {
            window_size_simple: Some((600, 800)),
            ..Default::default()
        };
        assert_eq!(height_kept_while_fitting(&verge, true), 800);
        assert_eq!(
            height_kept_while_fitting(&crate::config::IVerge::default(), true),
            SIMPLE_MODE_SIZE.1 as u32
        );
        assert_eq!(
            height_kept_while_fitting(&crate::config::IVerge::default(), false),
            ADVANCED_MODE_SIZE.1 as u32
        );
    }

    #[test]
    fn restored_window_size_rejects_zero_dimensions() {
        assert!(restored_window_size_is_too_small(0, 700));
        assert!(restored_window_size_is_too_small(940, 0));
    }

    #[test]
    fn restored_window_size_rejects_dimensions_below_minimum() {
        assert!(restored_window_size_is_too_small(519, 700));
        assert!(restored_window_size_is_too_small(940, 519));
    }

    #[test]
    fn restored_window_size_accepts_minimum_or_larger_dimensions() {
        assert!(!restored_window_size_is_too_small(520, 520));
        assert!(!restored_window_size_is_too_small(940, 700));
    }

    /// Новая загрузка страницы и гибель процесса страницы уносят слушателей:
    /// уведомления и отказы по лимиту с этого момента ждут новую страницу.
    #[test]
    fn a_page_that_goes_away_stops_hearing_notices() {
        use crate::utils::source_scan::fn_body;

        let source = include_str!("window.rs");
        for place in [
            "if payload.event() != PageLoadEvent::Finished",
            "pub fn on_web_content_process_terminated(",
        ] {
            let body = fn_body(source, place).unwrap_or_default();
            assert!(body.contains("frontend_stopped_listening()"), "{place}: {body}");
        }
    }
}

#[cfg(test)]
mod policy_tests {
    /// Окно берёт содержимое только у самого приложения. Стили интерфейс
    /// добавляет на ходу: метка, которую сборка ставит в правило стилей,
    /// отменила бы их разрешение, и окно осталось бы без оформления.
    #[test]
    fn the_window_policy_lets_in_only_the_app_and_keeps_its_own_styles() {
        let conf: serde_json::Value =
            serde_json::from_str(include_str!("../../../tauri.conf.json")).unwrap_or_default();
        let security = &conf["app"]["security"];
        let directive = |name: &str| security["csp"][name].as_str().unwrap_or_default().to_owned();

        assert_eq!(directive("default-src"), "'self'");
        assert_eq!(directive("script-src"), "'self'");
        assert_eq!(directive("style-src"), "'self' 'unsafe-inline'");
        assert_eq!(
            security["dangerousDisableAssetCspModification"],
            serde_json::json!(["style-src"])
        );
        assert_eq!(directive("connect-src"), "'self' ipc: http://ipc.localhost");
        assert_eq!(directive("img-src"), "'self' data: blob: asset: http://asset.localhost");
        for closed in ["frame-src", "object-src", "form-action"] {
            assert_eq!(directive(closed), "'none'", "{closed}");
        }
        let everything = security["csp"].to_string();
        for loose in ["unsafe-eval", "https:", "http://*", "ws:", "*"] {
            assert!(!everything.contains(loose), "{loose}: {everything}");
        }
    }
}
