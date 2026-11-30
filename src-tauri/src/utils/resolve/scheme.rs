use anyhow::Result;
use percent_encoding::percent_decode_str;
use smartstring::alias::String;
use tauri::Url;

use crate::{config::PrfItem, core::handle, feat::Adding, utils::help};
use clash_verge_logging::{Type, logging};

pub async fn resolve_scheme(param_str: &str) -> Result<()> {
    let masked_deep_link = help::mask_url(param_str);

    logging!(debug, Type::Config, "received deep link: {masked_deep_link}");

    let link_parsed = Url::parse(param_str)
        .map_err(|e| anyhow::anyhow!("failed to parse deep link: {e:?}, param: {masked_deep_link}"))?;

    let Some(subscription) = extract_subscription_info(&link_parsed) else {
        logging!(
            warn,
            Type::Config,
            "no importable https url in deep link: {masked_deep_link}"
        );
        handle::Handle::notice_message(
            "import_sub_url::error",
            format!("subscription URL must use https: {masked_deep_link}"),
        );
        return Ok(());
    };

    import_subscription(&subscription).await;
    Ok(())
}

struct Subscription {
    url: std::string::String,
    former_url: std::string::String,
    name: Option<String>,
}

fn extract_subscription_info(link_parsed: &Url) -> Option<Subscription> {
    if !crate::constants::branding::DEEP_LINK_SCHEMES.contains(&link_parsed.scheme()) {
        return None;
    }

    let name = link_parsed
        .query_pairs()
        .find(|(key, _)| key == "name")
        .map(|(_, value)| value.into_owned().into());
    let (url, former_url) = extract_subscription_url(link_parsed)?;
    Some(Subscription { url, former_url, name })
}

/// Адрес — всё после параметра `url`, кроме `name`: некодированный адрес
/// разрезан по `&` своей же query. Второй — адрес, каким его раньше
/// записывали с `name`: так добавленная подписка узнаётся и по нему.
fn extract_subscription_url(link_parsed: &Url) -> Option<(std::string::String, std::string::String)> {
    let mut pairs = link_parsed.query()?.split('&');
    let first = pairs.by_ref().find_map(|pair| pair.strip_prefix("url="))?;
    let rest: Vec<&str> = pairs.collect();
    let is_name = |pair: &str| pair.split_once('=').map_or(pair, |(key, _)| key) == "name";
    let joined = |with_name: bool| {
        let kept = rest.iter().copied().filter(|pair| with_name || !is_name(pair));
        std::iter::once(first).chain(kept).collect::<Vec<_>>().join("&")
    };
    let address = decode_subscription_url(joined(false).trim());
    let former = decode_subscription_url(joined(true).trim());
    is_importable_url(&address).then_some((address, former))
}

fn is_importable_url(url: &str) -> bool {
    Url::parse(url)
        .is_ok_and(|parsed| parsed.scheme() == "https" && parsed.host_str().is_some_and(|host| !host.is_empty()))
}

fn decode_subscription_url(raw_url: &str) -> std::string::String {
    if Url::parse(raw_url).is_ok() {
        return raw_url.to_string();
    }

    let mut candidate = raw_url.to_string();
    for _ in 0..2 {
        let next = percent_decode_str(&candidate).decode_utf8_lossy().to_string();
        if next == candidate {
            break;
        }
        candidate = next;
        if Url::parse(&candidate).is_ok() {
            break;
        }
    }
    candidate
}

async fn import_subscription(subscription: &Subscription) {
    let Subscription { url, former_url, name } = subscription;
    let added = crate::feat::add_subscription_once(&[url, former_url], async || {
        let mut item = fetch_profile_item(url, name.as_ref()).await?;
        let uid = item.uid.clone().unwrap_or_default();
        if let Err(e) = crate::feat::add_profile(&mut item).await {
            logging!(error, Type::Config, "failed to import subscription url: {:?}", e);
            handle::Handle::notice_message("import_sub_url::error", e.to_string());
            return None;
        }
        Some(uid)
    })
    .await;

    let uid = match added {
        Adding::AlreadyAdded => {
            handle::Handle::notice_message("import_sub_url::exists", "");
            return;
        }
        Adding::Added(None) => return,
        Adding::Added(Some(uid)) => uid,
    };
    handle::Handle::notice_message("import_sub_url::ok", "");
    crate::cmd::profile::announce_the_added(&uid).await;
}

async fn fetch_profile_item(url: &str, name: Option<&String>) -> Option<PrfItem> {
    match PrfItem::from_url_for_new(url, name, None, None).await {
        Ok(fetched) => Some(fetched.item),
        Err(e) => {
            logging!(error, Type::Config, "failed to parse profile from url: {:?}", e);
            handle::Handle::notice_message("import_sub_url::error", e.to_string());
            None
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::extract_subscription_info;
    use tauri::Url;

    fn subscription_url(link: &str) -> Option<std::string::String> {
        let parsed = Url::parse(link).expect("deep link parses");
        extract_subscription_info(&parsed).map(|subscription| subscription.url)
    }

    #[test]
    fn ordinary_links_still_import() {
        assert_eq!(
            subscription_url("clodclash://install-config?url=https://panel.example/sub/token"),
            Some("https://panel.example/sub/token".into())
        );

        assert_eq!(
            subscription_url("clash://install-config?url=https%3A%2F%2Fpanel.example%2Fsub"),
            Some("https://panel.example/sub".into())
        );

        assert!(subscription_url("clash://install-config?url=https://panel.example/sub").is_some());
        assert!(subscription_url("clash://install-config?url=http://panel.example/sub").is_none());
    }

    #[test]
    fn the_name_never_becomes_part_of_the_address() {
        for link in [
            "clash://install-config?url=https%3A%2F%2Fpanel.example%2Fsub%2Ftoken&name=Demo",
            "clash://install-config?name=Demo&url=https%3A%2F%2Fpanel.example%2Fsub%2Ftoken",
            "clash://install-config?url=https://panel.example/sub/token&name=Demo",
            "clodclash://install-config?name=Demo&url=https://panel.example/sub/token",
        ] {
            let parsed = Url::parse(link).expect("deep link parses");
            let subscription = extract_subscription_info(&parsed).expect(link);
            assert_eq!(subscription.url, "https://panel.example/sub/token", "{link}");
            assert_eq!(subscription.name.as_deref(), Some("Demo"), "{link}");
        }
    }

    #[test]
    fn the_address_keeps_its_own_query() {
        for link in [
            "clash://install-config?url=https%3A%2F%2Fpanel.example%2Fsub%3Ft%3D1%26flag%3Dmeta&name=Demo",
            "clash://install-config?url=https://panel.example/sub?t=1&flag=meta&name=Demo",
            "clash://install-config?name=Demo&url=https://panel.example/sub?t=1&flag=meta",
        ] {
            assert_eq!(
                subscription_url(link),
                Some("https://panel.example/sub?t=1&flag=meta".into()),
                "{link}"
            );
        }
        for link in [
            "clash://install-config?url=https://panel.example/sub&flag=meta&name=Demo",
            "clash://install-config?url=https%3A%2F%2Fpanel.example%2Fsub&flag=meta&name=Demo",
        ] {
            assert_eq!(
                subscription_url(link),
                Some("https://panel.example/sub&flag=meta".into()),
                "{link}"
            );
        }
    }

    #[test]
    fn a_subscription_added_with_the_name_glued_on_is_still_recognised() {
        let parsed = Url::parse("clash://install-config?url=https%3A%2F%2Fpanel.example%2Fsub%3Ft%3D1&name=Demo")
            .expect("deep link parses");
        let subscription = extract_subscription_info(&parsed).expect("importable");
        assert_eq!(subscription.url, "https://panel.example/sub?t=1");
        assert_eq!(subscription.former_url, "https://panel.example/sub?t=1&name=Demo");
    }

    #[test]
    fn foreign_schemes_never_reach_the_fetcher() {
        for hostile in [
            "clash://install-config?url=file:///etc/passwd",
            "clash://install-config?url=file%3A%2F%2F%2Fetc%2Fpasswd",
            "clash://install-config?url=javascript:alert(1)",
            "clash://install-config?url=clodclash://install-config?url=x",
            "clash://install-config?url=data:text/yaml;base64,cHJveGllczoge30=",
            "clash://install-config?url=https://",
        ] {
            assert_eq!(subscription_url(hostile), None, "{hostile}");
        }
    }

    #[test]
    fn only_our_own_and_upstream_link_schemes_are_answered() {
        assert!(subscription_url("https://panel.example/?url=https://panel.example/sub").is_none());
        assert!(subscription_url("clash-verge://install-config?url=https://panel.example/sub").is_none());
    }
}
