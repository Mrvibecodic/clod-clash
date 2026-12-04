pub fn build_window_initial_script(
    theme_mode: &str,
    dark_background: &str,
    light_background: &str,
    new_year: bool,
) -> String {
    format!(
        r#"
    window.__VERGE_INITIAL_THEME_MODE = "{theme_mode}";
    window.__CLOD_NEW_YEAR = {new_year};
    window.__VERGE_INITIAL_THEME_COLORS = {{
        darkBg: "{dark_background}",
        lightBg: "{light_background}",
    }};
{script}
"#,
        theme_mode = theme_mode,
        dark_background = dark_background,
        light_background = light_background,
        new_year = new_year,
        script = WINDOW_INITIAL_SCRIPT,
    )
}

pub const WINDOW_INITIAL_SCRIPT: &str = r##"
    console.log('[Tauri] запуск скрипта инициализации окна');

    const initialColors = window.__VERGE_INITIAL_THEME_COLORS;

    const prefersDark = (() => {
        try {
            return !!window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)")?.matches;
        } catch (error) {
            console.warn("[Tauri] не удалось прочитать системную тему:", error);
            return false;
        }
    })();

    const initialThemeMode = window.__VERGE_INITIAL_THEME_MODE;

    let initialTheme = prefersDark ? "dark" : "light";
    if (initialThemeMode === "dark") {
        initialTheme = "dark";
    } else if (initialThemeMode === "light") {
        initialTheme = "light";
    }

    const applyInitialTheme = (theme) => {
        const isDark = theme === "dark";
        const root = document.documentElement;
        const bgColor = isDark ? initialColors.darkBg : initialColors.lightBg;
        const textColor = isDark ? "#ffffff" : "#333";
        if (root) {
            root.style.setProperty("--bg-color", bgColor);
            root.style.setProperty("--text-color", textColor);
            root.style.colorScheme = isDark ? "dark" : "light";
            root.style.color = textColor;
        }
        const paintBody = () => {
            if (!document.body) return;
            document.body.style.color = textColor;
        };
        if (document.readyState === "loading") {
            document.addEventListener("DOMContentLoaded", paintBody, { once: true });
        } else {
            paintBody();
        }
        return isDark;
    };

    applyInitialTheme(initialTheme);

    if (window.__CLOD_NEW_YEAR) {
        const markNewYear = () => {
            document.documentElement.dataset.newYear = "";
        };
        if (document.documentElement) {
            markNewYear();
        } else {
            new MutationObserver((_, observer) => {
                if (!document.documentElement) return;
                observer.disconnect();
                markNewYear();
            }).observe(document, { childList: true });
        }
    }

    console.log('[Tauri] скрипт инициализации окна выполнен');
"##;

#[cfg(test)]
mod tests {
    use super::build_window_initial_script;

    #[test]
    fn the_loading_screen_learns_about_the_new_year_from_the_settings() {
        for new_year in [true, false] {
            let script = build_window_initial_script("system", "#000000", "#FFFFFF", new_year);
            assert!(
                script.contains(&format!("window.__CLOD_NEW_YEAR = {new_year};")),
                "{script}"
            );
        }
    }
}
